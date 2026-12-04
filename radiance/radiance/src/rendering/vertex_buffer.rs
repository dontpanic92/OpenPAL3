use dashmap::DashMap;
use dashmap::mapref::one::Ref;

use crate::math::*;

bitflags! {
    pub struct VertexComponents: u32 {
        const POSITION = 0x1;
        const NORMAL = 0x2;
        const TEXCOORD = 0x4;
        const TEXCOORD2 = 0x8;
        const DIFFUSE_ARGB = 0x10;
        const TANGENT = 0x20;
    }
}

impl VertexComponents {
    const NUM_OF_SUPPORTED_COMPONENTS: usize = 6;

    fn get_supported_components() -> [VertexComponents; 6] {
        [
            VertexComponents::POSITION,
            VertexComponents::DIFFUSE_ARGB,
            VertexComponents::NORMAL,
            VertexComponents::TANGENT,
            VertexComponents::TEXCOORD,
            VertexComponents::TEXCOORD2,
        ]
    }
}

#[derive(Debug, Clone)]
pub struct VertexComponentsLayout {
    components: VertexComponents,
    size: usize,
    offsets: [usize; VertexComponents::NUM_OF_SUPPORTED_COMPONENTS],
}

impl VertexComponentsLayout {
    pub fn from_components(components: VertexComponents) -> VertexComponentsLayout {
        Self::ref_from_components(components).clone()
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn get_offset(&self, component: VertexComponents) -> Option<usize> {
        self.components
            .contains(component)
            .then_some(self.offsets[Self::component_index(component)])
    }

    fn ref_from_components(components: VertexComponents) -> Ref<'static, VertexComponents, Self> {
        LAYOUT_CACHE
            .entry(components)
            .or_insert_with(|| Self::calc_layout(components))
            .downgrade()
    }

    fn component_index(component: VertexComponents) -> usize {
        match component {
            VertexComponents::POSITION => 0,
            VertexComponents::NORMAL => 1,
            VertexComponents::TANGENT => 2,
            VertexComponents::TEXCOORD => 3,
            VertexComponents::TEXCOORD2 => 4,
            VertexComponents::DIFFUSE_ARGB => 5,
            _ => unreachable!(),
        }
    }

    fn component_size(component: VertexComponents) -> usize {
        match component {
            VertexComponents::POSITION => std::mem::size_of::<Vec3>(),
            VertexComponents::NORMAL => std::mem::size_of::<Vec3>(),
            VertexComponents::TANGENT => std::mem::size_of::<Vec3>(),
            VertexComponents::TEXCOORD => std::mem::size_of::<Vec2>(),
            VertexComponents::TEXCOORD2 => std::mem::size_of::<Vec2>(),
            VertexComponents::DIFFUSE_ARGB => std::mem::size_of::<u32>(),
            _ => unreachable!(),
        }
    }

    fn calc_layout(components: VertexComponents) -> Self {
        let mut layout = Self {
            components,
            size: 0,
            offsets: [0usize; VertexComponents::NUM_OF_SUPPORTED_COMPONENTS],
        };

        let supported_components = VertexComponents::get_supported_components();
        for component in supported_components {
            if components.contains(component) {
                layout.offsets[Self::component_index(component)] = layout.size;
                layout.size += Self::component_size(component);
            }
        }

        layout
    }
}

lazy_static! {
    static ref LAYOUT_CACHE: DashMap<VertexComponents, VertexComponentsLayout> = DashMap::new();
}

#[derive(Debug, Clone)]
pub struct VertexBuffer {
    layout: VertexComponentsLayout,
    data: Vec<u8>,
    count: usize,
}

impl VertexBuffer {
    pub fn new(components: VertexComponents, count: usize) -> Self {
        let layout = VertexComponentsLayout::from_components(components);
        let size = layout.size;
        let data = vec![0u8; size * count];
        Self {
            layout,
            data,
            count,
        }
    }

    pub fn new_with_data_blob(components: VertexComponents, data: Vec<u8>) -> Self {
        let layout = VertexComponentsLayout::from_components(components);
        let size = layout.size;
        let len = data.len();
        if len % size != 0 {
            panic!("Vertex len mismatch when creating vertex with data");
        }

        Self {
            layout,
            data,
            count: len / size,
        }
    }

    pub fn set_data(
        &mut self,
        index: usize,
        position: Option<&Vec3>,
        normal: Option<&Vec3>,
        tangent: Option<&Vec3>,
        tex_coord: Option<&Vec2>,
        tex_coord2: Option<&Vec2>,
    ) {
        let mut components = VertexComponents::empty();
        let mut size = 0;
        if let Some(p) = position {
            // data.extend(p.as_slice());
            // data[i..i + Vec3::u8_slice_len()].copy_from_slice(p.as_slice());
            components |= VertexComponents::POSITION;
            size += Vec3::u8_slice_len();
        }

        if let Some(n) = normal {
            // data.extend(n.as_slice());
            components |= VertexComponents::NORMAL;
            size += Vec3::u8_slice_len();
        }
        if let Some(t) = tangent {
            components |= VertexComponents::TANGENT;
            size += Vec3::u8_slice_len();
        }

        if let Some(t) = tex_coord {
            // data.extend(t.as_slice());
            components |= VertexComponents::TEXCOORD;
            size += Vec2::u8_slice_len();
        }

        if let Some(t) = tex_coord2 {
            // data.extend(t.as_slice());
            components |= VertexComponents::TEXCOORD2;
            size += Vec2::u8_slice_len();
        }

        if components != self.layout.components {
            panic!(
                "Vertex component mismatch when setting vertex data {:?} {:?}",
                components, self.layout.components
            );
        }

        let mut data: Vec<u8> = vec![0; size];
        let mut i = 0;

        if let Some(p) = position {
            data[i..i + Vec3::u8_slice_len()].copy_from_slice(p.as_slice());
            i += Vec3::u8_slice_len();
        }

        if let Some(n) = normal {
            data[i..i + Vec3::u8_slice_len()].copy_from_slice(n.as_slice());
            i += Vec3::u8_slice_len();
        }

        if let Some(t) = tangent {
            data[i..i + Vec3::u8_slice_len()].copy_from_slice(t.as_slice());
            i += Vec3::u8_slice_len();
        }

        if let Some(t) = tex_coord {
            data[i..i + Vec2::u8_slice_len()].copy_from_slice(t.as_slice());
            i += Vec2::u8_slice_len();
        }

        if let Some(t) = tex_coord2 {
            data[i..i + Vec2::u8_slice_len()].copy_from_slice(t.as_slice());
        }

        self.set_vertex_blob(index, |v: &mut [u8]| {
            v.copy_from_slice(&data);
        });
    }

    pub fn position(&self, index: usize) -> Option<&Vec3> {
        self.get_component(index, VertexComponents::POSITION)
    }

    pub fn normal(&self, index: usize) -> Option<&Vec3> {
        self.get_component(index, VertexComponents::NORMAL)
    }

    pub fn tangent(&self, index: usize) -> Option<&Vec3> {
        self.get_component(index, VertexComponents::TANGENT)
    }

    pub fn tex_coord(&self, index: usize) -> Option<&Vec2> {
        self.get_component(index, VertexComponents::TEXCOORD)
    }

    pub fn tex_coord2(&self, index: usize) -> Option<&Vec2> {
        self.get_component(index, VertexComponents::TEXCOORD2)
    }

    fn get_component<TData>(&self, index: usize, component: VertexComponents) -> Option<&TData> {
        let vertex_size = self.layout.size;
        match self.layout.get_offset(component) {
            None => None,
            Some(offset) => Some(unsafe {
                &*(self
                    .data
                    .as_ptr()
                    .offset((index * vertex_size + offset) as isize)
                    as *const TData)
            }),
        }
    }

    pub fn set_component<TData, F: Fn(&mut TData)>(
        &mut self,
        index: usize,
        component: VertexComponents,
        update: F,
    ) {
        #[cfg(debug_assertions)]
        {
            let component_size = VertexComponentsLayout::component_size(component);
            if component_size != std::mem::size_of::<TData>() {
                panic!(
                    "Wrong size when set vertex data: component size {}, TData.size {}",
                    component_size,
                    std::mem::size_of::<TData>()
                );
            }

            if index >= self.count {
                panic!("Index out of range: {}", index);
            }
        }

        let offset = self.layout.get_offset(component).unwrap();
        let vertex_size = self.layout.size;
        let data: &mut TData = unsafe {
            &mut *(self
                .data
                .as_mut_ptr()
                .offset((index * vertex_size + offset) as isize) as *mut TData)
        };
        update(data);
    }

    pub fn set_vertex_blob<F: Fn(&mut [u8])>(&mut self, index: usize, update: F) {
        let vertex_size = self.layout.size;
        let data: &mut [u8] = unsafe {
            std::slice::from_raw_parts_mut(
                self.data
                    .as_mut_ptr()
                    .offset((index * vertex_size) as isize) as *mut u8,
                vertex_size,
            )
        };
        update(data);
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn layout(&self) -> &VertexComponentsLayout {
        &self.layout
    }

    pub fn components(&self) -> VertexComponents {
        self.layout.components
    }

    /// Returns the inclusive axis-aligned bounding box of the vertex
    /// positions in local space as `(min, max)`, or `None` when the
    /// buffer has no positions or is empty. This is the underlying
    /// data behind [`Self::aabb_centroid`]; expose it directly so
    /// callers (e.g. the frustum culler) can recover the full extent
    /// rather than just the midpoint.
    pub fn aabb_min_max(&self) -> Option<([f32; 3], [f32; 3])> {
        if self.count == 0 || !self.layout.components.contains(VertexComponents::POSITION) {
            return None;
        }

        let first = self.position(0).unwrap();
        let mut min = [first.x, first.y, first.z];
        let mut max = min;
        for i in 1..self.count {
            let p = self.position(i).unwrap();
            if p.x < min[0] {
                min[0] = p.x;
            } else if p.x > max[0] {
                max[0] = p.x;
            }
            if p.y < min[1] {
                min[1] = p.y;
            } else if p.y > max[1] {
                max[1] = p.y;
            }
            if p.z < min[2] {
                min[2] = p.z;
            } else if p.z > max[2] {
                max[2] = p.z;
            }
        }

        Some((min, max))
    }

    /// Returns the midpoint of the axis-aligned bounding box of the
    /// vertex positions, or `[0.0; 3]` if the buffer carries no positions
    /// or is empty. Used as a coarse per-render-object sort key for the
    /// transparent bucket; cheap (single linear pass at construction
    /// time) and stable across draws.
    pub fn aabb_centroid(&self) -> [f32; 3] {
        let Some((min, max)) = self.aabb_min_max() else {
            return [0.0, 0.0, 0.0];
        };
        [
            0.5 * (min[0] + max[0]),
            0.5 * (min[1] + max[1]),
            0.5 * (min[2] + max[2]),
        ]
    }

    pub fn to_position_vec(&self) -> Vec<Vec3> {
        let vertex_size = self.layout.size;
        let mut result = Vec::with_capacity(self.count);
        let offset = self.layout.get_offset(VertexComponents::POSITION).unwrap();
        for i in 0..self.count {
            let data: &Vec3 = unsafe {
                &*(self
                    .data
                    .as_ptr()
                    .offset((i * vertex_size + offset) as isize) as *const Vec3)
            };
            result.push(*data);
        }

        result
    }
}
