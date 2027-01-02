use std::cell::{Cell, RefCell, RefMut};
use std::rc::Rc;

use crate::{
    math::{BoundingSphere, Mat44, Vec3},
    rendering::{MaterialParams, RenderObject, UvTransform, VertexBuffer, VertexComponents},
};

use super::material::VitaGLMaterial;

pub(in crate::rendering) struct VitaGlResourceOwner;

pub struct VitaGLRenderObject {
    owner: Rc<VitaGlResourceOwner>,
    buffers: [u32; 2],
    vertices: RefCell<VertexBuffer>,
    material: Rc<VitaGLMaterial>,
    follow_up: Option<(Rc<VitaGLMaterial>, bool)>,
    indices: Vec<u32>,
    uv_transform: Cell<Option<UvTransform>>,

    local_bounds: Cell<Option<(Vec3, Vec3)>>,
    light_centroid: Cell<Vec3>,
}

impl RenderObject for VitaGLRenderObject {
    fn set_uv_xform(&self, scale: [f32; 2], offset: [f32; 2]) {
        self.set_uv_affine(UvTransform::diagonal(scale, offset));
    }

    fn set_uv_affine(&self, transform: UvTransform) {
        self.uv_transform.set(Some(transform));
    }

    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        self.local_bounds
            .get()
            .map(|(min, max)| ([min.x, min.y, min.z], [max.x, max.y, max.z]))
    }

    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.vertices.borrow_mut());
        let vertices = self.vertices.borrow();
        // The upload invalidates the static bounds; do not walk deformed vertices again.
        self.local_bounds.set(None);
        if self.material.program_spec().uses_instance_lights()
            && self.material.params().light_sample_point.is_none()
        {
            self.light_centroid
                .set(centroid(local_bounds(&vertices, &self.indices)));
        }
        unsafe {
            use vitagl_sys::*;
            glBindBuffer(GL_ARRAY_BUFFER, self.buffers[0]);
            glBufferData(
                GL_ARRAY_BUFFER,
                vertices.data().len() as i32,
                vertices.data().as_ptr() as *const _,
                GL_DYNAMIC_DRAW,
            );
        }
    }
}

impl VitaGLRenderObject {
    pub(super) fn new(
        owner: Rc<VitaGlResourceOwner>,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material: Rc<VitaGLMaterial>,
        follow_up: Option<(Rc<VitaGLMaterial>, bool)>,
        host_dynamic: bool,
    ) -> anyhow::Result<Self> {
        let mut buffers = [0; 2];
        let vertex_bytes = i32::try_from(vertices.data().len())?;
        let index_bytes = i32::try_from(std::mem::size_of_val(indices.as_slice()))?;

        unsafe {
            use vitagl_sys::*;
            let _ = glGetError();
            glGenBuffers(buffers.len() as i32, buffers.as_mut_ptr());
            let error = glGetError();
            if buffers.contains(&0) || error != GL_NO_ERROR {
                glDeleteBuffers(buffers.len() as i32, buffers.as_ptr());
                anyhow::bail!("allocate VitaGL mesh buffers: GL error {error:#x}");
            }
            glBindBuffer(GL_ARRAY_BUFFER, buffers[0]);
            glBufferData(
                GL_ARRAY_BUFFER,
                vertex_bytes,
                vertices.data().as_ptr() as *const _,
                if host_dynamic {
                    GL_DYNAMIC_DRAW
                } else {
                    GL_STATIC_DRAW
                },
            );
            glBindBuffer(GL_ARRAY_BUFFER, 0);

            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, buffers[1]);
            glBufferData(
                GL_ELEMENT_ARRAY_BUFFER,
                index_bytes,
                indices.as_ptr() as *const _,
                GL_STATIC_DRAW,
            );
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
            let error = glGetError();
            if error != GL_NO_ERROR {
                glDeleteBuffers(buffers.len() as i32, buffers.as_ptr());
                anyhow::bail!("upload VitaGL mesh buffers: GL error {error:#x}");
            }
        }

        let bounds = local_bounds(&vertices, &indices);
        Ok(Self {
            owner,
            buffers,
            vertices: RefCell::new(vertices),
            material,
            follow_up,
            indices,
            uv_transform: Cell::new(None),
            local_bounds: Cell::new(bounds),
            light_centroid: Cell::new(centroid(bounds)),
        })
    }

    pub(in crate::rendering) fn resource_owner(&self) -> &Rc<VitaGlResourceOwner> {
        &self.owner
    }

    pub fn material(&self) -> &VitaGLMaterial {
        &self.material
    }

    pub(super) fn draw_params(&self, material: &VitaGLMaterial) -> MaterialParams {
        let mut params = *material.params();
        if let Some(transform) = self.uv_transform.get() {
            params.uv_scale = transform.scale;
            params.uv_offset = transform.offset;
            params.uv_cross = transform.cross;
        }
        params
    }

    pub(super) fn follow_up(&self) -> Option<&VitaGLMaterial> {
        self.follow_up
            .as_ref()
            .filter(|(_, requires_translucency)| {
                !*requires_translucency || self.material.params().tint[3] < 1.0
            })
            .map(|(material, _)| material.as_ref())
    }

    pub fn stride(&self) -> i32 {
        self.vertices.borrow().layout().size() as i32
    }

    pub fn attribute_offset(&self, component: VertexComponents) -> Option<usize> {
        self.vertices.borrow().layout().get_offset(component)
    }

    pub(super) fn missing_attributes(&self, material: &VitaGLMaterial) -> VertexComponents {
        material.shader().components() - self.vertices.borrow().components()
    }

    pub fn vertex_buffer(&self) -> u32 {
        self.buffers[0]
    }

    pub fn index_buffer(&self) -> u32 {
        self.buffers[1]
    }

    pub fn index_count(&self) -> i32 {
        self.indices.len() as i32
    }

    pub(super) fn light_sample_point(&self) -> Vec3 {
        self.light_centroid.get()
    }

    pub fn world_bounds(&self, model: &Mat44) -> Option<BoundingSphere> {
        let (min, max) = self.local_bounds.get()?;
        let center = Vec3::scalar_mul(0.5, &Vec3::add(&min, &max));
        let center = Vec3::crossed_mat(&center, model);
        let half = Vec3::scalar_mul(0.5, &Vec3::sub(&max, &min));
        let extent = |row: usize| {
            model[row][0].abs() * half.x
                + model[row][1].abs() * half.y
                + model[row][2].abs() * half.z
        };
        let radius = Vec3::new(extent(0), extent(1), extent(2)).norm();
        (center.x.is_finite() && center.y.is_finite() && center.z.is_finite() && radius.is_finite())
            .then_some(BoundingSphere {
                center: [center.x, center.y, center.z],
                radius,
            })
    }
}

fn centroid(bounds: Option<(Vec3, Vec3)>) -> Vec3 {
    bounds.map_or(Vec3::new(0., 0., 0.), |(min, max)| {
        Vec3::scalar_mul(0.5, &Vec3::add(&min, &max))
    })
}

fn local_bounds(vertices: &VertexBuffer, indices: &[u32]) -> Option<(Vec3, Vec3)> {
    let position = |index: u32| {
        let index = index as usize;
        if index < vertices.count() {
            vertices.position(index)
        } else {
            None
        }
    };
    let first = *position(*indices.first()?)?;
    let (mut min, mut max) = (first, first);
    for &index in indices {
        let p = position(index)?;
        if !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()) {
            return None;
        }
        min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
        max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
    }
    Some((min, max))
}

impl Drop for VitaGLRenderObject {
    fn drop(&mut self) {
        unsafe {
            vitagl_sys::glDeleteBuffers(
                self.buffers.len() as i32,
                self.buffers.as_ptr() as *const _,
            );
        }
    }
}
