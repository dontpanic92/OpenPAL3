use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

mod protosept;
mod script_bridge;

pub struct GeneratedUnit {
    pub source: String,
    pub dependencies: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    Generate(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => {
                write!(f, "failed to read {}: {}", path.display(), source)
            }
            Error::Parse { path, message } => {
                write!(f, "failed to parse {}: {}", path.display(), message)
            }
            Error::Generate(message) => write!(f, "failed to generate Rust source: {message}"),
        }
    }
}

impl std::error::Error for Error {}

pub fn generate(idl_path: impl AsRef<Path>) -> Result<GeneratedUnit, Error> {
    let idl_path = idl_path.as_ref();
    let mut dependencies = Vec::new();
    let mut visited = HashSet::new();
    collect_dependencies(idl_path, &mut visited, &mut dependencies)?;

    let mut unit = parse_file(idl_path)?;
    process_imports(idl_path, &mut unit)?;
    let source = RustGen::new(unit)?.r#gen()?;

    Ok(GeneratedUnit {
        source,
        dependencies,
    })
}

pub fn generate_to_file(
    idl_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
) -> Result<Vec<PathBuf>, Error> {
    let generated = generate(idl_path)?;
    std::fs::write(output_path.as_ref(), generated.source).map_err(|source| Error::Io {
        path: output_path.as_ref().to_path_buf(),
        source,
    })?;
    Ok(generated.dependencies)
}

/// Generate a Protosept (`.p7`) source file for the given IDL.
///
/// The output declares one `proto` per IDL interface (with flattened
/// inheritance) and one `struct` per IDL class whose methods forward to
/// host functions named `<idl-rust-module>.<method>`. Methods whose IDL
/// signature contains types that cannot be represented in protosept (for
/// example `[internal(), rust()]` methods or raw byte pointers) are
/// silently omitted.
pub fn generate_protosept(idl_path: impl AsRef<Path>) -> Result<GeneratedUnit, Error> {
    let idl_path = idl_path.as_ref();
    let mut dependencies = Vec::new();
    let mut visited = HashSet::new();
    collect_dependencies(idl_path, &mut visited, &mut dependencies)?;

    let mut unit = parse_file(idl_path)?;
    process_imports(idl_path, &mut unit)?;
    let source = protosept::generate(unit)?;

    Ok(GeneratedUnit {
        source,
        dependencies,
    })
}

/// Convenience wrapper around [`generate_protosept`] that writes the result
/// to `output_path`.
pub fn generate_protosept_to_file(
    idl_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
) -> Result<Vec<PathBuf>, Error> {
    let generated = generate_protosept(idl_path)?;
    std::fs::write(output_path.as_ref(), generated.source).map_err(|source| Error::Io {
        path: output_path.as_ref().to_path_buf(),
        source,
    })?;
    Ok(generated.dependencies)
}

/// Generate the Rust *script bridge* for the given IDL.
///
/// For each interface marked `[protosept(scriptable)]`, the bridge emits
/// `register_<i>_proto()` and `wrap_<i>()` helpers that delegate to
/// `crosscom-protosept`.
///
/// * `consumer_crate` is the name of the Rust crate that will `include!`
///   the emitted file. Interfaces declared in that crate's IDLs are
///   referenced via `crate::<module>::<I>`; everything else uses
///   absolute external-crate paths (`::<crate>::<module>::<I>`).
/// * `bridge_root` is the path *inside* the consumer crate where bridge
///   modules live (e.g. `"script_bridges"`). Cross-IDL dependency calls
///   are emitted as
///   `crate::<bridge_root>::<imported_idl_stem>::register_<dep>_proto()`.
///   The consumer must arrange its module layout to match this
///   convention.
pub fn generate_script_bridge(
    idl_path: impl AsRef<Path>,
    consumer_crate: &str,
    bridge_root: &str,
) -> Result<GeneratedUnit, Error> {
    let idl_path = idl_path.as_ref();
    let mut dependencies = Vec::new();
    let mut visited = HashSet::new();
    collect_dependencies(idl_path, &mut visited, &mut dependencies)?;

    let local_stem = idl_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            Error::Generate(format!(
                "cannot derive IDL stem from {}",
                idl_path.display()
            ))
        })?
        .to_string();

    let mut unit = parse_file(idl_path)?;
    process_imports(idl_path, &mut unit)?;
    // RustGen normalises local interfaces' `module` field. Replicate
    // that step so the script-bridge emitter can compute Rust paths
    // for locally-declared interfaces without a special case.
    let unit = RustGen::new(unit)?.into_unit();
    let source = script_bridge::generate(&unit, consumer_crate, bridge_root, &local_stem)?;

    Ok(GeneratedUnit {
        source,
        dependencies,
    })
}

/// Convenience wrapper around [`generate_script_bridge`] that writes the
/// result to `output_path`.
pub fn generate_script_bridge_to_file(
    idl_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    consumer_crate: &str,
    bridge_root: &str,
) -> Result<Vec<PathBuf>, Error> {
    let generated = generate_script_bridge(idl_path, consumer_crate, bridge_root)?;
    std::fs::write(output_path.as_ref(), generated.source).map_err(|source| Error::Io {
        path: output_path.as_ref().to_path_buf(),
        source,
    })?;
    Ok(generated.dependencies)
}

fn parse_file(path: &Path) -> Result<CrossComIdl, Error> {
    let content = std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_source(&content).map_err(|message| Error::Parse {
        path: path.to_path_buf(),
        message,
    })
}

pub(crate) fn parse_source(input: &str) -> Result<CrossComIdl, String> {
    let cleaned = strip_comments(input)?;
    Parser::new(&cleaned).parse()
}

/// Replace every `//` line comment and `/* ... */` block comment with an
/// equal-length run of spaces (newlines inside block comments are
/// preserved as `\n`). Byte offsets are preserved exactly, so parse-error
/// messages keep pointing at meaningful source positions.
///
/// Block comments do not nest, matching the conventions of C / MIDL.
fn strip_comments(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            out.push(b' ');
            out.push(b' ');
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            out.push(b' ');
            out.push(b' ');
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                } else {
                    out.push(b' ');
                }
                i += 1;
            }
            if !closed {
                return Err(format!(
                    "unterminated block comment starting at byte {start}"
                ));
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|err| format!("strip_comments produced invalid UTF-8: {err}"))
}

fn collect_dependencies(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
    dependencies: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let path = path.canonicalize().map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !visited.insert(path.clone()) {
        return Ok(());
    }

    dependencies.push(path.clone());
    let unit = parse_file(&path)?;
    let source_dir = path.parent().unwrap_or_else(|| Path::new(""));
    for import in unit.imports {
        collect_dependencies(&source_dir.join(import.file_name), visited, dependencies)?;
    }

    Ok(())
}

fn process_imports(idl_path: &Path, unit: &mut CrossComIdl) -> Result<(), Error> {
    let root_canon = idl_path.canonicalize().map_err(|source| Error::Io {
        path: idl_path.to_path_buf(),
        source,
    })?;
    let mut visited: HashSet<PathBuf> = HashSet::new();
    visited.insert(root_canon);

    let root_dir = idl_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf();

    // Pre-pass: for every direct import, look up the imported IDL's
    // `module(protosept) X;` declaration (if any) and stash it on the
    // Import struct so the p7 emitter can write `import X;` with the
    // VFS-aware qualified path. Without this, the emitter falls back
    // to the file stem (legacy single-segment shape).
    for imp in unit.imports.iter_mut() {
        let import_path = root_dir.join(&imp.file_name);
        let canon = import_path.canonicalize().map_err(|source| Error::Io {
            path: import_path.clone(),
            source,
        })?;
        let import_unit = parse_file(&canon)?;
        if let Some(module) = protosept_module(&import_unit) {
            imp.protosept_module = Some(module.module_name.clone());
        }
    }

    let mut queue: Vec<(PathBuf, String)> = unit
        .imports
        .iter()
        .map(|imp| (root_dir.clone(), imp.file_name.clone()))
        .collect();

    let mut seen_items: HashSet<(String, String)> = HashSet::new();

    while let Some((from_dir, file_name)) = queue.pop() {
        let import_path = from_dir.join(&file_name);
        let canon = import_path.canonicalize().map_err(|source| Error::Io {
            path: import_path.clone(),
            source,
        })?;
        if !visited.insert(canon.clone()) {
            continue;
        }

        let import_unit = parse_file(&canon)?;
        let import_module = rust_module(&import_unit)?.clone();
        let import_stem = canon
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name)
            .to_string();

        for item in &import_unit.items {
            if let Item::Interface(interface) = item {
                let key = (import_stem.clone(), interface.name.clone());
                if !seen_items.insert(key) {
                    continue;
                }
                let mut interface = interface.clone();
                interface
                    .attrs
                    .insert("codegen".to_string(), "ignore".to_string());
                // Record the originating IDL filename so the protosept
                // emitter can qualify cross-module type references. RustGen
                // ignores this attribute.
                interface
                    .attrs
                    .insert("idl_origin".to_string(), import_stem.clone());
                interface.module = Some(import_module.clone());
                unit.items.push(Item::Interface(interface));
            }
        }

        let next_dir = canon
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        for imp in import_unit.imports {
            queue.push((next_dir.clone(), imp.file_name));
        }
    }

    Ok(())
}
#[derive(Clone, Debug)]
pub(crate) struct CrossComIdl {
    pub items: Vec<Item>,
    pub imports: Vec<Import>,
    pub modules: Vec<Module>,
}

#[derive(Clone, Debug)]
pub(crate) struct Import {
    pub file_name: String,
    /// Optional p7 module path the imported IDL declares via
    /// `module(protosept) X;`. Populated by `process_imports` when
    /// the imported IDL carries the directive; left `None` for
    /// engine bindings without an explicit protosept module name.
    pub protosept_module: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Module {
    pub module_lang: String,
    pub module_name: String,
}

#[derive(Clone, Debug)]
pub(crate) enum Item {
    Interface(Interface),
    Class(Class),
}

#[derive(Clone, Debug)]
pub(crate) struct Interface {
    pub name: String,
    pub bases: Vec<String>,
    pub methods: Vec<Method>,
    pub attrs: Attrs,
    pub module: Option<Module>,
}

impl Interface {
    pub(crate) fn codegen_ignore(&self) -> bool {
        self.attrs.get("codegen").map(String::as_str) == Some("ignore")
    }

    pub(crate) fn public_methods(&self) -> Vec<Method> {
        self.methods
            .iter()
            .filter(|method| !method.attrs.contains_key("internal"))
            .cloned()
            .collect()
    }

    /// True if this interface declares the given flag inside a
    /// language-scoped attribute group, e.g. `[protosept(scriptable)]`
    /// returns `true` for `lang_flag("protosept", "scriptable")`.
    /// The value of `lang(...)` is treated as a comma-separated list
    /// of flags (`flag` or `flag=value`); whitespace is ignored.
    pub(crate) fn lang_flag(&self, lang: &str, flag: &str) -> bool {
        let Some(raw) = self.attrs.get(lang) else {
            return false;
        };
        raw.split(',')
            .map(str::trim)
            .any(|tok| tok == flag || tok.split('=').next().map(str::trim) == Some(flag))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Class {
    pub name: String,
    pub bases: Vec<String>,
    pub methods: Vec<Method>,
    pub attrs: Attrs,
    pub module: Option<Module>,
}

#[derive(Clone, Debug)]
pub(crate) struct Method {
    pub name: String,
    pub ret_ty: String,
    pub params: Vec<MethodParameter>,
    pub attrs: Attrs,
    pub interface_module: Option<Module>,
}

#[derive(Clone, Debug)]
pub(crate) struct MethodParameter {
    pub attrs: Vec<String>,
    pub name: String,
    pub ty: String,
}

pub(crate) type Attrs = HashMap<String, String>;

struct Parser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn parse(mut self) -> Result<CrossComIdl, String> {
        let mut items = Vec::new();
        let mut imports = Vec::new();
        let mut modules = Vec::new();

        while {
            self.skip_ws();
            !self.eof()
        } {
            let attrs = if self.peek_char() == Some('[') {
                self.parse_attrs()?
            } else {
                Attrs::new()
            };

            if self.consume("module") {
                self.skip_ws();
                self.expect_char('(')?;
                let module_lang = self.read_until(')')?.trim().to_string();
                self.expect_char(')')?;
                self.skip_ws();
                let module_name = self.read_until(';')?.trim().to_string();
                self.expect_char(';')?;
                modules.push(Module {
                    module_lang,
                    module_name,
                });
            } else if self.consume("import") {
                self.skip_ws();
                let file_name = self.read_until(';')?.trim().to_string();
                self.expect_char(';')?;
                imports.push(Import {
                    file_name,
                    protosept_module: None,
                });
            } else if self.consume("interface") {
                items.push(Item::Interface(self.parse_interface(attrs)?));
            } else if self.consume("class") {
                items.push(Item::Class(self.parse_class(attrs)?));
            } else {
                return Err(format!("unexpected token near byte {}", self.pos));
            }
        }

        Ok(CrossComIdl {
            items,
            imports,
            modules,
        })
    }

    fn parse_interface(&mut self, attrs: Attrs) -> Result<Interface, String> {
        let (name, bases, methods) = self.parse_decl_body(true)?;
        Ok(Interface {
            name,
            bases,
            methods,
            attrs,
            module: None,
        })
    }

    fn parse_class(&mut self, attrs: Attrs) -> Result<Class, String> {
        let (name, bases, methods) = self.parse_decl_body(false)?;
        Ok(Class {
            name,
            bases,
            methods,
            attrs,
            module: None,
        })
    }

    fn parse_decl_body(
        &mut self,
        with_methods: bool,
    ) -> Result<(String, Vec<String>, Vec<Method>), String> {
        self.skip_ws();
        let name = self.read_identifier()?;
        self.skip_ws();

        let mut bases = Vec::new();
        if self.peek_char() == Some(':') {
            self.pos += 1;
            let raw_bases = self.read_until('{')?;
            bases = raw_bases
                .split(',')
                .map(str::trim)
                .filter(|base| !base.is_empty())
                .map(ToOwned::to_owned)
                .collect();
        }

        self.expect_char('{')?;
        let mut methods = Vec::new();
        loop {
            self.skip_ws();
            if self.peek_char() == Some('}') {
                self.pos += 1;
                break;
            }
            if self.eof() {
                return Err("unexpected end of file inside declaration".to_string());
            }

            let attrs = if self.peek_char() == Some('[') {
                self.parse_attrs()?
            } else {
                Attrs::new()
            };
            let decl = self.read_until(';')?;
            self.expect_char(';')?;
            if with_methods {
                methods.push(parse_method_decl(decl.trim(), attrs)?);
            }
        }

        Ok((name, bases, methods))
    }

    fn parse_attrs(&mut self) -> Result<Attrs, String> {
        self.expect_char('[')?;
        let mut attrs = Attrs::new();
        loop {
            self.skip_ws();
            if self.peek_char() == Some(']') {
                self.pos += 1;
                break;
            }

            let name = self.read_attr_name()?;
            self.skip_ws();
            let value = if self.peek_char() == Some('(') {
                self.pos += 1;
                let value = self.read_until(')')?.trim().to_string();
                self.expect_char(')')?;
                value
            } else {
                String::new()
            };
            attrs.insert(name, value);

            self.skip_ws();
            match self.peek_char() {
                Some(',') => self.pos += 1,
                Some(']') => {}
                other => {
                    return Err(format!(
                        "expected ',' or ']' in attributes, found {other:?}"
                    ));
                }
            }
        }
        self.skip_ws();
        Ok(attrs)
    }

    fn read_attr_name(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if ch == '(' || ch == ',' || ch == ']' || ch.is_whitespace() {
                break;
            }
            self.pos += ch.len_utf8();
        }
        if start == self.pos {
            Err(format!("expected attribute name near byte {}", self.pos))
        } else {
            Ok(self.input[start..self.pos].trim().to_string())
        }
    }

    fn read_identifier(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if ch.is_whitespace() || matches!(ch, ':' | '{' | '}' | '(' | ')' | ';' | ',') {
                break;
            }
            self.pos += ch.len_utf8();
        }
        if start == self.pos {
            Err(format!("expected identifier near byte {}", self.pos))
        } else {
            Ok(self.input[start..self.pos].trim().to_string())
        }
    }

    fn read_until(&mut self, target: char) -> Result<&'a str, String> {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if ch == target {
                return Ok(&self.input[start..self.pos]);
            }
            self.pos += ch.len_utf8();
        }
        Err(format!("expected '{target}' near byte {}", self.pos))
    }

    fn expect_char(&mut self, expected: char) -> Result<(), String> {
        self.skip_ws();
        match self.peek_char() {
            Some(ch) if ch == expected => {
                self.pos += ch.len_utf8();
                Ok(())
            }
            other => Err(format!(
                "expected '{expected}', found {other:?} near byte {}",
                self.pos
            )),
        }
    }

    fn consume(&mut self, expected: &str) -> bool {
        if self.input[self.pos..].starts_with(expected) {
            self.pos += expected.len();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek_char() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }
}

fn parse_method_decl(decl: &str, attrs: Attrs) -> Result<Method, String> {
    let open = decl
        .find('(')
        .ok_or_else(|| format!("method missing '(' in {decl:?}"))?;
    let close = decl
        .rfind(')')
        .ok_or_else(|| format!("method missing ')' in {decl:?}"))?;
    let prefix = decl[..open].trim();
    let (ret_ty, name) = split_type_and_name(prefix)?;

    let params_src = decl[open + 1..close].trim();
    let mut params = Vec::new();
    if !params_src.is_empty() {
        for param in split_params(params_src) {
            params.push(parse_param(param.trim())?);
        }
    }

    Ok(Method {
        name,
        ret_ty,
        params,
        attrs,
        interface_module: None,
    })
}

fn parse_param(param: &str) -> Result<MethodParameter, String> {
    let mut attrs = Vec::new();
    let mut rest = param.trim();
    if rest.starts_with('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| format!("parameter attribute missing ']' in {param:?}"))?;
        attrs = rest[1..end]
            .split(',')
            .map(str::trim)
            .filter(|attr| !attr.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        rest = rest[end + 1..].trim();
    }

    let (ty, name) = split_type_and_name(rest)?;
    Ok(MethodParameter { attrs, name, ty })
}

fn split_type_and_name(input: &str) -> Result<(String, String), String> {
    let idx = input
        .rfind(char::is_whitespace)
        .ok_or_else(|| format!("expected '<type> <name>' in {input:?}"))?;
    let ty = input[..idx].trim();
    let name = input[idx..].trim();
    if ty.is_empty() || name.is_empty() {
        Err(format!("expected '<type> <name>' in {input:?}"))
    } else {
        Ok((ty.to_string(), name.to_string()))
    }
}

fn split_params(input: &str) -> Vec<&str> {
    let mut params = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                params.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    params.push(&input[start..]);
    params
}

pub(crate) fn rust_module(unit: &CrossComIdl) -> Result<&Module, Error> {
    unit.modules
        .iter()
        .find(|module| module.module_lang == "rust")
        .ok_or_else(|| Error::Generate("IDL file does not declare a rust module".to_string()))
}

/// Look up the optional `module(protosept) X;` directive.
///
/// When present, `X` is the dotted p7 module path scripts use to
/// `import X;` (e.g. `shared.pal4_debug`) and the path the
/// VFS-backed `ScriptVfsProvider` resolves to `/X.p7` on the script
/// `AssetManager`. When absent, the p7 emitter falls back to the
/// imported IDL file's stem — matches the historical single-segment
/// import shape for engine bindings and tests.
pub(crate) fn protosept_module(unit: &CrossComIdl) -> Option<&Module> {
    unit.modules
        .iter()
        .find(|module| module.module_lang == "protosept")
}

#[derive(Clone)]
pub(crate) enum Symbol {
    Interface(Interface),
    Class,
}

struct RustGen {
    unit: CrossComIdl,
    symbols: HashMap<String, Symbol>,
    crosscom_module_name: String,
}

impl RustGen {
    fn new(mut unit: CrossComIdl) -> Result<Self, Error> {
        let current_module = rust_module(&unit)?.clone();
        let mut symbols = HashMap::new();

        for item in &mut unit.items {
            match item {
                Item::Interface(interface) => {
                    if interface.module.is_none() {
                        interface.module = Some(current_module.clone());
                    }
                    symbols.insert(interface.name.clone(), Symbol::Interface(interface.clone()));
                }
                Item::Class(class) => {
                    if class.module.is_none() {
                        class.module = Some(current_module.clone());
                    }
                    symbols.insert(class.name.clone(), Symbol::Class);
                }
            }
        }

        Ok(Self {
            unit,
            symbols,
            crosscom_module_name: "crosscom".to_string(),
        })
    }

    /// Consume the `RustGen` and return its (now module-normalised)
    /// IDL unit. Used by `generate_script_bridge` to share the same
    /// module-resolution logic without re-running it.
    fn into_unit(self) -> CrossComIdl {
        self.unit
    }

    fn r#gen(&self) -> Result<String, Error> {
        let mut out = String::new();
        out.push_str(&format!(
            "#[allow(unused_imports)]\nuse crate as {};\n",
            self.rust_crate()?
        ));

        for item in &self.unit.items {
            match item {
                Item::Interface(interface) => self.gen_interface(interface, &mut out)?,
                Item::Class(class) => out.push_str(&self.gen_class(class)?),
            }
        }

        Ok(out)
    }

    fn rust_crate(&self) -> Result<String, Error> {
        Ok(rust_module(&self.unit)?
            .module_name
            .split("::")
            .next()
            .unwrap()
            .to_string())
    }

    fn find_interface(&self, name: &str) -> Result<&Interface, Error> {
        match self.symbols.get(name) {
            Some(Symbol::Interface(interface)) => Ok(interface),
            Some(Symbol::Class) => Err(Error::Generate(format!(
                "class type cannot be used as interface: {name}"
            ))),
            None => Err(Error::Generate(format!("cannot find base type: {name}"))),
        }
    }

    fn interface_symbol(&self, idl_ty: &str) -> Result<Option<&Interface>, Error> {
        match self.symbols.get(idl_ty) {
            Some(Symbol::Interface(interface)) => Ok(Some(interface)),
            Some(Symbol::Class) => Err(Error::Generate(format!(
                "cannot use class type here: {idl_ty}"
            ))),
            None => Ok(None),
        }
    }

    fn collect_all_methods(&self, iname: &str, only_public: bool) -> Result<Vec<Method>, Error> {
        let interface = self.find_interface(iname)?;
        let mut methods = Vec::new();
        match interface.bases.len() {
            0 => {}
            1 => methods.extend(self.collect_all_methods(&interface.bases[0], only_public)?),
            _ => {
                return Err(Error::Generate(format!(
                    "cannot have more than one parent for interface: {}",
                    interface.name
                )));
            }
        }

        let interface_methods = if only_public {
            interface.public_methods()
        } else {
            interface.methods.clone()
        };
        let module = interface.module.clone();
        methods.extend(interface_methods.into_iter().map(|mut method| {
            method.interface_module = module.clone();
            method
        }));
        Ok(methods)
    }

    fn collect_inherit_chain(&self, iname: &str) -> Result<Vec<Interface>, Error> {
        let interface = self.find_interface(iname)?;
        let mut ifaces = Vec::new();
        match interface.bases.len() {
            0 => {}
            1 => ifaces.extend(self.collect_inherit_chain(&interface.bases[0])?),
            _ => {
                return Err(Error::Generate(format!(
                    "cannot have more than one parent for interface: {}",
                    interface.name
                )));
            }
        }
        ifaces.push(interface.clone());
        Ok(ifaces)
    }

    fn gen_interface_vtbl_methods(&self, iname: &str) -> Result<String, Error> {
        let mut out = String::new();
        for method in self.collect_all_methods(iname, false)? {
            out.push_str(&format!("            {},\n", method.name));
        }
        Ok(out)
    }

    fn gen_class(&self, class: &Class) -> Result<String, Error> {
        let rust_crate = self.rust_crate()?;
        let trait_use = self.gen_trait_use()?;
        let klass_base_field = self.gen_klass_base_field(class)?;
        let query_interface_branches = self.gen_query_interface_branches(class)?;
        let raw_methods = self.gen_raw_method_impl_for_class(class)?;
        let class_ccw_vtbl = self.gen_class_ccw_vtbl(class)?;
        let base_struct = self.gen_base_struct(class)?;
        let name = &class.name;
        Ok(format!(
            r#"
// Class {name}

#[allow(unused)]
#[macro_export]
macro_rules! ComObject_{name} {{
    ($impl_type: ty) => {{

#[allow(dead_code)]
#[allow(non_snake_case)]
#[allow(unused)]
mod {name}_crosscom_impl {{
    use crate as {rust_crate};
    {trait_use}

    #[repr(C)]
    pub struct {name}Ccw {{
        {klass_base_field}
        ref_count: std::sync::atomic::AtomicU32,
        pub inner: $impl_type,
    }}

    unsafe extern "system" fn query_interface(
        this: *const *const std::os::raw::c_void,
        guid: uuid::Uuid,
        retval: &mut *const *const std::os::raw::c_void,
    ) -> std::os::raw::c_long {{ unsafe {{
        let object = {crosscom}::get_object::<{name}Ccw>(this);
        match guid.as_bytes() {{
            {query_interface_branches}
            _ => {crosscom}::ResultCode::ENoInterface as std::os::raw::c_long,
        }}
    }} }}

    unsafe extern "system" fn add_ref(this: *const *const std::os::raw::c_void) -> std::os::raw::c_long {{ unsafe {{
        let object = {crosscom}::get_object::<{name}Ccw>(this);
        let previous = (*object).ref_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        (previous + 1) as std::os::raw::c_long
    }} }}

    unsafe extern "system" fn release(this: *const *const std::os::raw::c_void) -> std::os::raw::c_long {{ unsafe {{
        let object = {crosscom}::get_object::<{name}Ccw>(this);

        let previous = (*object).ref_count.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if previous - 1 == 0 {{
            let _ = Box::from_raw(object as *mut {name}Ccw);
        }}

        (previous - 1) as std::os::raw::c_long
    }} }}

    {raw_methods}

    {class_ccw_vtbl}
    impl {crosscom}::ComObject for $impl_type {{
        type CcwType = {name}Ccw;

        fn create_ccw(self) -> Self::CcwType {{
            Self::CcwType {{
                {base_struct}
                ref_count: std::sync::atomic::AtomicU32::new(0),
                inner: self,
            }}
        }}

        fn get_ccw(&self) -> &Self::CcwType {{
            unsafe {{
                let this = self as *const _ as *const u8;
                let this = this.offset(-({crosscom}::offset_of!({name}Ccw, inner) as isize));
                &*(this as *const Self::CcwType)
            }}
        }}

        fn ccw_inner(ccw: &Self::CcwType) -> &Self {{
            &ccw.inner
        }}
    }}
}}
    }}
}}

// pub use ComObject_{name};
"#,
            crosscom = self.crosscom_module_name
        ))
    }

    fn gen_trait_use(&self) -> Result<String, Error> {
        let mut out = format!("use {}::ComInterface;\n", self.crosscom_module_name);
        for item in &self.unit.items {
            if let Item::Interface(interface) = item {
                let module = interface.module.as_ref().ok_or_else(|| {
                    Error::Generate(format!(
                        "interface {} does not have a module",
                        interface.name
                    ))
                })?;
                out.push_str(&format!(
                    "    use {}::{}Impl;\n",
                    module.module_name, interface.name
                ));
            }
        }
        Ok(out)
    }

    fn gen_klass_base_field(&self, class: &Class) -> Result<String, Error> {
        let mut out = String::new();
        for base in &class.bases {
            let symbol = self.find_interface(base)?;
            let module = symbol.module.as_ref().unwrap();
            out.push_str(&format!("{}: {}::{},\n", base, module.module_name, base));
        }
        Ok(out)
    }

    fn gen_base_struct(&self, class: &Class) -> Result<String, Error> {
        let mut out = String::new();
        for base in &class.bases {
            let symbol = self.find_interface(base)?;
            let module = &symbol.module.as_ref().unwrap().module_name;
            out.push_str(&format!(
                r#"
{base}: unsafe {{ {module}::{base}::from_raw_vtable(
    &GLOBAL_{base}VirtualTable_CCW_FOR_{class_name}.vtable
        as *const {module}::{base}VirtualTable,
) }},
"#,
                class_name = class.name
            ));
        }
        Ok(out)
    }

    fn gen_class_ccw_vtbl(&self, class: &Class) -> Result<String, Error> {
        let mut out = String::new();
        let mut offset = 1isize;
        for base in &class.bases {
            offset -= 1;
            let symbol = self.find_interface(base)?;
            let module = &symbol.module.as_ref().unwrap().module_name;
            let methods = self.gen_interface_vtbl_methods(base)?;
            out.push_str(&format!(
                r#"
#[allow(non_upper_case_globals)]
pub const GLOBAL_{base}VirtualTable_CCW_FOR_{class_name}: {module}::{base}VirtualTableCcw
    = {module}::{base}VirtualTableCcw {{
    offset: {offset},
    vtable: {module}::{base}VirtualTable {{
{methods}
    }},
}};

"#,
                class_name = class.name
            ));
        }
        Ok(out)
    }

    fn gen_query_interface_branches(&self, class: &Class) -> Result<String, Error> {
        let mut out = String::new();
        let mut visited = HashSet::new();
        let mut offset = -1isize;
        for base in &class.bases {
            offset += 1;
            for interface in self.collect_inherit_chain(base)? {
                if !visited.insert(interface.name.clone()) {
                    continue;
                }
                let module = &interface.module.as_ref().unwrap().module_name;
                out.push_str(&format!(
                    r#"
&{module}::{name}::INTERFACE_ID => {{
    *retval = (object as *const *const std::os::raw::c_void).offset({offset});
    add_ref(object as *const *const std::os::raw::c_void);
    {crosscom}::ResultCode::Ok as std::os::raw::c_long
}}
"#,
                    name = interface.name,
                    crosscom = self.crosscom_module_name
                ));
            }
        }
        Ok(out)
    }

    fn gen_raw_method_impl_for_class(&self, class: &Class) -> Result<String, Error> {
        let mut out = String::new();
        for method in &class.methods {
            out.push_str(&self.gen_raw_method_impl(class, method)?);
        }

        let mut visited = HashSet::new();
        let mut ancestors = class.bases.clone();
        while let Some(ancestor) = ancestors.first().cloned() {
            ancestors.remove(0);
            if !visited.insert(ancestor.clone()) {
                continue;
            }
            let interface = self.find_interface(&ancestor)?;
            if interface.name == "IUnknown" {
                continue;
            }
            ancestors.extend(interface.bases.clone());
            for method in &interface.methods {
                let mut method = method.clone();
                method.interface_module = interface.module.clone();
                out.push_str(&self.gen_raw_method_impl(class, &method)?);
            }
        }
        Ok(out)
    }

    fn gen_raw_method_impl(&self, class: &Class, method: &Method) -> Result<String, Error> {
        let raw_params = self.gen_method_raw_params(method)?;
        let arg_names = method
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let field_name = class
            .attrs
            .get("rust_inner_field")
            .map(|field| format!(".{field}"))
            .unwrap_or_default();
        if method.attrs.contains_key("internal") {
            Ok(format!(
                r#"
    fn {method_name}(this: *const *const std::os::raw::c_void{raw_params}) -> {ret_ty} {{
        unsafe {{
            let __crosscom_object = {crosscom}::get_object::<{class_name}Ccw>(this);
            (*__crosscom_object).inner{field_name}.{method_name}({arg_names})
        }}
    }}
"#,
                method_name = method.name,
                ret_ty = method.ret_ty,
                crosscom = self.crosscom_module_name,
                class_name = class.name
            ))
        } else {
            let raw_ret = self.map_raw_type(&method.ret_ty, &[])?;
            let param_mapping = self.gen_method_param_mapping(method)?;
            let call_args = method
                .params
                .iter()
                .map(|param| format!("{}.into()", param.name))
                .collect::<Vec<_>>()
                .join(",");
            let ret_mapping = if method.ret_ty == "&str" || method.ret_ty == "string" {
                "std::ffi::CString::new(ret).unwrap().into_raw() as *const std::os::raw::c_char"
                    .to_string()
            } else if method.ret_ty.trim() == "float?" {
                // NaN-as-None sentinel on the C ABI.
                "match ret { Some(v) => v, None => f32::NAN }".to_string()
            } else {
                "ret.into()".to_string()
            };
            Ok(format!(
                r#"
    unsafe extern "system" fn {method_name}(this: *const *const std::os::raw::c_void{raw_params}) -> {raw_ret} {{ unsafe {{
        {param_mapping}
        let __crosscom_object = {crosscom}::get_object::<{class_name}Ccw>(this);
        let ret = (*__crosscom_object).inner{field_name}.{method_name}({call_args});
        {ret_mapping}
    }} }}
"#,
                method_name = method.name,
                crosscom = self.crosscom_module_name,
                class_name = class.name
            ))
        }
    }

    fn gen_interface(&self, interface: &Interface, out: &mut String) -> Result<(), Error> {
        if interface.codegen_ignore() {
            return Ok(());
        }

        out.push_str(&format!("// Interface {}\n\n", interface.name));
        out.push_str("#[repr(C)]\n#[allow(non_snake_case)]\n");
        out.push_str(&format!("pub struct {}VirtualTable {{\n", interface.name));
        for method in self.collect_all_methods(&interface.name, false)? {
            out.push_str(&format!(
                "    pub {}: {},\n",
                method.name,
                self.gen_method_raw_signature(&method)?
            ));
        }
        out.push_str("}\n\n");

        out.push_str(&format!(
            r#"
#[repr(C)]
#[allow(dead_code)]
pub struct {name}VirtualTableCcw {{
    pub offset: isize,
    pub vtable: {name}VirtualTable,
}}

#[repr(C)]
#[allow(dead_code)]
pub struct {name} {{
    vtable: *const {name}VirtualTable,
}}

#[allow(dead_code)]
#[allow(non_snake_case)]
#[allow(unused)]
impl {name} {{
    #[doc(hidden)]
    pub const unsafe fn from_raw_vtable(vtable: *const {name}VirtualTable) -> Self {{
        Self {{ vtable }}
    }}

    #[doc(hidden)]
    pub unsafe fn raw_vtable(&self) -> *const {name}VirtualTable {{
        self.vtable
    }}

    {safe_wrappers}

    pub fn uuid() -> uuid::Uuid {{
        use crosscom::ComInterface;
        uuid::Uuid::from_bytes({name}::INTERFACE_ID)
    }}
}}
"#,
            name = interface.name,
            safe_wrappers = self.gen_interface_method_safe_wrapper(interface)?
        ));

        out.push_str(&format!("pub trait {}Impl {{\n", interface.name));
        for method in &interface.methods {
            let mut method = method.clone();
            method.interface_module = interface.module.clone();
            out.push_str(&format!("    {};\n", self.gen_method_signature2(&method)?));
        }
        out.push_str("}\n");

        let uuid = interface.attrs.get("uuid").ok_or_else(|| {
            Error::Generate(format!("interface {} is missing uuid", interface.name))
        })?;
        out.push_str(&format!(
            r#"
impl {crosscom}::ComInterface for {name} {{
    // {uuid}
    const INTERFACE_ID: [u8; 16] = {uuid_bytes};
}}

"#,
            crosscom = self.crosscom_module_name,
            name = interface.name,
            uuid_bytes = uuid_to_hex_array(uuid)?
        ));

        Ok(())
    }

    fn gen_interface_method_safe_wrapper(&self, interface: &Interface) -> Result<String, Error> {
        let mut out = String::new();
        for method in self.collect_all_methods(&interface.name, false)? {
            if method.name == "query_interface" {
                out.push_str(&format!(
                    r#"
pub fn query_interface<T: {crosscom}::ComInterface>(&self) -> Option<{crosscom}::ComRc<T>> {{
    let this = self as *const {interface_name} as *const *const std::os::raw::c_void;
    let mut raw = 0 as *const *const std::os::raw::c_void;
    let guid = uuid::Uuid::from_bytes(T::INTERFACE_ID);
    let ret_val = unsafe {{ ((*self.vtable).query_interface)(this, guid, &mut raw) }};
    if ret_val != 0 {{
        None
    }} else {{
        Some(unsafe {{ {crosscom}::ComRc::<T>::from_raw_pointer(raw) }})
    }}
}}
"#,
                    crosscom = self.crosscom_module_name,
                    interface_name = interface.name
                ));
            } else {
                let signature = self.gen_method_signature2(&method)?;
                let array_args = method
                    .params
                    .iter()
                    .filter(|param| matches!(param.ty.trim(), "int[]" | "float[]"))
                    .map(|param| {
                        format!(
                            "let __crosscom_{name}_array = {crosscom}::PrimitiveArray {{ data: {name}.as_ptr(), len: {name}.len() }};",
                            name = param.name,
                            crosscom = self.crosscom_module_name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n        ");
                let call_args = method
                    .params
                    .iter()
                    .map(|param| {
                        if !method.attrs.contains_key("internal")
                            && (param.ty == "&str" || param.ty == "string")
                        {
                            format!("std::ffi::CString::new({}).unwrap().as_ptr()", param.name)
                        } else if matches!(param.ty.trim(), "int[]" | "float[]") {
                            format!("&__crosscom_{}_array", param.name)
                        } else {
                            format!("{}.into()", param.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let ret_mapping = if method.ret_ty == "&str" || method.ret_ty == "string" {
                    "let ret = if ret.is_null() { \"\" } else { std::ffi::CStr::from_ptr(ret).to_str().unwrap() };".to_string()
                } else {
                    self.gen_method_ret_mapping(&method)?
                };
                out.push_str(&format!(
                    r#"
pub {signature} {{
    unsafe {{
        {array_args}
        let this = self as *const {interface_name} as *const *const std::os::raw::c_void;
        let ret = ((*self.vtable).{method_name})(this{call_args_prefix});
        {ret_mapping}
        ret
    }}
}}
"#,
                    interface_name = interface.name,
                    method_name = method.name,
                    call_args_prefix = if call_args.is_empty() {
                        String::new()
                    } else {
                        format!(", {call_args}")
                    }
                ));
            }
        }
        Ok(out)
    }

    fn gen_method_raw_signature(&self, method: &Method) -> Result<String, Error> {
        let params = self.gen_method_raw_params(method)?;
        if method.attrs.contains_key("internal") {
            Ok(format!(
                "fn(this: *const *const std::os::raw::c_void{params}) -> {}",
                method.ret_ty
            ))
        } else {
            Ok(format!(
                "unsafe extern \"system\" fn(this: *const *const std::os::raw::c_void{params}) -> {}",
                self.map_raw_type(&method.ret_ty, &[])?
            ))
        }
    }

    fn gen_method_raw_params(&self, method: &Method) -> Result<String, Error> {
        let mut out = String::new();
        for param in &method.params {
            let ty = if method.attrs.contains_key("internal") {
                self.map_rust_internal_type(
                    &param.ty,
                    method.interface_module.as_ref().ok_or_else(|| {
                        Error::Generate(format!(
                            "method {} does not have an interface module",
                            method.name
                        ))
                    })?,
                )?
            } else {
                self.map_raw_type(&param.ty, &param.attrs)?
            };
            out.push_str(&format!(", {}: {}", param.name, ty));
        }
        Ok(out)
    }

    fn gen_method_param_mapping(&self, method: &Method) -> Result<String, Error> {
        let mut out = String::new();
        for param in &method.params {
            if method.attrs.contains_key("internal") {
                let ty = self.map_rust_internal_type(
                    &param.ty,
                    method.interface_module.as_ref().ok_or_else(|| {
                        Error::Generate(format!(
                            "method {} does not have an interface module",
                            method.name
                        ))
                    })?,
                )?;
                out.push_str(&format!("let {}: {} = {};\n", param.name, ty, param.name));
            } else {
                out.push_str(&format!(
                    "let {}: {} = {};\n",
                    param.name,
                    self.map_type(&param.ty, true)?,
                    self.gen_param_ty_convert(param)
                ));
            }
        }
        Ok(out)
    }

    fn gen_method_ret_mapping(&self, method: &Method) -> Result<String, Error> {
        if method.attrs.contains_key("internal") {
            Ok(String::new())
        } else {
            Ok(format!(
                "let ret: {} = {};",
                self.map_type(&method.ret_ty, false)?,
                self.gen_ret_ty_convert(method)
            ))
        }
    }

    fn gen_method_signature2(&self, method: &Method) -> Result<String, Error> {
        if matches!(method.ret_ty.trim(), "int[]" | "float[]") {
            return Err(Error::Generate(format!(
                "method {} cannot return primitive arrays; primitive arrays are currently input-only",
                method.name
            )));
        }
        let mut params = Vec::new();
        for param in &method.params {
            let ty = if method.attrs.contains_key("internal") {
                param.ty.clone()
            } else {
                self.map_type(&param.ty, true)?
            };
            params.push(format!("{}: {}", param.name, ty));
        }

        let ret_ty = if method.attrs.contains_key("internal") {
            method.ret_ty.clone()
        } else {
            self.map_type(&method.ret_ty, true)?
        };

        Ok(format!(
            "fn {}(&self, {}) -> {}",
            method.name,
            params.join(", "),
            ret_ty
        ))
    }

    fn gen_param_ty_convert(&self, param: &MethodParameter) -> String {
        if param.ty == "&str" || param.ty == "string" {
            return format!(
                "unsafe {{ std::ffi::CStr::from_ptr({}).to_str().unwrap() }}",
                param.name
            );
        }
        if let Some(inner) = param.ty.strip_suffix("[]")
            && matches!(inner.trim(), "int" | "float")
        {
            return format!(
                "unsafe {{ let array = &*{}; std::slice::from_raw_parts(array.data, array.len) }}",
                param.name
            );
        }
        match type_map(&param.ty).and_then(|mapped| mapped.2) {
            Some(conversion) => format!("{}{}", param.name, conversion),
            None => format!("{}.into()", param.name),
        }
    }

    fn gen_ret_ty_convert(&self, method: &Method) -> String {
        if method.ret_ty == "&str" || method.ret_ty == "string" {
            return "std::ffi::CString::new(ret).unwrap().into_raw() as *const std::os::raw::c_char".to_string();
        }
        // `?float` uses NaN as the absence sentinel on the C ABI;
        // the safe wrapper recovers `Option<f32>` here.
        if method.ret_ty.trim() == "float?" {
            return "if ret.is_nan() { None } else { Some(ret) }".to_string();
        }
        match type_map(&method.ret_ty).and_then(|mapped| mapped.2) {
            Some(conversion) => format!("ret{conversion}"),
            None => "ret.into()".to_string(),
        }
    }

    fn map_rust_internal_type(
        &self,
        rust_ty: &str,
        method_iface_module: &Module,
    ) -> Result<String, Error> {
        if rust_ty.contains("crate::") {
            let method_crate = method_iface_module.module_name.split("::").next().unwrap();
            let current_crate = rust_module(&self.unit)?
                .module_name
                .split("::")
                .next()
                .unwrap();
            if method_crate != current_crate {
                return Ok(rust_ty.replace("crate::", &format!("{method_crate}::")));
            }
        }
        Ok(rust_ty.to_string())
    }

    fn map_raw_type(&self, idl_ty: &str, attrs: &[String]) -> Result<String, Error> {
        let is_out = attrs.iter().any(|attr| attr == "out");
        if idl_ty.ends_with("[]") {
            let inner = idl_ty.strip_suffix("[]").unwrap().trim();
            if let Some((raw, _, _)) = type_map(inner)
                && matches!(inner, "int" | "float")
            {
                Ok(format!(
                    "*const {}::PrimitiveArray<{raw}>",
                    self.crosscom_module_name
                ))
            } else {
                Ok("*const *const std::os::raw::c_void".to_string())
            }
        } else if let Some(inner) = idl_ty.strip_suffix('?') {
            let inner = inner.trim();
            // Nullable primitives travel by-value with a sentinel:
            // float? uses NaN-as-None on the C ABI. The safe wrapper
            // checks `is_nan()` to recover the Rust `Option<f32>`.
            if inner == "float" {
                Ok("std::os::raw::c_float".to_string())
            } else {
                // Nullable interface: nullable pointer.
                Ok("crosscom::RawPointer".to_string())
            }
        } else if let Some((raw, _, _)) = type_map(idl_ty) {
            Ok(raw.to_string())
        } else if self.interface_symbol(idl_ty)?.is_some() {
            if is_out {
                Ok("&mut *const *const std::os::raw::c_void".to_string())
            } else {
                Ok("*const *const std::os::raw::c_void".to_string())
            }
        } else {
            Err(Error::Generate(format!("cannot find type: {idl_ty}")))
        }
    }

    fn map_type(&self, idl_ty: &str, mod_prefix: bool) -> Result<String, Error> {
        if let Some(inner_idl_ty) = idl_ty.strip_suffix("[]") {
            if let Some((_, safe, _)) = type_map(inner_idl_ty.trim())
                && matches!(inner_idl_ty.trim(), "int" | "float")
            {
                return Ok(format!("&[{safe}]"));
            }
            if let Some(interface) = self.interface_symbol(inner_idl_ty)? {
                let module = &interface.module.as_ref().unwrap().module_name;
                return Ok(format!(
                    "{}::ObjectArray<{}::{}>",
                    self.crosscom_module_name, module, interface.name
                ));
            }
        } else if let Some(inner_idl_ty) = idl_ty.strip_suffix('?') {
            let inner = inner_idl_ty.trim();
            // Nullable primitive: emit `Option<T>` for the safe Rust
            // surface. Currently limited to `float?` — extend here
            // (and in `map_raw_type` / `gen_ret_ty_convert` /
            // `gen_param_ty_convert`) when new nullable primitives
            // are needed.
            if inner == "float" {
                return Ok("Option<f32>".to_string());
            }
            if let Some(interface) = self.interface_symbol(inner)? {
                let module = &interface.module.as_ref().unwrap().module_name;
                return Ok(format!(
                    "Option<crosscom::ComRc<{}::{}>>",
                    module, interface.name
                ));
            }
        } else if let Some((_, mapped, _)) = type_map(idl_ty) {
            return Ok(mapped.to_string());
        } else if let Some(interface) = self.interface_symbol(idl_ty)? {
            if mod_prefix {
                let module = &interface.module.as_ref().unwrap().module_name;
                return Ok(format!(
                    "{}::ComRc<{}::{}>",
                    self.crosscom_module_name, module, interface.name
                ));
            }
            let module = &interface.module.as_ref().unwrap().module_name;
            return Ok(format!(
                "{}::ComRc<{}::{}>",
                self.crosscom_module_name, module, interface.name
            ));
        }

        Err(Error::Generate(format!("cannot find type: {idl_ty}")))
    }
}

fn type_map(idl_ty: &str) -> Option<(&'static str, &'static str, Option<&'static str>)> {
    match idl_ty {
        "long" => Some(("std::os::raw::c_long", "std::os::raw::c_long", None)),
        "longlong" => Some(("std::os::raw::c_longlong", "std::os::raw::c_longlong", None)),
        "int" => Some(("std::os::raw::c_int", "std::os::raw::c_int", None)),
        "float" => Some(("std::os::raw::c_float", "f32", None)),
        "byte" => Some(("std::os::raw::c_uchar", "std::os::raw::c_uchar", None)),
        "byte*" => Some((
            "*const std::os::raw::c_uchar",
            "*const std::os::raw::c_uchar",
            None,
        )),
        "UUID" => Some(("uuid::Uuid", "uuid::Uuid", None)),
        "&str" | "string" => Some(("*const std::os::raw::c_char", "&str", None)),
        "bool" => Some(("std::os::raw::c_int", "bool", Some(" != 0"))),
        "void" => Some(("()", "()", None)),
        _ => None,
    }
}

fn uuid_to_hex_array(id: &str) -> Result<String, Error> {
    let bytes = parse_uuid_bytes(id)?;
    Ok(format!(
        "[{}]",
        bytes
            .iter()
            .map(|byte| format!("{byte}u8"))
            .collect::<Vec<_>>()
            .join(",")
    ))
}

pub(crate) fn parse_uuid_bytes(id: &str) -> Result<[u8; 16], Error> {
    let hex = id.replace('-', "");
    if hex.len() != 32 {
        return Err(Error::Generate(format!("invalid UUID: {id}")));
    }
    let mut bytes = [0u8; 16];
    for (idx, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[idx * 2..idx * 2 + 2], 16)
            .map_err(|_| Error::Generate(format!("invalid UUID: {id}")))?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_repository_idls() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let idl_dir = manifest_dir.join("..").join("idl");
        for idl_name in [
            "crosscom.idl",
            "editor.idl",
            "openpal3.idl",
            "openpal4.idl",
            "openpal5.idl",
            "openswd5.idl",
            "radiance.idl",
            "test.idl",
            "yaobow.idl",
        ] {
            let generated = generate(idl_dir.join(idl_name)).unwrap();
            assert!(!generated.source.is_empty(), "{idl_name}");
            assert!(!generated.dependencies.is_empty(), "{idl_name}");
        }
    }

    #[test]
    fn generates_protosept_for_repository_idls() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let idl_dir = manifest_dir.join("..").join("idl");
        for idl_name in [
            "crosscom.idl",
            "editor.idl",
            "radiance.idl",
            "test.idl",
            "yaobow.idl",
            "openpal3.idl",
            "openpal4.idl",
            "openpal5.idl",
            "openswd5.idl",
        ] {
            let generated = generate_protosept(idl_dir.join(idl_name))
                .unwrap_or_else(|err| panic!("protosept gen failed for {idl_name}: {err}"));
            assert!(
                !generated.source.is_empty(),
                "{idl_name}: empty protosept output"
            );
            // Sanity: no leftover Rust syntax leaked into the protosept output.
            assert!(
                !generated.source.contains("crosscom::"),
                "{idl_name}: contains crosscom:: which is Rust-only"
            );
            assert!(
                !generated.source.contains("ComRc<"),
                "{idl_name}: contains ComRc<...> which is Rust-only"
            );
        }
    }

    #[test]
    fn protosept_radiance_emits_expected_shape() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let idl_dir = manifest_dir.join("..").join("idl");
        let out = generate_protosept(idl_dir.join("radiance.idl"))
            .unwrap()
            .source;

        // IDirector should have its UUID constant + a @foreign proto with
        // activate/update.
        assert!(out.contains("pub let IDirector_UUID: string ="), "{out}");
        assert!(out.contains("pub proto IDirector"), "{out}");
        assert!(
            out.contains("@foreign(dispatcher=\"com.invoke\", finalizer=\"com.release\""),
            "{out}"
        );
        assert!(
            out.contains("type_tag=\"radiance.comdef.IDirector\""),
            "{out}"
        );
        assert!(
            out.contains("fn activate(self: &IDirector) -> int"),
            "{out}"
        );
        // Interface returns expose retained references, not foreign carrier boxes.
        assert!(
            out.contains("fn update(self: &IDirector, delta_sec: float) -> ?&IDirector"),
            "{out}"
        );
        assert!(
            out.contains("director: &IDirector"),
            "interface arguments must retain identity: {out}"
        );
        assert!(
            !out.replace("box<IScene>", "")
                .replace("box<array<int>>", "")
                .replace("box<array<float>>", "")
                .contains("box<"),
            "only explicitly owned interfaces expose carriers: {out}"
        );
        assert!(out.contains("scene: box<IScene>"), "{out}");
        assert!(out.contains("-> ?box<IScene>"), "{out}");
        let bridge = generate_script_bridge(
            idl_dir.join("radiance.idl"),
            "radiance_scripting",
            "script_bridges",
        )
        .unwrap()
        .source;
        assert!(bridge.contains("register_scene_owned_proto"), "{bridge}");
        assert!(!bridge.contains("pub fn wrap_scene("), "{bridge}");
        assert!(
            out.contains("self: refmut<IUiHost>"),
            "host-only receivers remain synchronous views: {out}"
        );

        // No more class Handle structs.
        assert!(!out.contains("ApplicationHandle"), "{out}");
        assert!(!out.contains("@intrinsic"), "{out}");

        // No Rust-only modules colon syntax. Strip the comment-line
        // `// Module: ...::...` first.
        let body: String = out
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!body.contains("::"), "body still contains ::\n{body}");
    }

    #[test]
    fn protosept_interface_collections_keep_their_array_shape() {
        let unit = parse_source(
            r#"
module(rust) test;
[uuid(6ac46481-7efa-45ff-a279-687b4603c746)]
interface IItem {
    IItem[] children();
    IItem? selected();
}
"#,
        )
        .unwrap();
        let out = protosept::generate(unit).unwrap();
        assert!(out.contains("-> array<&IItem>"), "{out}");
        assert!(out.contains("-> ?&IItem"), "{out}");
    }

    #[test]
    fn primitive_arrays_generate_boxed_script_slices() {
        let unit = parse_source(
            r#"
            module(rust) foo;
[uuid(11111111-1111-1111-1111-111111111111)]
interface IArrayHost {
    void submit(int[] ids, float[] values);
}
"#,
        )
        .unwrap();
        let protosept = protosept::generate(unit.clone()).unwrap();
        assert!(
            protosept.contains("ids: box<array<int>>, values: box<array<float>>"),
            "{protosept}"
        );
        let rust = RustGen::new(unit).unwrap().r#gen().unwrap();
        assert!(rust.contains("ids: &[std::os::raw::c_int]"), "{rust}");
        assert!(rust.contains("values: &[f32]"), "{rust}");
        assert!(
            rust.contains("PrimitiveArray<std::os::raw::c_int>"),
            "{rust}"
        );
        assert!(
            rust.contains("PrimitiveArray<std::os::raw::c_float>"),
            "{rust}"
        );
    }

    #[test]
    fn parses_uuid_bytes_in_network_order() {
        assert_eq!(
            parse_uuid_bytes("00000000-0000-0000-C000-000000000046").unwrap(),
            [
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x46,
            ]
        );
    }

    /// The host dispatcher computes a method's vtable slot as
    /// `3 + (method's index inside the @foreign proto)`. The +3 skips
    /// IUnknown's vtable prefix; the per-proto index must match the
    /// flattened (bases first, then own methods, IDL declaration order)
    /// walk that the IDL author wrote. This test pins that invariant down
    /// against a concrete IDL: any reordering of method emission would
    /// silently break dispatch for every downstream method.
    #[test]
    fn protosept_emits_methods_in_vtable_order() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let idl_dir = manifest_dir.join("..").join("idl");
        let out = generate_protosept(idl_dir.join("radiance.idl"))
            .unwrap()
            .source;

        // Find the `pub proto IDirector { ... }` block.
        let body = extract_proto_body(&out, "IDirector");
        let methods: Vec<&str> = body
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                if l.starts_with("fn ") {
                    let name = l.trim_start_matches("fn ").split('(').next().unwrap();
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        // IDirector's IDL declares (in order): activate, update,
        // deactivate. Activate/update precede deactivate; the
        // deactivate slot is fixed at the end so engine code and
        // proto_ccw vtables can rely on a stable index for the
        // lifecycle hook.
        assert_eq!(
            methods,
            vec!["activate", "update", "deactivate"],
            "IDirector method order changed (vtable slots would shift)"
        );

        let body = extract_proto_body(&out, "ISceneManager");
        let methods: Vec<&str> = body
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                if l.starts_with("fn ") {
                    let name = l.trim_start_matches("fn ").split('(').next().unwrap();
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        // ISceneManager's IDL declares (in order): update, scene, director,
        // set_director, push_scene, pop_scene, unload_all_scenes,
        // unset_director, camera.
        assert_eq!(
            methods,
            vec![
                "update",
                "scene",
                "director",
                "set_director",
                "push_scene",
                "pop_scene",
                "unload_all_scenes",
                "unset_director",
                "camera",
            ],
            "ISceneManager method order changed (vtable slots would shift)"
        );
    }

    #[cfg(test)]
    fn extract_proto_body<'a>(src: &'a str, iface: &str) -> &'a str {
        let needle = format!("pub proto {iface} {{");
        let start = src.find(&needle).expect("proto not found") + needle.len();
        let rest = &src[start..];
        let end = rest.find("\n}").expect("proto end not found");
        &rest[..end]
    }

    // ---------- comment-support tests (p7_quirks #6) ----------

    #[test]
    fn parses_line_comments_at_top_level() {
        let src = r#"
            // top-level comment before module
            module(rust) demo::comments;

            // before interface
            [uuid(00000000-0000-0000-0000-000000000001)]
            interface IFoo: IUnknown {
                int answer(); // trailing comment after method
                // between methods
                void noop();
            }
        "#;
        let unit = parse_source(src).unwrap();
        assert_eq!(unit.items.len(), 1);
        match &unit.items[0] {
            Item::Interface(i) => {
                assert_eq!(i.name, "IFoo");
                let names: Vec<&str> = i.methods.iter().map(|m| m.name.as_str()).collect();
                assert_eq!(names, vec!["answer", "noop"]);
            }
            _ => panic!("expected interface"),
        }
    }

    #[test]
    fn parses_block_comments() {
        let src = r#"
            module(rust) demo::comments;
            /* leading
               multi-line
               block comment */
            [uuid(00000000-0000-0000-0000-000000000002)]
            interface IBar: IUnknown {
                /* before method */ int a(); /* after method, before next */ void b();
            }
        "#;
        let unit = parse_source(src).unwrap();
        match &unit.items[0] {
            Item::Interface(i) => {
                let names: Vec<&str> = i.methods.iter().map(|m| m.name.as_str()).collect();
                assert_eq!(names, vec!["a", "b"]);
            }
            _ => panic!("expected interface"),
        }
    }

    #[test]
    fn unterminated_block_comment_is_a_parse_error() {
        let src = r#"
            module(rust) demo::comments;
            /* this block comment never closes
            interface IBaz: IUnknown { int a(); }
        "#;
        let err = parse_source(src).unwrap_err();
        assert!(
            err.contains("unterminated block comment"),
            "unexpected error message: {err}"
        );
    }

    // ---------- transitive-imports tests (p7_quirks #8) ----------

    fn write_idl(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn transitive_imports_chain_a_to_b_to_c() {
        let tmp =
            std::env::temp_dir().join(format!("ccidl-transitive-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        write_idl(
            &tmp,
            "c.idl",
            "module(rust) demo::c;\n\
             [uuid(00000000-0000-0000-0000-0000000000c1)]\n\
             interface IFromC: IUnknown { int c_method(); }\n",
        );
        write_idl(
            &tmp,
            "b.idl",
            "module(rust) demo::b;\n\
             import c.idl;\n\
             [uuid(00000000-0000-0000-0000-0000000000b1)]\n\
             interface IFromB: IUnknown { int b_method(); }\n",
        );
        let a_path = write_idl(
            &tmp,
            "a.idl",
            "module(rust) demo::a;\n\
             import b.idl;\n\
             [uuid(00000000-0000-0000-0000-0000000000a1)]\n\
             interface IFromA: IUnknown { int a_method(); }\n",
        );

        let mut unit = parse_file(&a_path).unwrap();
        process_imports(&a_path, &mut unit).unwrap();

        let mut by_origin: Vec<(String, String)> = unit
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Interface(i) => Some((
                    i.attrs
                        .get("idl_origin")
                        .cloned()
                        .unwrap_or_else(|| "<root>".to_string()),
                    i.name.clone(),
                )),
                _ => None,
            })
            .collect();
        by_origin.sort();
        assert_eq!(
            by_origin,
            vec![
                ("<root>".to_string(), "IFromA".to_string()),
                ("b".to_string(), "IFromB".to_string()),
                ("c".to_string(), "IFromC".to_string()),
            ],
            "transitive import did not pull IFromC with idl_origin=c"
        );

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn transitive_imports_diamond_dedupes() {
        let tmp =
            std::env::temp_dir().join(format!("ccidl-transitive-diamond-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        write_idl(
            &tmp,
            "c.idl",
            "module(rust) demo::c;\n\
             [uuid(00000000-0000-0000-0000-0000000000c1)]\n\
             interface IFromC: IUnknown { int c_method(); }\n",
        );
        write_idl(
            &tmp,
            "b.idl",
            "module(rust) demo::b;\n\
             import c.idl;\n",
        );
        write_idl(
            &tmp,
            "d.idl",
            "module(rust) demo::d;\n\
             import c.idl;\n",
        );
        let a_path = write_idl(
            &tmp,
            "a.idl",
            "module(rust) demo::a;\n\
             import b.idl;\n\
             import d.idl;\n\
             [uuid(00000000-0000-0000-0000-0000000000a1)]\n\
             interface IFromA: IUnknown { int a_method(); }\n",
        );

        let mut unit = parse_file(&a_path).unwrap();
        process_imports(&a_path, &mut unit).unwrap();

        let c_count = unit
            .items
            .iter()
            .filter(|item| matches!(item, Item::Interface(i) if i.name == "IFromC"))
            .count();
        assert_eq!(
            c_count, 1,
            "IFromC should appear exactly once even when reachable via a diamond"
        );

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn lang_scoped_attribute_parses_and_lang_flag_reports_membership() {
        let src = r#"
            module(rust) demo::langattrs;

            [uuid(00000000-0000-0000-0000-000000000010), protosept(scriptable)]
            interface IScripted: IUnknown { void invoke(); }

            [uuid(00000000-0000-0000-0000-000000000011),
             protosept(scriptable, host_only)]
            interface IMulti: IUnknown { void noop(); }

            [uuid(00000000-0000-0000-0000-000000000012),
             csharp(internal_only)]
            interface IPlain: IUnknown { void noop(); }
        "#;
        let unit = parse_source(src).unwrap();
        let by_name = |n: &str| {
            unit.items
                .iter()
                .find_map(|item| match item {
                    Item::Interface(i) if i.name == n => Some(i),
                    _ => None,
                })
                .unwrap()
        };

        let scripted = by_name("IScripted");
        assert!(scripted.lang_flag("protosept", "scriptable"));
        assert!(!scripted.lang_flag("protosept", "host_only"));
        assert!(!scripted.lang_flag("csharp", "scriptable"));

        let multi = by_name("IMulti");
        assert!(multi.lang_flag("protosept", "scriptable"));
        assert!(multi.lang_flag("protosept", "host_only"));

        // Unknown language scopes are parsed but ignored by other lang
        // queries.
        let plain = by_name("IPlain");
        assert!(!plain.lang_flag("protosept", "scriptable"));
        assert!(plain.lang_flag("csharp", "internal_only"));
    }

    #[test]
    fn protosept_scriptable_attribute_is_present_on_known_idl_interfaces() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let idl_dir = manifest_dir.join("..").join("idl");
        // Each entry: (idl file, interface name).
        let expected = [
            ("crosscom.idl", "IAction"),
            ("radiance.idl", "IDirector"),
            ("radiance.idl", "IUiLayer"),
            ("pal4_debug.idl", "IPal4DebugOverlay"),
        ];
        for (file, iface) in expected {
            let mut unit = parse_file(&idl_dir.join(file)).unwrap();
            process_imports(&idl_dir.join(file), &mut unit).unwrap();
            let found = unit.items.iter().any(|item| match item {
                Item::Interface(i) => {
                    i.name == iface && !i.codegen_ignore() && i.lang_flag("protosept", "scriptable")
                }
                _ => false,
            });
            assert!(found, "{file}::{iface} should be [protosept(scriptable)]");
        }
    }
}
