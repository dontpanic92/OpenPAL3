//! Generic, AST-free `@foreign` proto dispatcher for crosscom IDL types.
//!
//! Wires the protosept runtime up to the crosscom Rust runtime by way of
//! two host functions:
//!
//! - `com.invoke`  — dispatches calls on retained `&I` and legacy `box<I>` values,
//!   regardless of which IDL it came from. The runtime pushes the
//!   metadata it discovered at compile time (`type_tag`, `method_name`,
//!   `vtable_slot`, `return_ty`) on top of the args; the dispatcher
//!   uses those plus the runtime shape of each popped `Data` value to
//!   marshal a C-ABI virtual call against the COM vtable.
//! - `com.release` — the finalizer, called when an owned `box<I>` is
//!   collected. Releases the strong reference held by `ComObjectTable`.
//!
//! No per-IDL Rust code is generated. Adding a new crosscom IDL only
//! requires running `crosscom-ccidl --protosept` to produce its `.p7`
//! source — the dispatcher in this file already understands every
//! `@foreign` proto via runtime metadata.
//!
//! ## C-ABI invocation
//!
//! crosscom Rust vtables are `#[repr(C)]` with `unsafe extern "system" fn`
//! pointers and use **direct returns** for primitives plus
//! [`crosscom::RawPointer`] (`*const *const c_void`) for COM-pointer
//! returns. The dispatcher classifies each popped argument by the
//! runtime shape of its [`Data`] and each declared return value by the
//! [`HostReturnTy`] decoder, then assembles a libffi CIF from the
//! resulting type list and invokes the loaded vtable cell. The arg
//! side is fully data-driven (one `MarshalledArg` per popped Data,
//! mapped to the matching `libffi::middle::Type`). The return side
//! makes a small 4-way static dispatch on `RetKind` because
//! libffi-rs's `Cif::call::<R>` is generic over the Rust return type
//! at the call site.

use std::ffi::{CString, c_char, c_float, c_long, c_void};
use std::os::raw::c_int;
use std::rc::Rc;

use crate::proto_ccw::wrap_proto_unknown;
use crate::{ComObjectTable, with_services};
use libffi::middle::{Arg, Cif, CodePtr, Type, arg};
use p7::errors::RuntimeError;
use p7::interpreter::context::{Context, Data, ForeignArgumentKind, ProtocolValue};
use p7::semantic::HostReturnTy;

thread_local! {
    static UUID_CACHE: std::cell::RefCell<std::collections::HashMap<String, [u8; 16]>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Register the generic crosscom dispatcher and finalizer on `ctx`. Any
/// previously-registered handler under the same names is overwritten.
/// Idempotent: safe to call once per [`Context`] (multiple calls just
/// re-register).
///
/// As a side effect this also registers the well-known
/// `crosscom.IAction` interface with the runtime-typed CCW factory
/// (`register_proto_ccw`). That registration is required for the
/// dispatcher's interface-argument path to wrap any
/// SAM-coerced script closure crossing the host boundary as a
/// retained `&crosscom.IAction`.
///
/// Use after `Context::new()` and before loading any modules whose
/// `@foreign` protos use these dispatcher names.
pub fn install_com_dispatcher(ctx: &mut Context) {
    ctx.register_host_function("com.invoke".to_string(), com_invoke);
    ctx.register_host_function("com.release".to_string(), com_release);
    crate::proto_ccw::register_crosscom_iaction();
}

// ---------------------------------------------------------------------------
// com.invoke
// ---------------------------------------------------------------------------

/// Generic dispatcher for every crosscom `@foreign` proto method call.
///
/// Stack layout entering this function (top → bottom, per p7's
/// `SymbolKind::HostMethod` dispatch convention):
///
/// ```text
///   type_tag:    Data::String
///   method_name: Data::String
///   vtable_slot: Data::Int
///   return_ty:   Data::Array (encoded HostReturnTy tree)
///   arg_N
///   ...
///   arg_1
///   receiver:    owned foreign box or owner-backed managed reference
/// ```
fn com_invoke(ctx: &mut Context) -> Result<(), RuntimeError> {
    let profiling = ctx.begin_foreign_call();
    let start = profiling.then(std::time::Instant::now);
    let result = com_invoke_inner(ctx);
    if let Some(start) = start {
        ctx.end_foreign_call(start.elapsed().as_nanos() as u64, true);
    } else {
        ctx.end_foreign_call(0, false);
    }
    result
}

fn com_invoke_inner(ctx: &mut Context) -> Result<(), RuntimeError> {
    let type_tag = pop_string(ctx, "com.invoke: type_tag")?;
    let _method_name = pop_string(ctx, "com.invoke: method_name")?;
    let vtable_slot = pop_int(ctx, "com.invoke: vtable_slot")? as usize;
    let return_ty = pop_return_ty(ctx)?;

    let argument_kinds = ctx.foreign_method_argument_kinds_cached(&type_tag, vtable_slot as u32)?;
    let argument_count = argument_kinds.len();
    let mut popped_args = Vec::with_capacity(argument_count);
    for kind in argument_kinds.iter().rev() {
        let data = ctx
            .stack_frame_mut()?
            .stack
            .pop()
            .ok_or(RuntimeError::StackUnderflow)?;
        popped_args.push(classify_arg(ctx, data, kind)?);
    }
    let receiver = ctx
        .stack_frame_mut()?
        .stack
        .pop()
        .ok_or(RuntimeError::StackUnderflow)?;
    let recv_handle = ctx.foreign_handle(&receiver, &type_tag)?;
    // We popped args in reverse declaration order; reverse so arg_1 is
    // first in the libffi-style call list.
    popped_args.reverse();

    // Resolve the receiver via ComObjectTable + QI by the proto's UUID.
    let cached_uuid = UUID_CACHE.with(|cache| cache.borrow().get(&type_tag).copied());
    let recv_uuid_bytes = if let Some(uuid) = cached_uuid {
        uuid
    } else {
        let uuid_str = ctx.foreign_uuid(&type_tag).ok_or_else(|| {
            RuntimeError::Other(format!(
                "com.invoke: no UUID registered for type_tag '{}' (did the @foreign \
                 proto omit `uuid=\"...\"`?)",
                type_tag
            ))
        })?;
        let uuid = parse_uuid(uuid_str)?;
        UUID_CACHE.with(|cache| {
            cache.borrow_mut().insert(type_tag.clone(), uuid);
        });
        uuid
    };

    let this_ptr: *const *const c_void =
        with_services(|s| s.com_table_mut().get_raw_qi(recv_handle, recv_uuid_bytes))
            .map_err(|e| RuntimeError::Other(format!("com.invoke: with_services: {}", e)))?
            .ok_or_else(|| {
                RuntimeError::Other(format!(
                    "com.invoke: receiver handle {} did not expose interface for type_tag '{}'",
                    recv_handle, type_tag
                ))
            })?;
    // QI returns a strong reference, including on an error path below.
    let _receiver_owner =
        unsafe { crosscom::ComRc::<crosscom::IUnknown>::from_raw_pointer(this_ptr) };

    // Compute the vtable function pointer. The +3 skips IUnknown's
    // prefix slots; p7's `vtable_slot` is the method's index *within
    // its @foreign proto*.
    let fn_ptr: *const c_void = unsafe {
        let vtbl_ptr = *(this_ptr as *const *const c_void);
        let cell = (vtbl_ptr as *const *const c_void).add(3 + vtable_slot);
        *cell
    };

    // Marshal the call via the closed signature catalog.
    let raw = unsafe {
        invoke_via_catalog(fn_ptr, this_ptr, &popped_args, &return_ty).map_err(|e| {
            RuntimeError::Other(format!(
                "com.invoke: dispatch failed for type_tag='{}', slot={}: {}",
                type_tag, vtable_slot, e
            ))
        })?
    };

    push_return(ctx, &return_ty, raw)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// com.release
// ---------------------------------------------------------------------------

/// Finalizer for owned `box<I>` foreign cells. Called once per dropped
/// box by the GC. Stack layout entering this function (top → bottom):
///
/// ```text
///   type_tag: Data::String   (passed by p7's foreign-cell finalizer hook)
///   handle:   Data::Int      (ComObjectTable id)
/// ```
///
/// `type_tag` + `handle` is the canonical protocol. A handle-only call is
/// still accepted for compatibility with older embedding code.
fn com_release(ctx: &mut Context) -> Result<(), RuntimeError> {
    let top = ctx
        .stack_frame_mut()?
        .stack
        .pop()
        .ok_or(RuntimeError::StackUnderflow)?;
    let handle = match top {
        Data::Int(i) => i,
        Data::String(_) => match ctx.stack_frame_mut()?.stack.pop() {
            Some(Data::Int(i)) => i,
            other => {
                return Err(RuntimeError::Other(format!(
                    "com.release: expected handle int after type_tag, got {:?}",
                    other
                )));
            }
        },
        other => {
            return Err(RuntimeError::Other(format!(
                "com.release: expected handle int (or type_tag string + handle), got {:?}",
                other
            )));
        }
    };
    let released = with_services(|s| {
        let table: &mut ComObjectTable = s.com_table_mut();
        table.release(handle)
    })
    .map_err(|e| RuntimeError::Other(format!("com.release: with_services: {}", e)))?;
    if !released {
        return Err(RuntimeError::Other(format!(
            "com.release: invalid COM object handle {}",
            handle
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Argument classification
// ---------------------------------------------------------------------------

/// One marshalled argument value, classified by its C-ABI kind. The
/// dispatcher builds the libffi CIF from the [`Type`] of each variant
/// and the call's `Arg` slice from `as_ffi_arg`.
enum MarshalledArg {
    Long(c_long),
    Float(c_float),
    Pointer(*const c_void),
    Interface {
        _owner: crosscom::ComRc<crosscom::IUnknown>,
        pointer: *const c_void,
    },
    /// Owns the C string for the duration of the call; lifetime is the
    /// dispatcher's stack frame (this Rust fn's locals).
    Str(CString),
    IntArray {
        _values: Box<[c_int]>,
        header: Box<crosscom::PrimitiveArray<c_int>>,
    },
    FloatArray {
        _values: Box<[c_float]>,
        header: Box<crosscom::PrimitiveArray<c_float>>,
    },
}

impl MarshalledArg {
    /// libffi `Type` matching this arg's C-ABI shape.
    fn ffi_type(&self) -> Type {
        match self {
            MarshalledArg::Long(_) => Type::c_long(),
            MarshalledArg::Float(_) => Type::f32(),
            MarshalledArg::Pointer(_) | MarshalledArg::Interface { .. } | MarshalledArg::Str(_) => {
                Type::pointer()
            }
            MarshalledArg::IntArray { .. } | MarshalledArg::FloatArray { .. } => Type::pointer(),
        }
    }
}

fn classify_arg(
    ctx: &mut Context,
    data: Data,
    expected_kind: &ForeignArgumentKind,
) -> Result<MarshalledArg, RuntimeError> {
    let data = if matches!(
        expected_kind,
        ForeignArgumentKind::IntArray | ForeignArgumentKind::FloatArray
    ) && matches!(data, Data::BoxRef { .. })
    {
        ctx.clone_boxed_value(&data)?
    } else {
        data
    };
    if let ForeignArgumentKind::IntArray = expected_kind {
        let Data::Array(values) = data else {
            return Err(RuntimeError::Other(
                "com.invoke: expected int[] argument".into(),
            ));
        };
        let values: Result<Vec<c_int>, _> = values
            .iter()
            .map(|value| match value {
                Data::Int(value) => c_int::try_from(*value).map_err(|_| {
                    RuntimeError::Other("com.invoke: int[] value out of range".into())
                }),
                other => Err(RuntimeError::Other(format!(
                    "com.invoke: int[] contained non-int value: {other:?}"
                ))),
            })
            .collect();
        let values = values?.into_boxed_slice();
        let header = Box::new(crosscom::PrimitiveArray {
            data: values.as_ptr(),
            len: values.len(),
        });
        return Ok(MarshalledArg::IntArray {
            _values: values,
            header,
        });
    }
    if let ForeignArgumentKind::FloatArray = expected_kind {
        let Data::Array(values) = data else {
            return Err(RuntimeError::Other(
                "com.invoke: expected float[] argument".into(),
            ));
        };
        let values: Result<Vec<c_float>, _> = values
            .iter()
            .map(|value| match value {
                Data::Float(value) => Ok(*value as c_float),
                other => Err(RuntimeError::Other(format!(
                    "com.invoke: float[] contained non-float value: {other:?}"
                ))),
            })
            .collect();
        let values = values?.into_boxed_slice();
        let header = Box::new(crosscom::PrimitiveArray {
            data: values.as_ptr(),
            len: values.len(),
        });
        return Ok(MarshalledArg::FloatArray {
            _values: values,
            header,
        });
    }
    let ForeignArgumentKind::Value(expected_tag) = expected_kind else {
        unreachable!()
    };
    match data {
        Data::Int(i) => Ok(MarshalledArg::Long(i as c_long)),
        Data::Float(f) => Ok(MarshalledArg::Float(f as c_float)),
        Data::String(s) => {
            let c = CString::new(s.as_bytes()).map_err(|_| {
                RuntimeError::Other("com.invoke: string arg contained interior NUL".into())
            })?;
            Ok(MarshalledArg::Str(c))
        }
        Data::Null => Ok(MarshalledArg::Pointer(std::ptr::null())),
        Data::Some(inner) => classify_arg(
            ctx,
            (*inner).clone(),
            &ForeignArgumentKind::Value(expected_tag.clone()),
        ),
        data @ (Data::ProtoBoxRef { .. } | Data::BoxRef { .. } | Data::ManagedReference { .. }) => {
            classify_interface_arg(ctx, data, expected_tag.as_deref())
        }
        other => Err(RuntimeError::Other(format!(
            "com.invoke: unsupported argument shape: {:?}",
            other
        ))),
    }
}

fn classify_interface_arg(
    ctx: &mut Context,
    data: Data,
    expected_tag: Option<&str>,
) -> Result<MarshalledArg, RuntimeError> {
    let inspected = ctx.inspect_protocol_value(&data)?;
    let tag = expected_tag.ok_or_else(|| {
        RuntimeError::Other(
            "com.invoke: interface argument lacks declared protocol metadata".into(),
        )
    })?;
    let runtime_handle = with_services(|s| s.runtime_handle())
        .map_err(|e| RuntimeError::Other(format!("com.invoke: with_services: {}", e)))?;

    // Uniform reverse-wrap path: look up `tag`'s UUID from the
    // script's @foreign metadata, then reverse-wrap via the runtime-
    // typed CCW factory. `install_com_dispatcher` pre-registers
    // `crosscom.IAction`; consumers add other interfaces via
    // `register_proto_ccw` at startup (e.g. `wrap_director` /
    // `wrap_im_director` register the directors lazily on first
    // call).
    let uuid_str = ctx
        .foreign_uuid(tag)
        .ok_or_else(|| {
            RuntimeError::Other(format!(
                "com.invoke: no UUID known for foreign proto '{}' (script lacks `uuid=...`?)",
                tag
            ))
        })?
        .to_string();
    let uuid_bytes = parse_uuid(&uuid_str)?;
    if crate::proto_ccw::is_owned_proto(uuid_bytes) {
        crate::proto_ccw::owned_foreign_handle(ctx, &data)?;
    }
    // Legacy owned carriers have a stable foreign-cell identity. Managed
    // locations instead keep their exact root and dispatch through a CCW.
    if matches!(data, Data::BoxRef { .. } | Data::ProtoBoxRef { .. }) {
        if let ProtocolValue::Foreign { handle, .. } = inspected {
            let raw = with_services(|s| s.com_table_mut().get_raw_qi(handle, uuid_bytes))
                .map_err(|e| RuntimeError::Other(format!("com.invoke: {e}")))?
                .ok_or_else(|| {
                    RuntimeError::Other(format!(
                        "com.invoke: foreign handle {handle} does not expose '{tag}'"
                    ))
                })?;
            return Ok(MarshalledArg::Interface {
                _owner: unsafe { crosscom::ComRc::from_raw_pointer(raw) },
                pointer: raw as *const c_void,
            });
        }
    }
    if !crate::proto_ccw::is_proto_registered(uuid_bytes) {
        return Err(RuntimeError::Other(format!(
            "com.invoke: retained arg for foreign proto '{}' has no proxy metadata; \
             call crosscom_protosept::register_proto_ccw for UUID {} at startup",
            tag, uuid_str
        )));
    }
    let com_rc = wrap_proto_unknown(&runtime_handle, data, uuid_bytes)
        .map_err(|e| RuntimeError::Other(format!("com.invoke: wrap_proto failed: {}", e)))?;
    let pointer = com_rc.ptr_value();
    Ok(MarshalledArg::Interface {
        _owner: com_rc,
        pointer,
    })
}

// ---------------------------------------------------------------------------
// libffi-driven invocation
// ---------------------------------------------------------------------------

/// Return-side classification driving libffi dispatch. We collapse
/// every Optional/Array of foreign things to `Pointer` because the
/// underlying C ABI is the same; the structural meaning is reapplied at
/// `push_return` time.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum RetKind {
    Void,
    Long,
    Float,
    Pointer,
}

impl RetKind {
    /// libffi `Type` for the C-ABI return slot.
    fn ffi_type(self) -> Type {
        match self {
            RetKind::Void => Type::void(),
            RetKind::Long => Type::c_long(),
            RetKind::Float => Type::f32(),
            RetKind::Pointer => Type::pointer(),
        }
    }
}

fn ret_kind_of(rt: &HostReturnTy) -> RetKind {
    match rt {
        HostReturnTy::Void => RetKind::Void,
        HostReturnTy::Int => RetKind::Long,
        HostReturnTy::Bool => RetKind::Long,
        HostReturnTy::Float => RetKind::Float,
        HostReturnTy::String => RetKind::Pointer,
        HostReturnTy::Foreign { .. } => RetKind::Pointer,
        HostReturnTy::Optional(inner) => match ret_kind_of(inner) {
            // Optional primitives aren't expressible in the COM ABI
            // (crosscom IDL only supports optional interfaces today).
            // Treat them as Pointer for safety; `push_return` decides.
            RetKind::Void => RetKind::Pointer,
            other => other,
        },
        HostReturnTy::Array(_) => RetKind::Pointer,
    }
}

/// Raw return value carried back from a virtual call before being
/// re-shaped by `push_return`.
enum RawReturn {
    Void,
    Long(c_long),
    Float(c_float),
    Pointer(*const c_void),
}

/// Invoke a vtable cell via libffi. The CIF is built fresh per call from
/// the runtime [`MarshalledArg`] list — no per-shape Rust code exists for
/// the argument side. The return side performs a 4-way static dispatch
/// on [`RetKind`] because libffi-rs's `Cif::call::<R>` is parametric in
/// the Rust return type.
///
/// On x86 Windows `extern "system"` maps to the stdcall ABI; on every
/// other supported target it matches libffi's default. We currently
/// rely on `FFI_DEFAULT_ABI` matching; if 32-bit Windows support is
/// resurrected, set the ABI explicitly via `Cif::set_abi(FFI_STDCALL)`
/// here under `cfg(all(target_os="windows", target_arch="x86"))`.
unsafe fn invoke_via_catalog(
    fn_ptr: *const c_void,
    this: *const *const c_void,
    args: &[MarshalledArg],
    rt: &HostReturnTy,
) -> Result<RawReturn, String> {
    let ret_kind = ret_kind_of(rt);

    // Build the CIF type list: receiver + each marshalled arg.
    let mut arg_types: Vec<Type> = Vec::with_capacity(args.len() + 1);
    arg_types.push(Type::pointer());
    for a in args {
        arg_types.push(a.ffi_type());
    }
    let cif = Cif::new(arg_types.into_iter(), ret_kind.ffi_type());

    // Build the Arg slice. Each Arg borrows the underlying value, so
    // every referent must live until `cif.call` returns. The pattern:
    // for `Str`, snapshot the `*const c_char` once into a stable local
    // (`StrPtr`) and pass libffi a reference to *that* local — passing
    // a temporary like `arg(&s.as_ptr())` would dangle the moment the
    // expression ends.
    let str_ptrs: Vec<*const c_char> = args
        .iter()
        .map(|a| match a {
            MarshalledArg::Str(s) => s.as_ptr(),
            _ => std::ptr::null(),
        })
        .collect();
    let array_ptrs: Vec<*const c_void> = args
        .iter()
        .map(|a| match a {
            MarshalledArg::IntArray { header, .. } => {
                &**header as *const crosscom::PrimitiveArray<c_int> as *const c_void
            }
            MarshalledArg::FloatArray { header, .. } => {
                &**header as *const crosscom::PrimitiveArray<c_float> as *const c_void
            }
            _ => std::ptr::null(),
        })
        .collect();
    let mut ffi_args: Vec<Arg> = Vec::with_capacity(args.len() + 1);
    ffi_args.push(arg(&this));
    for (i, a) in args.iter().enumerate() {
        let argp: Arg = match a {
            MarshalledArg::Long(v) => arg(v),
            MarshalledArg::Float(v) => arg(v),
            MarshalledArg::Pointer(v) => arg(v),
            MarshalledArg::Interface { pointer, .. } => arg(pointer),
            MarshalledArg::Str(_) => arg(&str_ptrs[i]),
            MarshalledArg::IntArray { .. } | MarshalledArg::FloatArray { .. } => {
                arg(&array_ptrs[i])
            }
        };
        ffi_args.push(argp);
    }

    let code = CodePtr::from_ptr(fn_ptr);

    // crosscom interface parameters transfer one strong reference to the
    // callee. Keep our call-scoped owner separate so errors before invocation
    // release everything and native code may retain its received ComRc.
    for argument in args {
        if let MarshalledArg::Interface { _owner, .. } = argument {
            unsafe { _owner.clone().into_raw() };
        }
    }

    // libffi-rs's `call` is generic over the Rust return type, so we
    // need a small static dispatch on the four COM-relevant return
    // shapes. Anything richer (struct returns, etc.) would extend
    // `RetKind` first, then add an arm here.
    Ok(unsafe {
        match ret_kind {
            RetKind::Void => {
                let _: () = cif.call(code, &ffi_args);
                RawReturn::Void
            }
            RetKind::Long => RawReturn::Long(cif.call::<c_long>(code, &ffi_args)),
            RetKind::Float => RawReturn::Float(cif.call::<c_float>(code, &ffi_args)),
            RetKind::Pointer => RawReturn::Pointer(cif.call::<*const c_void>(code, &ffi_args)),
        }
    })
}

// ---------------------------------------------------------------------------
// Stack-decoding helpers
// ---------------------------------------------------------------------------

fn pop_string(ctx: &mut Context, what: &str) -> Result<String, RuntimeError> {
    match ctx.stack_frame_mut()?.stack.pop() {
        Some(Data::String(s)) => Ok(s.to_string()),
        other => Err(RuntimeError::Other(format!(
            "{}: expected string, got {:?}",
            what, other
        ))),
    }
}

fn pop_int(ctx: &mut Context, what: &str) -> Result<i64, RuntimeError> {
    match ctx.stack_frame_mut()?.stack.pop() {
        Some(Data::Int(i)) => Ok(i),
        other => Err(RuntimeError::Other(format!(
            "{}: expected int, got {:?}",
            what, other
        ))),
    }
}

/// Decode the `Data::Array`-encoded `HostReturnTy` pushed by the p7
/// runtime ahead of every `@foreign` proto dispatch. See
/// `p7::interpreter::context::execution::encode_return_ty` for the
/// inverse encoder; the format is:
///
///   [0]               → Void
///   [1]               → Int
///   [2]               → Float
///   [3]               → String
///   [4, type_tag]     → Foreign { type_tag }
///   [5, inner]        → Optional(inner)
///   [6, inner]        → Array(inner)
///   [7]               → Bool
fn pop_return_ty(ctx: &mut Context) -> Result<HostReturnTy, RuntimeError> {
    let top = ctx
        .stack_frame_mut()?
        .stack
        .pop()
        .ok_or(RuntimeError::StackUnderflow)?;
    decode_return_ty(top)
}

fn decode_return_ty(data: Data) -> Result<HostReturnTy, RuntimeError> {
    let items: Vec<Data> = match data {
        Data::Array(items) => Rc::try_unwrap(items).unwrap_or_else(|rc| (*rc).clone()),
        other => {
            return Err(RuntimeError::Other(format!(
                "pop_return_ty: expected Array, got {:?}",
                other
            )));
        }
    };
    let mut iter = items.into_iter();
    let tag = match iter.next() {
        Some(Data::Int(i)) => i,
        other => {
            return Err(RuntimeError::Other(format!(
                "pop_return_ty: expected variant tag int, got {:?}",
                other
            )));
        }
    };
    Ok(match tag {
        0 => HostReturnTy::Void,
        1 => HostReturnTy::Int,
        2 => HostReturnTy::Float,
        3 => HostReturnTy::String,
        4 => match iter.next() {
            Some(Data::String(s)) => HostReturnTy::Foreign {
                type_tag: p7::intern::InternedString::from(s.as_ref()),
            },
            other => {
                return Err(RuntimeError::Other(format!(
                    "pop_return_ty: Foreign expects [type_tag], got {:?}",
                    other
                )));
            }
        },
        5 => HostReturnTy::Optional(Box::new(decode_return_ty(iter.next().ok_or_else(
            || RuntimeError::Other("pop_return_ty: Optional missing inner".into()),
        )?)?)),
        6 => HostReturnTy::Array(Box::new(decode_return_ty(iter.next().ok_or_else(
            || RuntimeError::Other("pop_return_ty: Array missing inner".into()),
        )?)?)),
        7 => HostReturnTy::Bool,
        other => {
            return Err(RuntimeError::Other(format!(
                "pop_return_ty: unknown variant tag {}",
                other
            )));
        }
    })
}

// ---------------------------------------------------------------------------
// Return marshaling
// ---------------------------------------------------------------------------

fn push_return(ctx: &mut Context, rt: &HostReturnTy, raw: RawReturn) -> Result<(), RuntimeError> {
    match (rt, raw) {
        (HostReturnTy::Void, RawReturn::Void) => {
            // crosscom IDL `void` is mapped to protosept `int` (= 0 by
            // convention) so existing scripts that read the return get a
            // sensible value.
            ctx.stack_frame_mut()?.stack.push(Data::Int(0));
            Ok(())
        }
        (HostReturnTy::Int, RawReturn::Long(v)) => {
            // C ABI for IDL `int` is c_int (see ccidl-rs type_map), but the
            // CIF reads the integer return register as the wider c_long.
            // Only the low 32 bits are meaningful, so narrow through c_int
            // before widening — otherwise a negative return arrives with a
            // zero-extended high half (`-1` reads back as `4294967295`) and
            // every `== -1` sentinel comparison in script silently fails.
            // Same hazard the `Bool` arm below normalizes for.
            ctx.stack_frame_mut()?
                .stack
                .push(Data::Int((v as c_int) as i64));
            Ok(())
        }
        (HostReturnTy::Bool, RawReturn::Long(v)) => {
            // C ABI for IDL `bool` is c_int (see ccidl-rs type_map); the
            // CIF reads the integer return register as c_long. Normalize
            // to a canonical 0/1 so script code observes the p7 `bool`
            // representation regardless of any high-bits noise.
            let normalized = if (v as c_int) != 0 { 1 } else { 0 };
            ctx.stack_frame_mut()?.stack.push(Data::Int(normalized));
            Ok(())
        }
        (HostReturnTy::Float, RawReturn::Float(v)) => {
            ctx.stack_frame_mut()?.stack.push(Data::Float(v as f64));
            Ok(())
        }
        (HostReturnTy::String, RawReturn::Pointer(p)) => {
            if p.is_null() {
                ctx.stack_frame_mut()?
                    .stack
                    .push(Data::String(Rc::from("")));
            } else {
                let s = unsafe { std::ffi::CStr::from_ptr(p as *const c_char) }
                    .to_string_lossy()
                    .into_owned();
                ctx.stack_frame_mut()?.stack.push(Data::String(s.into()));
            }
            Ok(())
        }
        (HostReturnTy::Foreign { type_tag }, RawReturn::Pointer(p)) => {
            push_returned_foreign(ctx, type_tag.as_str(), p, /*nullable=*/ false)
        }
        (HostReturnTy::Optional(inner), raw) => match (inner.as_ref(), raw) {
            (HostReturnTy::Foreign { type_tag }, RawReturn::Pointer(p)) => {
                push_returned_foreign(ctx, type_tag.as_str(), p, true)
            }
            (HostReturnTy::Int, RawReturn::Long(v)) => {
                // Same c_int narrowing as the non-nullable `Int` arm above:
                // without it a negative `?int` payload zero-extends.
                ctx.stack_frame_mut()?
                    .stack
                    .push(Data::Some(Rc::new(Data::Int((v as c_int) as i64))));
                Ok(())
            }
            (HostReturnTy::Bool, RawReturn::Long(v)) => {
                let normalized = if (v as c_int) != 0 { 1 } else { 0 };
                ctx.stack_frame_mut()?
                    .stack
                    .push(Data::Some(Rc::new(Data::Int(normalized))));
                Ok(())
            }
            (HostReturnTy::Float, RawReturn::Float(v)) => {
                // `?float` uses NaN as the absence sentinel on the C
                // ABI (matches ccidl-rs comdef gen). Decode NaN here
                // back to `Data::Null` so scripts observe the proper
                // option shape.
                let pushed = if v.is_nan() {
                    Data::Null
                } else {
                    Data::Some(Rc::new(Data::Float(v as f64)))
                };
                ctx.stack_frame_mut()?.stack.push(pushed);
                Ok(())
            }
            (other_inner, _) => Err(RuntimeError::Other(format!(
                "com.invoke: unsupported Optional return shape: {:?}",
                other_inner
            ))),
        },
        (HostReturnTy::Array(_), _) => Err(RuntimeError::Other(
            "com.invoke: array returns not yet implemented in dispatcher".into(),
        )),
        (rt, raw) => Err(RuntimeError::Other(format!(
            "com.invoke: return marshaling mismatch (declared {:?}, raw discriminant {})",
            rt,
            match raw {
                RawReturn::Void => "Void",
                RawReturn::Long(_) => "Long",
                RawReturn::Float(_) => "Float",
                RawReturn::Pointer(_) => "Pointer",
            }
        ))),
    }
}

/// Intern a returned raw COM pointer into ComObjectTable and push the
/// resulting handle wrapped in a `Data::Foreign`. `nullable` controls
/// whether a null pointer maps to `Data::Null` (Optional) or an error
/// (non-nullable).
fn push_returned_foreign(
    ctx: &mut Context,
    type_tag: &str,
    p: *const c_void,
    nullable: bool,
) -> Result<(), RuntimeError> {
    if p.is_null() {
        if nullable {
            ctx.stack_frame_mut()?.stack.push(Data::Null);
            return Ok(());
        }
        return Err(RuntimeError::Other(format!(
            "com.invoke: non-nullable foreign return for type_tag '{}' was null",
            type_tag
        )));
    }
    // The raw pointer is already a strong ref (COM vtable returns add
    // a ref). We hand it to the table as `ComRc<IUnknown>` for safe
    // lifetime tracking; the table balances the count on `release`.
    let unk = unsafe {
        crosscom::ComRc::<crosscom::IUnknown>::from_raw_pointer(p as *const *const c_void)
    };
    let handle: i64 = with_services(|s| s.com_table_mut().intern_unknown(unk))
        .map_err(|e| RuntimeError::Other(format!("com.invoke: with_services: {}", e)))?;
    if nullable {
        ctx.push_foreign_optional(type_tag, Some(handle))
    } else {
        ctx.push_foreign(type_tag, handle)
    }
}

// ---------------------------------------------------------------------------
// Misc helpers
// ---------------------------------------------------------------------------

fn parse_uuid(s: &str) -> Result<[u8; 16], RuntimeError> {
    uuid::Uuid::parse_str(s)
        .map(|u| *u.as_bytes())
        .map_err(|e| RuntimeError::Other(format!("invalid UUID '{}': {}", s, e)))
}

#[allow(dead_code)]
fn _unused_c_int_marker(_: c_int) {}

#[cfg(test)]
mod tests {
    use super::*;
    use p7::interpreter::context::Context;
    use p7::semantic::HostReturnTy;

    #[test]
    fn install_registers_com_invoke_and_com_release() {
        let mut ctx = Context::new();
        install_com_dispatcher(&mut ctx);
        let _ = ctx;
    }

    #[test]
    fn return_ty_decoder_round_trips() {
        let cases = vec![
            HostReturnTy::Void,
            HostReturnTy::Int,
            HostReturnTy::Float,
            HostReturnTy::String,
            HostReturnTy::Foreign {
                type_tag: p7::intern::InternedString::from("a.b.IFoo"),
            },
            HostReturnTy::Optional(Box::new(HostReturnTy::Int)),
            HostReturnTy::Optional(Box::new(HostReturnTy::Bool)),
            HostReturnTy::Bool,
            HostReturnTy::Array(Box::new(HostReturnTy::Foreign {
                type_tag: p7::intern::InternedString::from("a.b.IBar"),
            })),
        ];
        for original in cases {
            let encoded = p7::interpreter::context::encode_return_ty(&original);
            let decoded = decode_return_ty(encoded).expect("decode");
            assert_eq!(decoded, original);
        }
    }

    #[test]
    fn ret_kind_classification() {
        assert_eq!(ret_kind_of(&HostReturnTy::Void), RetKind::Void);
        assert_eq!(ret_kind_of(&HostReturnTy::Int), RetKind::Long);
        assert_eq!(ret_kind_of(&HostReturnTy::Bool), RetKind::Long);
        assert_eq!(ret_kind_of(&HostReturnTy::Float), RetKind::Float);
        assert_eq!(
            ret_kind_of(&HostReturnTy::Foreign {
                type_tag: p7::intern::InternedString::from("x"),
            }),
            RetKind::Pointer,
        );
        assert_eq!(
            ret_kind_of(&HostReturnTy::Optional(Box::new(HostReturnTy::Foreign {
                type_tag: p7::intern::InternedString::from("x"),
            }))),
            RetKind::Pointer,
        );
    }
}
