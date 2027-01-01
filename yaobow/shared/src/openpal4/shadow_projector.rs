use std::{
    collections::HashMap,
    io::{Cursor, ErrorKind},
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::Context;
use common::store_ext::StoreExt2;
#[cfg(vulkan)]
use crosscom::ComRc;
use fileformats::rwbs::{
    ChunkHeader, ChunkType, FormatFlag, Vec3f,
    atomic::Atomic,
    clump::Clump,
    extension::Extension,
    geometry::Geometry,
    material::Texture,
    sector::{Sector, SectorCollisionTree},
};
use mini_fs::MiniFs;
use radiance::{
    components::billboard::affine_inverse,
    math::{Mat44, Transform, Vec3},
    rendering::{
        FilterMode, MipmapMode, Pal4ShadowMaskBatch, Pal4ShadowMaskVertex,
        Pal4ShadowReceiverVertex, SamplerDef,
    },
    scene::Camera,
};

pub(super) fn with_native_shadow_shaders(
    source: radiance::rendering::Pal4WorldShadowSource,
) -> radiance::rendering::Pal4WorldShadowSource {
    #[cfg(vitagl)]
    {
        use radiance::rendering::{PAL4_SHADOW_MASK_SIZE, VitaGlProjectedMask};
        use std::ffi::CStr;
        const fn cg(source: &'static str) -> &'static CStr {
            match CStr::from_bytes_with_nul(source.as_bytes()) {
                Ok(source) => source,
                Err(_) => panic!("invalid PAL4 shadow Cg source"),
            }
        }
        source.with_vitagl_mask(VitaGlProjectedMask {
            extent: PAL4_SHADOW_MASK_SIZE,
            mask: [
                cg(concat!(
                    include_str!("../../shaders/openpal4/pal4_shadow_mask.vita.vert"),
                    "\0"
                )),
                cg(concat!(
                    include_str!("../../shaders/openpal4/pal4_shadow_mask.vita.frag"),
                    "\0"
                )),
            ],
            filter_extent: 32,
            filter: cg(concat!(
                include_str!("../../shaders/openpal4/pal4_shadow_filter.vita.frag"),
                "\0"
            )),
            filter_offsets_half_texels: &[[0; 2], [1; 2], [-1; 2], [1; 2], [-1; 2]],
            receiver: [
                cg(concat!(
                    include_str!("../../shaders/openpal4/pal4_shadow_receiver.vita.vert"),
                    "\0"
                )),
                cg(concat!(
                    include_str!("../../shaders/openpal4/pal4_shadow_receiver.vita.frag"),
                    "\0"
                )),
            ],
        })
    }
    #[cfg(not(vitagl))]
    source
}

use crate::loaders::{
    Pal4TextureResolver, TextureResolver,
    dff::{decode_texture_bytes, rw_bin_mesh_strip_triangles, rw_sampler_def},
};

use super::asset_loader::AssetLoader;

#[cfg(vulkan)]
pub(super) struct ProjectedFieldShadows;

#[cfg(vulkan)]
static PROJECTED_VARIANTS: &[(
    radiance::rendering::ProgramKey,
    &radiance::rendering::ProgramDesc,
)] = {
    use crate::programs::{
        PAL4_EFFECT_PROGRAM, PAL4_LIGHTMAP_PROGRAM, PAL4_PROJECTED_DIFFUSE_PROGRAM,
        PAL4_PROJECTED_LIGHTMAP_PROGRAM,
    };
    &[
        (PAL4_EFFECT_PROGRAM.key(), &PAL4_PROJECTED_DIFFUSE_PROGRAM),
        (
            PAL4_LIGHTMAP_PROGRAM.key(),
            &PAL4_PROJECTED_LIGHTMAP_PROGRAM,
        ),
    ]
};

const ATOMIC_RENDER: u32 = 0x04;
const RECEIVER_REACH: f32 = 69.0;
const RECEIVER_Y_BIAS: f32 = 0.4;

#[derive(Default)]
pub(super) struct ShadowHookNames(Vec<String>);

impl ShadowHookNames {
    pub(super) fn load(vfs: &MiniFs) -> anyhow::Result<Self> {
        let path = Path::new("/gamedata/Common/rpHookNameTable.hnt");
        match vfs.read_to_end(path) {
            Ok(bytes) => Self::parse(&bytes).with_context(|| format!("parsing {}", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut rows = std::str::from_utf8(bytes)?.trim();
        let mut names = Vec::new();
        while !rows.is_empty() {
            let (row, rest) = rows
                .strip_prefix('{')
                .and_then(|row| row.split_once('}'))
                .context("invalid hook-name table record")?;
            let (key, name) = row.split_once('$').context("missing hook geometry name")?;
            anyhow::ensure!(
                !key.is_empty() && !name.is_empty() && !name.contains(['$', '{']),
                "invalid hook-name table fields"
            );
            names.push(name.to_owned());
            rows = rest.trim_start();
        }
        Ok(Self(names))
    }

    pub(super) fn mask_geometry_flags(&self, geometry: &Geometry) -> FormatFlag {
        let hook = geometry.extensions.iter().any(|extension| {
            let Extension::UserDataPlugin(data) = extension else {
                return false;
            };
            data.indexed_strings()
                .iter()
                .any(|value| self.0.iter().any(|name| name.eq_ignore_ascii_case(value)))
        });
        if hook {
            geometry.flags
        } else {
            FormatFlag(
                geometry.flags.0 & !(FormatFlag::LIGHT.0 | FormatFlag::MODULATE_MATERIAL_COLOR.0),
            )
        }
    }
}

pub(super) struct ShadowProxy {
    pub path: PathBuf,
    pub clump: Clump,
}

pub(super) struct ShadowProxyDraw<'a> {
    pub model: Mat44,
    atomic: &'a Atomic,
    pub geometry: &'a Geometry,
    pub mask_flags: FormatFlag,
    pub positions: &'a [Vec3f],
}

impl ShadowProxy {
    pub(super) fn load(vfs: &MiniFs, visible_model: &Path) -> anyhow::Result<Option<Self>> {
        let path = Self::sibling_path(visible_model)?;
        let bytes = match vfs.read_to_end(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("reading shadow proxy {}", path.display()));
            }
        };
        let clump = Self::read_clump(&bytes)
            .with_context(|| format!("parsing shadow proxy {}", path.display()))?;
        Ok(Some(Self { path, clump }))
    }

    fn sibling_path(visible_model: &Path) -> anyhow::Result<PathBuf> {
        let mut stem = visible_model
            .file_stem()
            .with_context(|| format!("missing model stem in {}", visible_model.display()))?
            .to_os_string();
        stem.push("_shadow.dff");
        Ok(visible_model.with_file_name(stem))
    }

    fn read_clump(bytes: &[u8]) -> anyhow::Result<Clump> {
        let mut stream = Cursor::new(bytes);
        while stream.position() < bytes.len() as u64 {
            let header = ChunkHeader::read(&mut stream)?;
            if header.ty == ChunkType::CLUMP {
                return Clump::read(&mut stream);
            }
            stream.set_position(stream.position() + u64::from(header.length));
        }
        anyhow::bail!("no RenderWare clump in shadow proxy")
    }

    pub(super) fn draws(
        &self,
        actor_root: &Mat44,
        hooks: &ShadowHookNames,
    ) -> anyhow::Result<Vec<ShadowProxyDraw<'_>>> {
        self.clump
            .atomics
            .iter()
            .rev()
            .filter(|atomic| atomic.unknown & ATOMIC_RENDER != 0)
            .map(|atomic| {
                let frame = atomic.frame as usize;
                anyhow::ensure!(
                    frame < self.clump.frames.len(),
                    "invalid atomic frame {frame} in shadow proxy {}",
                    self.path.display()
                );
                let geometry = self
                    .clump
                    .geometries
                    .get(atomic.geometry as usize)
                    .with_context(|| {
                        format!("invalid atomic geometry in {}", self.path.display())
                    })?;
                // Without an attached hierarchy the native skin node uploads
                // the streamed positions, just like the rigid path.
                let positions = geometry
                    .morph_targets
                    .first()
                    .and_then(|target| target.vertices.as_deref())
                    .with_context(|| {
                        format!("missing proxy positions in {}", self.path.display())
                    })?;
                Ok(ShadowProxyDraw {
                    model: Mat44::multiplied(
                        actor_root,
                        &AssetLoader::atomic_to_clump(&self.clump, frame),
                    ),
                    atomic,
                    geometry,
                    mask_flags: hooks.mask_geometry_flags(geometry),
                    positions,
                })
            })
            .collect()
    }

    pub(super) fn mask_batches(
        &self,
        vfs: &MiniFs,
        hooks: &ShadowHookNames,
    ) -> anyhow::Result<Vec<Pal4ShadowMaskBatch>> {
        self.prepare_mask_batches(vfs, hooks)
            .with_context(|| format!("preparing PAL4 shadow mask {}", self.path.display()))
    }

    fn prepare_mask_batches(
        &self,
        vfs: &MiniFs,
        hooks: &ShadowHookNames,
    ) -> anyhow::Result<Vec<Pal4ShadowMaskBatch>> {
        let draws = self.draws(&Mat44::new_identity(), hooks)?;
        let mut textures = HashMap::new();
        let mut batches = Vec::new();
        for draw in draws {
            let geometry = draw.geometry;
            let flags = draw.mask_flags;
            anyhow::ensure!(
                flags.0 & (FormatFlag::LIGHT.0 | FormatFlag::PRELIT.0 | FormatFlag::NATIVE.0) == 0,
                "unsupported proxy geometry flags {:#x}",
                flags.0
            );
            for ext in &draw.atomic.extensions {
                match ext {
                    Extension::RightToRender(right) => anyhow::ensure!(
                        right.target_plugin_id == ChunkType::PLUGIN_SKIN.0 && right.param == 1,
                        "unsupported proxy atomic pipeline {:#x}:{}",
                        right.target_plugin_id,
                        right.param
                    ),
                    Extension::LightMapPlugin(_) => anyhow::bail!("unsupported proxy MatFX atomic"),
                    _ => {}
                }
            }
            let triangles = rw_bin_mesh_strip_triangles(geometry, draw.positions.len())?
                .context("proxy geometry is missing a BinMesh strip")?;
            let textured =
                flags.contains(FormatFlag::TEXTURED) || flags.contains(FormatFlag::TEXTURED2);
            let uv0 = if textured {
                let uv = geometry
                    .texcoord_sets
                    .first()
                    .context("textured proxy has no UV0")?;
                anyhow::ensure!(uv.len() == draw.positions.len(), "invalid proxy UV0 count");
                Some(uv)
            } else {
                None
            };
            let vertices: Rc<[_]> = draw
                .positions
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let uv = uv0.map_or([0.0, 0.0], |uv| [uv[i].u, uv[i].v]);
                    Pal4ShadowMaskVertex {
                        position: [v.x, v.y, v.z],
                        uv,
                    }
                })
                .collect::<Vec<_>>()
                .into();
            for faces in triangles.chunk_by(|a, b| a.material == b.material) {
                let material = &geometry.materials[faces[0].material as usize];
                anyhow::ensure!(
                    material.matfx_type.unwrap_or(0) == 0,
                    "unsupported proxy MatFX material"
                );
                let (texture, sampler) = match material.texture.as_ref().filter(|_| textured) {
                    Some(binding) => {
                        anyhow::ensure!(
                            binding.mask_name.is_empty(),
                            "unsupported separate proxy mask {}",
                            binding.mask_name
                        );
                        let alpha = match textures.entry(binding.name.as_str()) {
                            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::hash_map::Entry::Vacant(entry) => {
                                entry.insert(resolve_proxy_alpha(vfs, &self.path, &binding.name)?)
                            }
                        };
                        (alpha.clone(), proxy_sampler(binding))
                    }
                    None => (None, SamplerDef::default()),
                };
                batches.push(Pal4ShadowMaskBatch {
                    vertices: vertices.clone(),
                    indices: faces.iter().flat_map(|face| face.index).collect(),
                    texture,
                    sampler,
                    model: draw.model,
                });
            }
        }
        Ok(batches)
    }
}

fn resolve_proxy_alpha(
    vfs: &MiniFs,
    path: &Path,
    name: &str,
) -> anyhow::Result<Option<Rc<image::RgbaImage>>> {
    let Some(bytes) = Pal4TextureResolver.resolve_texture(vfs, path, name) else {
        log::warn!(
            "Missing PAL4 shadow texture {name} for {}; drawing opaque mask",
            path.display()
        );
        return Ok(None);
    };
    let image =
        decode_texture_bytes(&bytes).with_context(|| format!("decoding shadow texture {name}"))?;
    Ok(image
        .pixels()
        .any(|pixel| pixel[3] < 255)
        .then(|| Rc::new(image)))
}

fn proxy_sampler(binding: &Texture) -> SamplerDef {
    let filter = match binding.filter_mode {
        1 | 3 | 5 => FilterMode::Nearest,
        _ => FilterMode::Linear,
    };
    SamplerDef {
        mag_filter: filter,
        min_filter: filter,
        mipmap_mode: match binding.filter_mode {
            3 | 4 => MipmapMode::Nearest,
            5 | 6 => MipmapMode::Linear,
            _ => MipmapMode::Disabled,
        },
        anisotropy: false,
        ..rw_sampler_def(binding)
    }
}

pub(super) struct ShadowProjector {
    world_to_light: Mat44,
    center: Vec3,
    at: Vec3,
    local_radius: f32,
    half_window: f32,
}

pub(super) struct ShadowReceiverVertex {
    pub position: Vec3,
    pub uv: [f32; 2],
    pub intensity: u8,
}

pub(super) enum ShadowReceiverWorld {
    Split {
        axis: usize,
        left_max: f32,
        right_min: f32,
        left: Box<Self>,
        right: Box<Self>,
    },
    Leaf {
        vertices: Vec<Vec3>,
        tree: SectorCollisionTree,
    },
    Empty,
}

impl ShadowReceiverWorld {
    pub(super) fn from_sector(sector: &Sector) -> anyhow::Result<Self> {
        Ok(match sector {
            Sector::PlaneSector(plane) => {
                anyhow::ensure!(
                    matches!(plane.sector_type, 0 | 4 | 8)
                        && plane.left_value.is_finite()
                        && plane.right_value.is_finite(),
                    "invalid PAL4 shadow world sector split"
                );
                Self::Split {
                    axis: plane.sector_type as usize / 4,
                    left_max: plane.left_value,
                    right_min: plane.right_value,
                    left: Box::new(Self::from_sector(&plane.left_child)?),
                    right: Box::new(Self::from_sector(&plane.right_child)?),
                }
            }
            Sector::AtomicSector(atomic) => {
                let Some(tree) = atomic.collision_tree()? else {
                    return Ok(Self::Empty);
                };
                let vertices = atomic
                    .vertices
                    .iter()
                    .map(|v| Vec3::new(v.x, v.y, v.z))
                    .collect();
                Self::Leaf { vertices, tree }
            }
        })
    }

    fn visit_box(&self, min: [f32; 3], max: [f32; 3], visit: &mut impl FnMut([Vec3; 3])) {
        match self {
            Self::Split {
                axis,
                left_max,
                right_min,
                left,
                right,
            } => {
                if min[*axis] <= *left_max {
                    left.visit_box(min, max, visit);
                }
                if max[*axis] >= *right_min {
                    right.visit_box(min, max, visit);
                }
            }
            Self::Leaf { vertices, tree } => tree.visit_box_candidates(min, max, |indices| {
                let triangle = indices.map(|index| vertices[usize::from(index)]);
                if triangle_intersects_box(triangle, min, max) {
                    visit(triangle);
                }
            }),
            Self::Empty => {}
        }
    }
}

fn triangle_intersects_box(triangle: [Vec3; 3], min: [f32; 3], max: [f32; 3]) -> bool {
    let vector = |[x, y, z]: [f32; 3]| Vec3::new(x, y, z);
    let center = Vec3::scalar_mul(0.5, &Vec3::add(&vector(min), &vector(max)));
    let half = Vec3::sub(&vector(max), &center);
    let points = triangle.map(|p| Vec3::sub(&p, &center));
    let edges = [
        Vec3::sub(&points[1], &points[0]),
        Vec3::sub(&points[2], &points[1]),
        Vec3::sub(&points[0], &points[2]),
    ];
    let overlaps = |axis: Vec3| {
        let radius = half.x * axis.x.abs() + half.y * axis.y.abs() + half.z * axis.z.abs();
        let projected = points.map(|p| Vec3::dot(&p, &axis));
        !projected.iter().all(|&p| p > radius) && !projected.iter().all(|&p| p < -radius)
    };
    let axes = [
        vector([1., 0., 0.]),
        vector([0., 1., 0.]),
        vector([0., 0., 1.]),
    ];
    axes.into_iter().all(overlaps)
        && overlaps(Vec3::cross(&edges[0], &edges[1]))
        && edges.into_iter().all(|edge| {
            axes.into_iter()
                .all(|axis| overlaps(Vec3::cross(&edge, &axis)))
        })
}

pub(super) fn shadow_caster_visible(
    frustum: &radiance::scene::Frustum,
    actor_root: &Mat44,
    (local_center, radius): (Vec3, f32),
) -> bool {
    let Vec3 { x, y, z } = Vec3::crossed_mat(&local_center, actor_root);
    !frustum
        .planes
        .iter()
        .any(|&[nx, ny, nz, d]| nx * x + ny * y + nz * z + d < -radius)
}

impl ShadowProjector {
    pub(super) fn from_visible_sphere(
        actor_root: &Mat44,
        (local_center, local_radius): (Vec3, f32),
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            local_radius.is_finite() && local_radius > 0.0,
            "invalid PAL4 shadow sphere radius {local_radius}"
        );
        let half_window = 1.5 * local_radius;
        anyhow::ensure!(
            (1.5 * half_window).is_finite() && 0.001 * half_window > 0.0,
            "invalid PAL4 shadow camera clip planes for radius {local_radius}"
        );
        let center = Vec3::crossed_mat(&local_center, actor_root);
        let mut light = Transform::new();
        light
            .rotate_axis_angle(&Vec3::new(1.0, 0.0, 0.0), 86.9_f32.to_radians())
            .rotate_axis_angle_local(&Vec3::new(0.0, 1.0, 0.0), 10_f32.to_radians());
        let mut frame = Mat44::multiplied(actor_root, light.matrix());
        let at = Vec3::new(frame[0][2], frame[1][2], frame[2][2]);
        let origin = Vec3::sub(&center, &Vec3::scalar_mul(0.75 * half_window, &at));
        for (i, coordinate) in [origin.x, origin.y, origin.z].into_iter().enumerate() {
            frame[i][3] = coordinate;
        }
        let world_to_light = affine_inverse(&frame)
            .ok_or_else(|| anyhow::anyhow!("invalid PAL4 shadow light frame"))?;
        anyhow::ensure!(
            world_to_light
                .floats()
                .iter()
                .flatten()
                .all(|v| v.is_finite()),
            "non-finite PAL4 shadow light frame"
        );
        Ok(Self {
            world_to_light,
            center,
            at,
            local_radius,
            half_window,
        })
    }

    pub(super) fn mask_view_projection(&self) -> (Mat44, Mat44) {
        let mut camera =
            Camera::new_with_params(1.0, 1.0, 0.001 * self.half_window, 1.5 * self.half_window);
        camera.set_orthographic(2.0 * self.half_window);
        let mut view = self.world_to_light;
        // The RenderWare receiver maps -right to +U and -up to +V.
        // Radiance looks down -Z and its Vulkan clip transform handles Y.
        for i in [0, 2] {
            for value in &mut view[i] {
                *value = -*value;
            }
        }
        (view, *camera.projection_matrix())
    }

    pub(super) fn field_mask_actor_to_clip(&self, actor_root: &Mat44) -> Mat44 {
        let (view, mut projection) = self.mask_view_projection();
        // Move the triangles half a source texel down/right so Vulkan's
        // half-integer centers sample where retail D3D9 samples at integers.
        // The mask vertex shader negates Y after this projection.
        let offset = 1.0 / radiance::rendering::PAL4_SHADOW_MASK_SIZE as f32;
        projection[0][3] += offset;
        projection[1][3] -= offset;
        Mat44::multiplied(&Mat44::multiplied(&projection, &view), actor_root)
    }

    pub(super) fn fallback_query_bounds(&self) -> (Vec3, Vec3) {
        let r = Vec3::new(self.local_radius, self.local_radius, self.local_radius);
        let delta = Vec3::scalar_mul(RECEIVER_REACH, &self.at);
        (
            Vec3::add(
                &Vec3::sub(&self.center, &r),
                &Vec3::new(delta.x.min(0.0), delta.y.min(0.0), delta.z.min(0.0)),
            ),
            Vec3::add(
                &Vec3::add(&self.center, &r),
                &Vec3::new(delta.x.max(0.0), delta.y.max(0.0), delta.z.max(0.0)),
            ),
        )
    }

    #[cfg(vulkan)]
    pub(super) fn projected_receivers(
        &self,
        tree: &crate::compat::rw::bsp_visibility::BspVisibility,
        sectors: &[ComRc<radiance::comdef::IEntity>],
    ) -> radiance::rendering::Pal4ProjectedShadow {
        use crate::{
            compat::rw::bsp_visibility::{BspView, BspVisibility},
            loaders::bsp::BspDrawSectorBounds,
        };
        use radiance::{
            rendering::Pal4ProjectedShadow,
            scene::{CoreEntity, Frustum},
        };
        use std::collections::HashMap;

        struct Selection<'a> {
            camera_min: [f32; 3],
            camera_max: [f32; 3],
            frustum: Frustum,
            reach_min: [f32; 3],
            reach_max: [f32; 3],
            owners: HashMap<
                usize,
                (
                    &'a ComRc<radiance::comdef::IEntity>,
                    Rc<BspDrawSectorBounds>,
                ),
            >,
            selected: Vec<ComRc<radiance::comdef::IEntity>>,
        }
        impl Selection<'_> {
            fn visit(&mut self, sector: &BspVisibility, admitted: bool) {
                match sector {
                    BspVisibility::Split {
                        axis,
                        left_max,
                        right_min,
                        left,
                        right,
                        ..
                    } => {
                        let visits_left = self.camera_min[*axis] < *left_max;
                        self.visit(left, admitted && visits_left);
                        self.visit(
                            right,
                            admitted && (!visits_left || self.camera_max[*axis] > *right_min),
                        );
                    }
                    BspVisibility::Leaf { ordinal, min, max } => {
                        if admitted
                            && radiance::math::aabb_visible(*min, *max, &self.frustum)
                            && let Some((owner, bounds)) = self.owners.get(ordinal)
                            && (0..3).all(|i| {
                                bounds.max[i] > self.reach_min[i]
                                    && bounds.min[i] < self.reach_max[i]
                            })
                        {
                            self.selected.push((*owner).clone());
                        }
                    }
                }
            }
        }
        let (view, _) = self.mask_view_projection();
        let mut camera =
            Camera::new_with_params(1., 1., 0.001 * self.half_window, 1.5 * self.half_window);
        camera.set_orthographic(2. * self.half_window);
        camera.transform_mut().set_matrix(Mat44::inversed(&view));
        let (_, camera_min, camera_max) = BspView::compute_bounds(&camera);
        let end = Vec3::add(&self.center, &Vec3::scalar_mul(RECEIVER_REACH, &self.at));
        let mut selection = Selection {
            camera_min,
            camera_max,
            frustum: camera.frustum(),
            reach_min: [
                self.center.x.min(end.x),
                self.center.y.min(end.y),
                self.center.z.min(end.z),
            ],
            reach_max: [
                self.center.x.max(end.x),
                self.center.y.max(end.y),
                self.center.z.max(end.z),
            ],
            owners: sectors
                .iter()
                .filter_map(|owner| {
                    let bounds = owner
                        .inner::<CoreEntity>()
                        .user_data::<BspDrawSectorBounds>()?;
                    Some((bounds.ordinal, (owner, bounds)))
                })
                .collect(),
            selected: Vec::new(),
        };
        selection.visit(tree, true);
        let world_to_uv = [0, 1].map(|axis| {
            let mut row =
                self.world_to_light[axis].map(|component| -component / (2. * self.half_window));
            row[3] += 0.5;
            row
        });
        Pal4ProjectedShadow {
            sectors: selection.selected,
            variants: PROJECTED_VARIANTS,
            world_to_uv,
            strength: 1.,
            depth_fade: None,
        }
    }

    pub(super) fn fallback_receivers(
        &self,
        world: &ShadowReceiverWorld,
        strength: u8,
        depth_fade: bool,
    ) -> Vec<Pal4ShadowReceiverVertex> {
        let (min, max) = self.fallback_query_bounds();
        let mut receivers = Vec::new();
        world.visit_box(
            [min.x, min.y, min.z],
            [max.x, max.y, max.z],
            &mut |[a, b, c]| {
                let normal = Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a));
                if let Some(vertices) =
                    self.fallback_triangle([a, b, c], normal, strength, depth_fade)
                {
                    receivers.extend(vertices.map(|v| Pal4ShadowReceiverVertex {
                        position: [v.position.x, v.position.y, v.position.z],
                        uv: v.uv,
                        intensity: f32::from(v.intensity) / 255.0,
                    }));
                }
            },
        );
        receivers
    }

    /// Projects a triangle already returned by the BSP intersection query.
    /// The caller supplies the collision normal, not the shading normals.
    pub(super) fn fallback_triangle(
        &self,
        triangle: [Vec3; 3],
        normal: Vec3,
        strength: u8,
        depth_fade: bool,
    ) -> Option<[ShadowReceiverVertex; 3]> {
        if Vec3::dot(&normal, &self.at) > 0.0 {
            return None;
        }
        let projected = triangle.map(|world| Vec3::crossed_mat(&world, &self.world_to_light));
        if projected.iter().all(|light| light.z < 0.0) {
            return None;
        }
        let result = std::array::from_fn(|i| {
            let world = triangle[i];
            let light = projected[i];
            let z = light.z / self.half_window;
            let intensity = if depth_fade {
                (f32::from(strength) * (1.0 - z * z).max(0.0)) as u8
            } else {
                strength
            };
            ShadowReceiverVertex {
                position: Vec3::new(world.x, world.y + RECEIVER_Y_BIAS, world.z),
                uv: [
                    0.5 - light.x / (2.0 * self.half_window),
                    0.5 - light.y / (2.0 * self.half_window),
                ],
                intensity,
            }
        });
        if (0..2).any(|axis| {
            result.iter().all(|v| v.uv[axis] < 0.0) || result.iter().all(|v| v.uv[axis] > 1.0)
        }) {
            return None;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(vulkan)]
    #[test]
    fn projected_shadow_requires_camera_membership_and_strict_sector_overlap() {
        use crate::{compat::rw::bsp_visibility::BspVisibility, loaders::bsp::BspDrawSectorBounds};
        use radiance::scene::CoreEntity;

        let projector = ShadowProjector {
            world_to_light: Mat44::new_identity(),
            center: Vec3::new(0., 0., 4.),
            at: Vec3::new(0., 0., 1.),
            local_radius: 5.,
            half_window: 20.,
        };
        let owners: Vec<_> = [
            ([-1., -1., 5.], [1., 1., 8.]),
            ([0., -1., 5.], [1., 1., 8.]), // Touches the zero-width reach box in X.
            ([-1., -1., 60.], [1., 1., 65.]), // Strict reach overlap but beyond light far plane.
        ]
        .into_iter()
        .enumerate()
        .map(|(ordinal, (min, max))| {
            let entity = CoreEntity::create("sector".into(), true);
            entity
                .inner::<CoreEntity>()
                .set_user_data(Some(Rc::new(BspDrawSectorBounds { ordinal, min, max })));
            entity
        })
        .collect();
        let leaf = |ordinal, min, max| Box::new(BspVisibility::Leaf { ordinal, min, max });
        let tree = BspVisibility::Split {
            axis: 2,
            split: 40.,
            left_max: 40.,
            right_min: 40.,
            left: Box::new(BspVisibility::Split {
                axis: 0,
                split: 0.,
                left_max: 1.,
                right_min: 0.,
                left: leaf(0, [-1., -1., 5.], [1., 1., 8.]),
                right: leaf(1, [0., -1., 5.], [1., 1., 8.]),
            }),
            right: leaf(2, [-1., -1., 60.], [1., 1., 65.]),
        };
        let projection = projector.projected_receivers(&tree, &owners);
        assert_eq!(projection.sectors.len(), 1);
        assert_eq!(projection.sectors[0].ptr_value(), owners[0].ptr_value());
        assert_eq!(
            projection.world_to_uv,
            [[-0.025, 0., 0., 0.5], [0., -0.025, 0., 0.5]]
        );
        let reordered = [owners[2].clone(), owners[0].clone()];
        let projection = projector.projected_receivers(&tree, &reordered);
        assert_eq!(projection.sectors.len(), 1);
        assert_eq!(projection.sectors[0].ptr_value(), owners[0].ptr_value());
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires Vulkan"]
    fn projected_shadow_replaces_only_the_selected_sector_draw() {
        use crate::programs::{PAL4_EFFECT_PROGRAM, PAL4_LIGHTMAP_PROGRAM};
        use radiance::{
            comdef::IEntityExt,
            math::Vec2,
            rendering::{
                AddressMode, BlendMode, CullMode, HeadlessSceneRenderer, MaterialDef,
                Pal4ProjectedShadow, Pal4WorldShadow, TextureStore, VertexBuffer, VertexComponents,
            },
            scene::{CoreEntity, CoreScene, ISceneExt},
        };

        let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
        let scene = CoreScene::create();
        scene.camera_mut().set_aspect(1.);
        scene.camera_mut().set_orthographic(2.);
        scene.camera_mut().set_clip_planes(0.1, 10.);
        let texture = TextureStore::get_or_update("pal4 projected receiver fixture", || {
            Some(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([160, 100, 60, 128]),
            ))
        });
        let lightmap =
            TextureStore::get_or_update_opaque("pal4 projected receiver atlas fixture", || {
                Some(image::RgbaImage::from_pixel(
                    1,
                    1,
                    image::Rgba([128, 48, 255, 255]),
                ))
            });
        let materials = [
            MaterialDef::builder(&PAL4_EFFECT_PROGRAM)
                .textures_with_samplers(vec![texture.clone()], vec![SamplerDef::default()])
                .build(),
            MaterialDef::builder(&PAL4_LIGHTMAP_PROGRAM)
                .textures_with_samplers(vec![lightmap, texture], vec![SamplerDef::default(); 2])
                .build(),
        ]
        .map(|m| {
            m.with_cull(CullMode::None)
                .with_blend(BlendMode::AlphaBlend)
        });
        let factory = renderer.factory();
        let sectors: [_; 2] = std::array::from_fn(|i| {
            let (min, max) = [(-0.9, -0.1), (0.1, 0.9)][i];
            let material = &materials[i];
            let entity = CoreEntity::create("receiver".into(), true);
            let components = material.program_desc().vertex_components;
            let mut v = VertexBuffer::new(components, 4);
            for (i, (x, y)) in [(min, -0.8), (max, -0.8), (max, 0.8), (min, 0.8)]
                .into_iter()
                .enumerate()
            {
                v.set_component(i, VertexComponents::POSITION, |p| *p = Vec3::new(x, y, -1.));
                v.set_component(i, VertexComponents::TEXCOORD, |p| *p = Vec2::new(0.5, 0.5));
                if components.contains(VertexComponents::TEXCOORD2) {
                    v.set_component(i, VertexComponents::TEXCOORD2, |p| *p = Vec2::new(0.5, 0.5));
                }
                v.set_component(i, VertexComponents::DIFFUSE_ARGB, |p| *p = u32::MAX);
            }
            let mesh = factory.create_render_object(v, vec![0, 1, 2, 0, 2, 3], material, false);
            entity.set_rendering_component(Some(Rc::new(
                factory.create_rendering_component(vec![mesh]),
            )));
            scene.add_entity(entity.clone());
            entity
        });
        scene.update(0.);
        let batches = Rc::from([Pal4ShadowMaskBatch {
            vertices: Rc::from(
                [
                    [-0.9, -0.9, 0.],
                    [0.9, -0.9, 0.],
                    [0.9, 0.9, 0.],
                    [-0.9, 0.9, 0.],
                ]
                .map(|position| Pal4ShadowMaskVertex {
                    position,
                    uv: [0.5; 2],
                }),
            ),
            indices: vec![0, 1, 2, 0, 2, 3],
            texture: None,
            sampler: SamplerDef::default(),
            model: Mat44::new_identity(),
        }]);
        let core = scene.inner::<CoreScene>();
        let publish = |sector: usize, strength| {
            core.set_user_data(Some(Rc::new(vec![Pal4WorldShadow {
                batches: Rc::clone(&batches),
                actor_to_clip: Mat44::new_identity(),
                receivers: Vec::new(),
                filter_address: AddressMode::Clamp,
                projected: Some(Pal4ProjectedShadow {
                    sectors: vec![sectors[sector].clone()],
                    variants: PROJECTED_VARIANTS,
                    world_to_uv: [[0., 0., 0., 0.5]; 2],
                    strength,
                    depth_fade: None,
                }),
            }])));
        };
        let clear = [0.1, 0.1, 0.1, 0.];
        let sample = |frame: &[u8], x: usize| [0, 1, 2, 3].map(|i| frame[(32 * 64 + x) * 4 + i]);
        let plain = renderer.render_scene_rgba(&scene, clear);
        assert_ne!(sample(&plain, 16), sample(&plain, 48));
        for (selected, other) in [(16, 48), (48, 16)] {
            publish(usize::from(selected == 48), 1.);
            let projected = renderer.render_scene_rgba(&scene, clear);
            let dark = sample(&projected, selected);
            assert_eq!(sample(&projected, other), sample(&plain, other));
            assert_eq!(dark[..3], [13; 3]);
            assert!(dark[0] < sample(&plain, selected)[0]);
            assert_eq!(dark[3], sample(&plain, 16)[3]);
        }
        publish(1, -1.);
        let complemented = renderer.render_scene_rgba(&scene, clear);
        assert_eq!(sample(&complemented, 48), sample(&plain, 16));
        core.set_user_data::<Vec<Pal4WorldShadow>>(None);
        assert_eq!(renderer.render_scene_rgba(&scene, clear), plain);
    }

    #[test]
    fn shadow_caster_keeps_tangent_sphere_and_uses_unscaled_radius() {
        let frustum = radiance::scene::Frustum {
            planes: [[1.0, 0.0, 0.0, 0.0]; 6],
        };
        let mut root = Mat44::new_identity();
        root[0][0] = 2.0;
        let sphere = (Vec3::new(1.0, 0.0, 0.0), 2.0);
        for (root_x, expected) in [(-3.75, true), (-4.0, true), (-4.25, false)] {
            root[0][3] = root_x;
            assert_eq!(shadow_caster_visible(&frustum, &root, sphere), expected);
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original Q01 field assets and Vulkan; set PAL4_ASSET_ROOT"]
    fn q01_field_shadows_follow_visible_actors_with_exact_proxies() {
        use crate::openpal4::{
            object_blend::tests::eft_fixture_loader_with_factory,
            scene::{Pal4Scene, TAG_NPC},
        };
        use radiance::{
            comdef::IEntityExt,
            rendering::{HeadlessSceneRenderer, Pal4WorldShadow},
            scene::{CoreScene, ISceneExt},
        };

        let data = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let vfs = MiniFs::new(false)
            .mount(
                "/gamedata/PALWorld/Q01/Q01",
                mini_fs::LocalFs::new(&data.join("Q01/q01/Q01")),
            )
            .mount(
                "/gamedata/PALActor",
                mini_fs::LocalFs::new(&data.join("PALActor")),
            )
            .mount(
                "/gamedata/Common",
                mini_fs::LocalFs::new(&data.join("Common")),
            );
        let mut renderer =
            HeadlessSceneRenderer::try_new(192, 192).expect("Vulkan device required");
        let loader = eft_fixture_loader_with_factory(vfs, renderer.factory());
        let mut field = Pal4Scene::new_empty();
        field.scene = loader.load_scene("Q01", "Q01", None).unwrap().0;
        field.install_field_shadows();
        let scene = &field.scene;
        let core = scene.inner::<CoreScene>();
        assert!(core.lighting().fog.is_some());
        let world = core.user_data::<ShadowReceiverWorld>().unwrap();
        let floor = flat_receiver_center(&world);
        {
            let mut camera = scene.camera_mut();
            camera.set_aspect(1.);
            camera.set_clip_planes(1., 2000.);
            camera.set_orthographic(380.);
            camera
                .transform_mut()
                .set_position(&Vec3::add(&floor, &Vec3::new(0., 500., 200.)))
                .look_at(&floor);
        }
        let actors = [("\u{4e00}", "101"), ("no proxy", "101J09")].map(|(name, model)| {
            let actor = loader.load_actor(name, model, None).unwrap();
            actor.add_tag(TAG_NPC);
            actor
                .transform()
                .borrow_mut()
                .set_position(&Vec3::add(&floor, &Vec3::new(0., 2., 0.)));
            scene.add_entity(actor.clone());
            actor
        });
        scene.load();
        scene.update(0.);
        let packets = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(packets.len(), 1);
        assert!(Rc::ptr_eq(
            &packets[0].batches,
            &loader.actor_shadow_batches("101").unwrap()
        ));

        scene.camera_mut().set_clip_planes(1., 300.);
        assert!(Pal4WorldShadow::for_scene(core).unwrap().is_empty());
        scene.camera_mut().set_clip_planes(1., 2000.);
        assert_eq!(Pal4WorldShadow::for_scene(core).unwrap().len(), 1);

        let clear = [0.2, 0.2, 0.2, 1.0];
        let shadowed = renderer.render_scene_rgba(scene, clear);
        actors[0].set_visible(false);
        assert!(Pal4WorldShadow::for_scene(core).unwrap().is_empty());
        // Keep the visible model constant while comparing the two frames.
        actors[0].set_visible(true);
        core.set_user_data::<radiance::rendering::Pal4WorldShadowSource>(None);
        let unshadowed = renderer.render_scene_rgba(scene, clear);
        field.install_field_shadows();
        assert!(
            unshadowed
                .chunks_exact(4)
                .zip(shadowed.chunks_exact(4))
                .filter(|(plain, shadow)| plain[0].saturating_sub(shadow[0]) > 8)
                .count()
                > 5
        );
        field.set_projected_field_shadows(true);
        let alternative = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(alternative.len(), 1);
        assert!(alternative[0].receivers.is_empty());
        assert!(
            !alternative[0]
                .projected
                .as_ref()
                .unwrap()
                .sectors
                .is_empty()
        );
        let projected = renderer.render_scene_rgba(scene, clear);
        assert_ne!(projected, unshadowed);
        assert_ne!(projected, shadowed);
        field.set_projected_field_shadows(false);
        assert_eq!(renderer.render_scene_rgba(scene, clear), shadowed);
        actors[0]
            .transform()
            .borrow_mut()
            .set_position(&Vec3::add(&floor, &Vec3::new(24., 2., 0.)));
        assert_eq!(
            Pal4WorldShadow::for_scene(core).unwrap()[0].receivers,
            packets[0].receivers
        );
        scene.update(0.);
        let moved = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(moved.len(), 1);
        assert_ne!(moved[0].receivers, packets[0].receivers);

        // GBK puts this NPC before the first one; UTF-8 and insertion order do not.
        let earlier = loader.load_actor("\u{4e01}", "101J28", None).unwrap();
        earlier.add_tag(TAG_NPC);
        earlier
            .transform()
            .borrow_mut()
            .set_position(&Vec3::add(&floor, &Vec3::new(0., 2., 0.)));
        scene.add_entity(earlier);
        scene.update(0.);
        let ordered = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(ordered.len(), 2);
        assert!(Rc::ptr_eq(
            &ordered[0].batches,
            &loader.actor_shadow_batches("101J28").unwrap()
        ));
        assert!(Rc::ptr_eq(&ordered[1].batches, &packets[0].batches));
    }

    fn flat_receiver_center(world: &ShadowReceiverWorld) -> Vec3 {
        let mut floor = None;
        world.visit_box([-20000.; 3], [20000.; 3], &mut |[a, b, c]| {
            let normal = Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a));
            if normal.y > 0.
                && normal.x.abs() + normal.z.abs() < normal.y * 0.05
                && floor.is_none_or(|(area, _)| normal.y > area)
            {
                let center = Vec3::scalar_mul(1. / 3., &Vec3::add(&Vec3::add(&a, &b), &c));
                floor = Some((normal.y, center));
            }
        });
        floor.expect("Q01 should have floor triangles").1
    }

    #[test]
    fn receiver_box_rejects_corner_misses_but_includes_edge_contact() {
        let min = [0.; 3];
        let max = [1.; 3];
        let triangle = |x| {
            [
                Vec3::new(x, 0.5, 0.),
                Vec3::new(0., 0.5, x),
                Vec3::new(x, 0.5, x),
            ]
        };
        assert!(triangle_intersects_box(triangle(2.), min, max));
        assert!(!triangle_intersects_box(triangle(2.1), min, max));
    }

    #[test]
    #[ignore = "requires original Q01.bsp; set PAL4_ASSET_ROOT"]
    fn receiver_box_query_matches_exhaustive_original_bsp_collision_faces() {
        fn collect_faces(sector: &Sector, faces: &mut Vec<[Vec3; 3]>) {
            match sector {
                Sector::PlaneSector(plane) => {
                    collect_faces(&plane.left_child, faces);
                    collect_faces(&plane.right_child, faces);
                }
                Sector::AtomicSector(atomic) => {
                    for indices in atomic.collision_triangles().unwrap().into_iter().flatten() {
                        faces.push(indices.map(|i| {
                            let v = &atomic.vertices[usize::from(i)];
                            Vec3::new(v.x, v.y, v.z)
                        }));
                    }
                }
            }
        }

        let path = PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/Q01/q01/Q01/Q01.bsp");
        let worlds = fileformats::rwbs::read_bsp(&std::fs::read(path).unwrap()).unwrap();
        let root = &worlds[0].sector;
        let world = ShadowReceiverWorld::from_sector(root).unwrap();
        let mut faces = Vec::new();
        collect_faces(root, &mut faces);
        assert!(faces.len() > 1000);
        let mut projected = 0;
        for [a, b, c] in faces.iter().step_by(371).copied() {
            let center = Vec3::scalar_mul(1. / 3., &Vec3::add(&Vec3::add(&a, &b), &c));
            let projector =
                ShadowProjector::from_visible_sphere(&Mat44::new_identity(), (center, 45.))
                    .unwrap();
            let (min, max) = projector.fallback_query_bounds();
            let min = [min.x, min.y, min.z];
            let max = [max.x, max.y, max.z];
            let expected: Vec<_> = faces
                .iter()
                .copied()
                .filter(|&t| triangle_intersects_box(t, min, max))
                .collect();
            let mut actual = Vec::new();
            world.visit_box(min, max, &mut |triangle| actual.push(triangle));
            assert!(!expected.is_empty());
            let coords = |triangle: [Vec3; 3]| triangle.map(|p| [p.x, p.y, p.z]);
            assert_eq!(
                actual.into_iter().map(coords).collect::<Vec<_>>(),
                expected.into_iter().map(coords).collect::<Vec<_>>(),
                "collision callback order at {center:?}"
            );
            projected += projector.fallback_receivers(&world, 128, false).len();
        }
        assert!(projected > 0);
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.0001, "{a} != {b}");
    }

    #[test]
    fn pal4_proxy_keeps_current_model_directory_and_full_stem() {
        let model = Path::new("/gamedata/PALActor/costume/actor.alt.dff");
        assert_eq!(
            ShadowProxy::sibling_path(model).unwrap(),
            Path::new("/gamedata/PALActor/costume/actor.alt_shadow.dff")
        );
        assert!(ShadowProxy::read_clump(&[]).is_err());
    }

    #[test]
    fn pal4_proxy_preserves_flags_only_for_indexed_hook_geometry_names() {
        use fileformats::rwbs::extension::UserDataPlugin;

        let hooks = ShadowHookNames::parse(b"{Handle$HandMesh}\r\n").unwrap();
        let flags = FormatFlag(
            FormatFlag::LIGHT.0 | FormatFlag::MODULATE_MATERIAL_COLOR.0 | FormatFlag::TEXTURED.0,
        );
        for (strings, retains_lighting) in [
            (["unused", "HANDMESH"], true),
            (["HandMesh", "unused"], false),
            (["unused", "Handle"], false),
        ] {
            let mut bytes = 2_u32.to_le_bytes().to_vec();
            let mut write_entry = |key: &str, values: &[&str]| {
                bytes.extend((key.len() as u32 + 1).to_le_bytes());
                bytes.extend(key.bytes().chain([0]));
                bytes.extend(3_u32.to_le_bytes());
                bytes.extend((values.len() as u32).to_le_bytes());
                for value in values {
                    bytes.extend((value.len() as u32 + 1).to_le_bytes());
                    bytes.extend(value.bytes().chain([0]));
                }
            };
            write_entry("first", &["other"]);
            write_entry("second", &strings);
            let header = ChunkHeader {
                ty: ChunkType::PLUGIN_USERDATA,
                length: bytes.len() as u32,
                build_number: 0,
                version: 0,
            };
            let geometry = Geometry {
                flags,
                vertices_count: 0,
                prelit: None,
                texcoord_sets: vec![],
                triangles: vec![],
                materials: vec![],
                morph_targets: vec![],
                extensions: vec![Extension::UserDataPlugin(
                    UserDataPlugin::read(&mut Cursor::new(bytes), header).unwrap(),
                )],
            };
            let effective = hooks.mask_geometry_flags(&geometry);
            assert_eq!(
                effective.0,
                if retains_lighting {
                    flags.0
                } else {
                    FormatFlag::TEXTURED.0
                }
            );
        }
        assert!(ShadowHookNames::parse(b"{Handle}").is_err());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_proxies_use_the_unlit_non_prelit_mask_path() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let hooks = ShadowHookNames::load(&vfs).unwrap();
        assert!(!hooks.0.is_empty());
        let mut textured = false;
        let mut untextured = false;
        for actor in [
            "101",
            "101J25_J26",
            "101J28",
            "102",
            "103",
            "104",
            "105",
            "106",
            "107",
        ] {
            let model = format!("/gamedata/PALActor/{actor}/{actor}.dff");
            let proxy = ShadowProxy::load(&vfs, Path::new(&model)).unwrap().unwrap();
            for draw in proxy.draws(&Mat44::new_identity(), &hooks).unwrap() {
                assert_eq!(
                    draw.mask_flags.0
                        & (FormatFlag::LIGHT.0
                            | FormatFlag::MODULATE_MATERIAL_COLOR.0
                            | FormatFlag::PRELIT.0),
                    0,
                    "{actor}"
                );
                for material in &draw.geometry.materials {
                    assert_eq!(material.color.to_le_bytes()[3], 255, "{actor}");
                    assert_eq!(material.matfx_type, None, "{actor}");
                    textured |= material.texture.is_some();
                    untextured |= material.texture.is_none();
                }
            }
        }
        assert!(textured && untextured);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_shadow_batches_preserve_retail_strip_order_and_alpha_rasters() {
        use radiance::rendering::AddressMode;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let hooks = ShadowHookNames::load(&vfs).unwrap();
        for (actor, count, triangles, alpha_rasters, first) in [
            ("101", 41, 868, 2, Some([0, 2, 1])),
            ("101J25_J26", 41, 868, 2, None),
            ("101J28", 41, 868, 2, None),
            ("102", 82, 938, 0, None),
            ("103", 27, 772, 1, None),
            ("104", 34, 825, 0, None),
            ("105", 15, 692, 1, None),
            ("106", 26, 612, 1, None),
            ("107", 45, 650, 0, Some([0, 13, 4])),
        ] {
            let path = format!("/gamedata/PALActor/{actor}/{actor}.dff");
            let proxy = ShadowProxy::load(&vfs, Path::new(&path)).unwrap().unwrap();
            let batches = proxy.mask_batches(&vfs, &hooks).unwrap();
            assert_eq!(batches.len(), count, "{actor}");
            assert_eq!(
                batches.iter().map(|b| b.indices.len() / 3).sum::<usize>(),
                triangles,
                "{actor}"
            );
            if let Some(first) = first {
                assert_eq!(batches[0].indices[..3], first, "{actor}");
            }
            let mut unique_rasters = std::collections::HashSet::new();
            for batch in &batches {
                let Some(raster) = &batch.texture else {
                    continue;
                };
                unique_rasters.insert(Rc::as_ptr(raster));
                assert!(raster.pixels().any(|pixel| (1..255).contains(&pixel[3])));
                assert_eq!(batch.sampler.min_filter, FilterMode::Linear);
                assert_eq!(batch.sampler.mipmap_mode, MipmapMode::Linear);
                assert_eq!(batch.sampler.address_u, AddressMode::Repeat);
                assert_eq!(batch.sampler.address_v, AddressMode::Repeat);
                assert!(!batch.sampler.anisotropy);
            }
            assert_eq!(unique_rasters.len(), alpha_rasters, "{actor}");
            assert!(batches.iter().any(|batch| batch.texture.is_none()));
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets and Vulkan; set PAL4_ASSET_ROOT"]
    fn pal4_shadow_mask_renders_original_proxy_batches() {
        use radiance::rendering::{AddressMode, HeadlessSceneRenderer};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let hooks = ShadowHookNames::load(&vfs).unwrap();
        let path = Path::new("/gamedata/PALActor/101/101.dff");
        let proxy = ShadowProxy::load(&vfs, path).unwrap().unwrap();
        let visible = ShadowProxy::read_clump(&vfs.read_to_end(path).unwrap()).unwrap();
        let sphere = AssetLoader::compute_clump_local_sphere(&[visible]).unwrap();
        let projector =
            ShadowProjector::from_visible_sphere(&Mat44::new_identity(), sphere).unwrap();
        let (view, projection) = projector.mask_view_projection();
        let view_projection = Mat44::multiplied(&projection, &view);
        let mut batches = proxy.mask_batches(&vfs, &hooks).unwrap();
        let renderer = HeadlessSceneRenderer::try_new(32, 32).expect("Vulkan device required");
        let render = |batches: &[Pal4ShadowMaskBatch]| {
            renderer
                .render_pal4_world_shadow_mask(batches, &view_projection, AddressMode::Clamp)
                .unwrap()
        };
        let authored = render(&batches);
        for batch in &mut batches {
            batch.texture = None;
        }
        let solid = render(&batches);
        assert_eq!(&authored[..4], &[0, 0, 0, 255]);
        assert!(
            authored.chunks_exact(4).any(|p| p[0] > 128),
            "mask should contain the proxy"
        );
        assert!(
            authored
                .chunks_exact(4)
                .zip(solid.chunks_exact(4))
                .any(|(a, b)| b[0].saturating_sub(a[0]) > 5),
            "authored texture alpha should measurably soften coverage"
        );
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets and Vulkan; set PAL4_ASSET_ROOT"]
    fn pal4_projects_original_proxy_onto_original_bsp_receivers() {
        let rgba = render_stock_tianhe_shadow("gamedata/Q01/q01/Q01/Q01.bsp", 128, 64);
        let darkened = rgba.chunks_exact(4).filter(|pixel| pixel[0] < 235).count();
        assert!(
            (10..1024).contains(&darkened),
            "expected a localized projected shadow, got {darkened} pixels"
        );
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires extracted M01 field BSP and Vulkan; set PAL4_ASSET_ROOT"]
    fn pal4_projects_tianhe_onto_m01_field_receivers() {
        let size = 256;
        let rgba = render_stock_tianhe_shadow("gamedata/m01/m01/1/1.bsp", 255, size);
        let footprint = |threshold| {
            let mut min = [size; 2];
            let mut max = [0; 2];
            let mut count = 0;
            for (i, pixel) in rgba.chunks_exact(4).enumerate() {
                if 255 - pixel[0] < threshold {
                    continue;
                }
                let i = u32::try_from(i).unwrap();
                for (axis, coordinate) in [i % size, i / size].into_iter().enumerate() {
                    min[axis] = min[axis].min(coordinate);
                    max[axis] = max[axis].max(coordinate);
                }
                count += 1;
            }
            (min, max, count)
        };
        for (threshold, expected_min, expected_max, expected_count) in [
            (8, [106, 109], [169, 156], 2492),
            (21, [108, 112], [165, 153], 1930),
            (128, [121, 123], [154, 142], 552),
        ] {
            let (min, max, count) = footprint(threshold);
            assert!(
                min.into_iter()
                    .zip(max)
                    .zip(expected_min.into_iter().zip(expected_max))
                    .all(|((lo, hi), (expected_lo, expected_hi))| {
                        lo.abs_diff(expected_lo) <= 2 && hi.abs_diff(expected_hi) <= 2
                    })
                    && (expected_count * 9 / 10..=expected_count * 11 / 10).contains(&count),
                "M01 attenuation >= {threshold}: {min:?}..{max:?}, {count} pixels"
            );
        }
        let peak = 255 - rgba.chunks_exact(4).map(|p| p[0]).min().unwrap();
        assert!((204..=220).contains(&peak), "M01 peak attenuation: {peak}");
    }

    #[cfg(vulkan)]
    fn render_stock_tianhe_shadow(bsp_path: &str, strength: u8, size: u32) -> Vec<u8> {
        use radiance::{
            rendering::{AddressMode, HeadlessSceneRenderer},
            scene::{CoreScene, ISceneExt},
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let path = PathBuf::from(&root).join(bsp_path);
        let worlds = fileformats::rwbs::read_bsp(&std::fs::read(path).unwrap()).unwrap();
        let world = ShadowReceiverWorld::from_sector(&worlds[0].sector).unwrap();
        let floor = flat_receiver_center(&world);

        let vfs = packfs::init_virtual_fs(&root, None);
        let path = Path::new("/gamedata/PALActor/101/101.dff");
        let proxy = ShadowProxy::load(&vfs, path).unwrap().unwrap();
        let visible = ShadowProxy::read_clump(&vfs.read_to_end(path).unwrap()).unwrap();
        let sphere = AssetLoader::compute_clump_local_sphere(&[visible]).unwrap();
        let mut actor = Transform::new();
        actor.set_position(&Vec3::add(&floor, &Vec3::new(0., 2., 0.)));
        let projector = ShadowProjector::from_visible_sphere(actor.matrix(), sphere).unwrap();
        let receivers = projector.fallback_receivers(&world, strength, false);
        assert!(!receivers.is_empty());
        let actor_to_clip = projector.field_mask_actor_to_clip(actor.matrix());
        let batches = proxy
            .mask_batches(&vfs, &ShadowHookNames::load(&vfs).unwrap())
            .unwrap();

        let scene = CoreScene::create();
        {
            let mut camera = scene.camera_mut();
            camera.set_aspect(1.);
            camera.set_clip_planes(1., sphere.1 * 10.);
            camera.set_orthographic(sphere.1 * 4.);
            camera
                .transform_mut()
                .set_position(&Vec3::add(&floor, &Vec3::new(0., sphere.1 * 5., 0.)))
                .look_at(&floor);
        }
        let mut renderer =
            HeadlessSceneRenderer::try_new(size, size).expect("Vulkan device required");
        renderer
            .render_pal4_world_shadow_rgba(
                &scene,
                [1.; 4],
                &batches,
                &actor_to_clip,
                &receivers,
                AddressMode::Clamp,
            )
            .unwrap()
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_proxy_loads_its_own_costume_clump_or_none() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        for actor in ["101", "101J25_J26", "101J28"] {
            let model = format!("/gamedata/PALActor/{actor}/{actor}.dff");
            let proxy = ShadowProxy::load(&vfs, Path::new(&model)).unwrap().unwrap();
            assert_eq!(proxy.path.parent(), Path::new(&model).parent());
            assert_eq!(
                proxy.path.file_name().unwrap().to_str().unwrap(),
                format!("{actor}_shadow.dff")
            );
            assert!(!proxy.clump.atomics.is_empty());
        }
        let no_sibling = Path::new("/gamedata/PALActor/101J09/101J09.dff");
        assert!(vfs.read_to_end(no_sibling).is_ok());
        assert!(ShadowProxy::load(&vfs, no_sibling).unwrap().is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_proxy_draws_authored_vertices_at_the_atomic_frame() {
        use fileformats::rwbs::{atomic::Atomic, extension::Extension, frame::Frame};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut proxy = ShadowProxy::load(&vfs, Path::new("/gamedata/PALActor/101/101.dff"))
            .unwrap()
            .unwrap();
        let skinned = proxy
            .clump
            .atomics
            .iter()
            .find(|atomic| {
                atomic.unknown & ATOMIC_RENDER != 0
                    && proxy.clump.geometries[atomic.geometry as usize]
                        .extensions
                        .iter()
                        .any(|ext| matches!(ext, Extension::SkinPlugin(_)))
            })
            .unwrap();
        let geometry = skinned.geometry;
        let frame = proxy.clump.frames.len() as u32;
        let vec = |x, y, z| Vec3f { x, y, z };
        proxy.clump.frames[0].pos.x = 100.0;
        proxy.clump.frames.push(Frame {
            right: vec(1.0, 0.0, 0.0),
            up: vec(0.0, 1.0, 0.0),
            at: vec(0.0, 0.0, 1.0),
            pos: vec(7.0, 0.0, 0.0),
            parent: 0,
            matrix_flags: 0,
            extensions: vec![],
        });
        for (frame, unknown) in [(frame, ATOMIC_RENDER), (u32::MAX, 0)] {
            proxy.clump.atomics.push(Atomic {
                frame,
                geometry,
                unknown,
                unknown2: 0,
                extensions: vec![],
            });
        }
        let mut actor_root = Transform::new();
        actor_root.set_position(&Vec3::new(30.0, 0.0, 0.0));
        let draws = proxy
            .draws(actor_root.matrix(), &ShadowHookNames::load(&vfs).unwrap())
            .unwrap();
        let first = &draws[0];
        assert!(std::ptr::eq(
            first.geometry,
            &proxy.clump.geometries[geometry as usize]
        ));
        assert!(std::ptr::eq(
            first.positions,
            first.geometry.morph_targets[0].vertices.as_deref().unwrap()
        ));
        near(first.model[0][3], 37.0);
    }

    #[test]
    fn pal4_projector_uses_local_radius_and_world_center() {
        let mut root = Transform::new();
        root.scale_local(&Vec3::new(2.0, 2.0, 2.0))
            .set_position(&Vec3::new(30.0, 40.0, 50.0));
        let projector =
            ShadowProjector::from_visible_sphere(root.matrix(), (Vec3::new(1.0, 2.0, 3.0), 8.0))
                .unwrap();
        let (view, projection) = projector.mask_view_projection();
        near(projection[0][0], 1.0 / 12.0);
        for (z, clip_z) in [(0.012, -1.0), (18.0, 1.0)] {
            near(
                Vec3::crossed_mat(&Vec3::new(0.0, 0.0, -z), &projection).z,
                clip_z,
            );
        }
        let center = Vec3::new(32.0, 44.0, 56.0);
        let camera_pos = Vec3::crossed_mat(&Vec3::new_zeros(), &affine_inverse(&view).unwrap());
        near(camera_pos.x, center.x - 18.0 * 10_f32.to_radians().sin());
        near(
            camera_pos.y,
            center.y + 18.0 * 86.9_f32.to_radians().sin() * 10_f32.to_radians().cos(),
        );
        let (min, max) = projector.fallback_query_bounds();
        near(min.y, 36.0 + 69.0 * projector.at.y);
        near(max.y, 52.0);
        near(Vec3::crossed_mat(&center, &view).z, -9.0);
    }

    #[test]
    fn pal4_projector_accepts_zero_depth_or_straddling_receivers() {
        let projector = ShadowProjector {
            world_to_light: Mat44::new_identity(),
            center: Vec3::new_zeros(),
            at: Vec3::new(0.0, 0.0, 1.0),
            local_radius: 2.0,
            half_window: 3.0,
        };
        let normal = Vec3::new(0.0, 0.0, -1.0);
        for (depth, accepted) in [(-0.25, false), (0.0, true), (0.25, true), (8.0, true)] {
            let triangle = [
                Vec3::new(-1.0, -1.0, -1.0),
                Vec3::new(0.0, 1.0, -2.0),
                Vec3::new(1.0, -1.0, depth),
            ];
            for fade in [false, true] {
                assert_eq!(
                    projector
                        .fallback_triangle(triangle, normal, 255, fade)
                        .is_some(),
                    accepted
                );
            }
        }
    }

    #[test]
    fn pal4_projector_rejects_backfaces_and_keeps_intersecting_slopes() {
        let projector =
            ShadowProjector::from_visible_sphere(&Mat44::new_identity(), (Vec3::new_zeros(), 8.0))
                .unwrap();
        let frame = affine_inverse(&projector.world_to_light).unwrap();
        let triangle = [
            Vec3::new(16.0, 3.0, 6.0),
            Vec3::new(0.0, 6.0, 12.0),
            Vec3::new(-8.0, 0.0, 0.0),
        ]
        .map(|p| Vec3::crossed_mat(&p, &frame));
        let toward_light = Vec3::scalar_mul(-1.0, &projector.at);
        let verts = projector
            .fallback_triangle(triangle, toward_light, 255, true)
            .unwrap();
        near(verts[0].uv[0], -1.0 / 6.0);
        near(verts[0].uv[1], 0.375);
        let (view, projection) = projector.mask_view_projection();
        let clip = Vec3::crossed_mat(&triangle[0], &Mat44::multiplied(&projection, &view));
        near((1.0 + clip.x) * 0.5, verts[0].uv[0]);
        near((1.0 - clip.y) * 0.5, verts[0].uv[1]);
        near(verts[0].position.y, triangle[0].y + 0.4);
        assert_eq!(verts.map(|v| v.intensity), [191, 0, 255]);
        assert!(
            projector
                .fallback_triangle(triangle, projector.at, 255, false)
                .is_none()
        );
        let outside = triangle.map(|p| {
            let mut local = Vec3::crossed_mat(&p, &projector.world_to_light);
            local.x += 32.0;
            Vec3::crossed_mat(&local, &frame)
        });
        assert!(
            projector
                .fallback_triangle(outside, toward_light, 255, false)
                .is_none()
        );
    }
}
