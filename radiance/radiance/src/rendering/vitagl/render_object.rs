use std::cell::{Cell, RefCell, RefMut};
use std::rc::Rc;

use crate::{
    math::{BoundingSphere, Mat44, Vec3},
    rendering::{RenderObject, VertexBuffer, VertexComponents},
};

use super::material::VitaGLMaterial;

pub struct VitaGLRenderObject {
    buffers: [u32; 2],
    vertices: RefCell<VertexBuffer>,
    material: Rc<VitaGLMaterial>,
    indices: Vec<u32>,

    local_bounds: Cell<Option<(Vec3, Vec3)>>,
}

impl RenderObject for VitaGLRenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.vertices.borrow_mut());
        let vertices = self.vertices.borrow();
        // The upload invalidates the static bounds; do not walk deformed vertices again.
        self.local_bounds.set(None);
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
    pub fn new(
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material: Rc<VitaGLMaterial>,
        host_dynamic: bool,
    ) -> anyhow::Result<Self> {
        let mut buffers = [0; 2];

        unsafe {
            use vitagl_sys::*;
            glGenBuffers(buffers.len() as i32, buffers.as_mut_ptr());
            glBindBuffer(GL_ARRAY_BUFFER, buffers[0]);
            glBufferData(
                GL_ARRAY_BUFFER,
                vertices.data().len() as i32,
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
                (std::mem::size_of::<u32>() * indices.len()) as i32,
                indices.as_ptr() as *const _,
                GL_STATIC_DRAW,
            );
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
        }

        let local_bounds = Cell::new(local_bounds(&vertices, &indices));
        Ok(Self {
            buffers,
            vertices: RefCell::new(vertices),
            material,
            indices,
            local_bounds,
        })
    }

    pub fn material(&self) -> &VitaGLMaterial {
        &self.material
    }

    pub fn stride(&self) -> i32 {
        self.vertices.borrow().layout().size() as i32
    }

    pub fn attribute_offset(&self, component: VertexComponents) -> Option<usize> {
        self.vertices.borrow().layout().get_offset(component)
    }

    pub fn missing_attributes(&self) -> VertexComponents {
        self.material.shader().components() - self.vertices.borrow().components()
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
