use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::rendering::{ProgramHandle, ProgramKey, ProgramSpec};

use super::device::Device;
use super::shader::VulkanShader;

/// Device-local cache of `VulkanShader` instances keyed by [`ProgramKey`].
/// Each installed program's two `vk::ShaderModule` objects are created once
/// and assigned a monotonic [`ProgramHandle`] for draw-call sorting.
pub struct VulkanShaderCache {
    device: Rc<Device>,
    next_handle: Cell<u32>,
    shaders: RefCell<HashMap<ProgramKey, (ProgramHandle, ProgramSpec, Rc<VulkanShader>)>>,
}

fn descriptors_match(a: ProgramSpec, b: ProgramSpec) -> bool {
    let da = a.desc();
    let db = b.desc();
    std::ptr::eq(da, db) || da == db
}

impl VulkanShaderCache {
    pub fn new(device: Rc<Device>) -> Self {
        Self {
            device,
            next_handle: Cell::new(0),
            shaders: RefCell::new(HashMap::new()),
        }
    }

    pub fn get_or_create(&self, spec: impl Into<ProgramSpec>) -> (ProgramHandle, Rc<VulkanShader>) {
        let spec = spec.into();
        let key = spec.key();
        let mut shaders = self.shaders.borrow_mut();
        if let Some(entry) = shaders.get(&key) {
            assert!(
                descriptors_match(entry.1, spec),
                "conflicting ProgramDesc registered for ProgramKey {:?} (existing id={:?}, new id={:?})",
                key,
                entry.1.desc().id,
                spec.desc().id,
            );
            return (entry.0, entry.2.clone());
        }

        let handle = ProgramHandle(self.next_handle.get());
        self.next_handle.set(handle.0 + 1);
        let shader = Rc::new(VulkanShader::from_spec(spec, self.device.clone()).unwrap());
        shaders.insert(key, (handle, spec, shader.clone()));
        (handle, shader)
    }

    #[cfg(test)]
    pub fn handle_for(&self, key: ProgramKey) -> Option<ProgramHandle> {
        self.shaders.borrow().get(&key).map(|entry| entry.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::{ProgramDesc, TEXTURED_LIGHTMAP_PROGRAM};

    #[test]
    fn descriptors_match_detects_conflicting_descriptors_with_same_key() {
        use crate::rendering::{
            BillboardMode, BlendAlphaPolicy, ShadowCasterPolicy, SurfaceRole, VertexComponents,
        };
        static CONFLICTING_SPEC: ProgramDesc = ProgramDesc {
            custom_spec_constants: &[(42, 1)],
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static CONFLICTING_BLEND: ProgramDesc = ProgramDesc {
            blend_alpha: BlendAlphaPolicy::StraightAlpha,
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static CONFLICTING_SHADOW: ProgramDesc = ProgramDesc {
            shadow_caster: ShadowCasterPolicy::None,
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static CONFLICTING_BILLBOARD: ProgramDesc = ProgramDesc {
            billboard: BillboardMode::ViewAligned,
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static CONFLICTING_SURFACE: ProgramDesc = ProgramDesc {
            surface_role: SurfaceRole::Water,
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static CONFLICTING_LAYOUT: ProgramDesc = ProgramDesc {
            vertex_components: VertexComponents::POSITION,
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        static IDENTICAL_COPY: ProgramDesc = ProgramDesc {
            ..TEXTURED_LIGHTMAP_PROGRAM
        };
        assert!(descriptors_match(
            ProgramSpec(&TEXTURED_LIGHTMAP_PROGRAM),
            ProgramSpec(&TEXTURED_LIGHTMAP_PROGRAM)
        ));
        assert!(descriptors_match(
            ProgramSpec(&TEXTURED_LIGHTMAP_PROGRAM),
            ProgramSpec(&IDENTICAL_COPY)
        ));
        for conflict in [
            &CONFLICTING_SPEC,
            &CONFLICTING_BLEND,
            &CONFLICTING_SHADOW,
            &CONFLICTING_BILLBOARD,
            &CONFLICTING_SURFACE,
            &CONFLICTING_LAYOUT,
        ] {
            assert!(
                !descriptors_match(
                    ProgramSpec(&TEXTURED_LIGHTMAP_PROGRAM),
                    ProgramSpec(conflict)
                ),
                "expected conflict detection for {:?}",
                conflict
            );
        }
    }
}
