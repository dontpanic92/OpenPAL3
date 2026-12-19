use std::{cell::Cell, rc::Rc};

use crosscom::ComRc;
use fileformats::pal5::env::EnvLensFlare;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene},
    math::{Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, Pal3QuadDraw, RenderingEngine,
        SamplerDef, ShaderProgram, TextureStore, VertexBuffer, VertexComponents,
    },
    scene::{Camera, CoreEntity, Viewport},
};

use super::asset_loader::AssetLoader;

pub(super) struct LensFlare {
    sprites: Vec<FlareSprite>,
    visibility: FlareVisibility,
}

type ProbeResult = Rc<Cell<Option<bool>>>;

#[derive(Default)]
struct FlareVisibility {
    frames_since_sample: u8,
    pending: Option<ProbeResult>,
    visible: bool,
    fade: f32,
}

impl FlareVisibility {
    fn advance(&mut self, sample: impl FnOnce() -> Option<ProbeResult>) -> f32 {
        self.frames_since_sample += 1;
        // Retail refreshes the visibility flag every tenth draw but fades on every draw.
        if self.frames_since_sample == 10 {
            self.frames_since_sample = 0;
            self.pending = sample();
            if self.pending.is_none() {
                self.visible = false;
            }
        }
        if let Some(visible) = self.pending.as_ref().and_then(|probe| probe.get()) {
            self.pending = None;
            self.visible = visible;
        }
        self.fade = (self.fade + if self.visible { 0.1 } else { -0.1 }).clamp(0.0, 1.0);
        self.fade
    }
}

struct FlareSprite {
    record: EnvLensFlare,
    entity: ComRc<IEntity>,
}

impl LensFlare {
    pub fn spawn(
        loader: &AssetLoader,
        scene: &ComRc<IScene>,
        records: &[EnvLensFlare],
    ) -> Option<Self> {
        let uvlist = loader.sprite_uvlist()?;
        let factory = loader.component_factory();
        let sprites: Vec<_> = records
            .iter()
            .filter_map(|&record| {
                if record.scale <= 0.0
                    || !record.scale.is_finite()
                    || !record.ray_pos.is_finite()
                    || !record.color.into_iter().all(f32::is_finite)
                {
                    return None;
                }
                let uv = uvlist.entries.get(&record.texture_id)?.frames.first()?;
                let path = format!("/Texture/{}.dds", uv.atlas.replace('\\', "/"));
                let image = decode_texture(&loader.read_file(&path).ok()?)?;
                let material = MaterialDef::builder(ShaderProgram::Pal4Effect)
                    .debug_name("PAL5 lens flare")
                    .textures_with_samplers(
                        vec![TextureStore::get_or_update_straight(&path, || Some(image))],
                        vec![SamplerDef::UI],
                    )
                    .params(MaterialParams {
                        fog_exempt: true,
                        render_last: true,
                        ..Default::default()
                    })
                    .blend(BlendMode::Additive)
                    .depth(DepthMode::Disabled)
                    .cull(CullMode::None)
                    .build();
                let mut vertices = VertexBuffer::new(
                    VertexComponents::POSITION
                        | VertexComponents::DIFFUSE_ARGB
                        | VertexComponents::TEXCOORD,
                    4,
                );
                for (i, (u, v)) in [
                    (uv.u0, uv.v0),
                    (uv.u1, uv.v0),
                    (uv.u1, uv.v1),
                    (uv.u0, uv.v1),
                ]
                .into_iter()
                .enumerate()
                {
                    vertices.set_component(i, VertexComponents::TEXCOORD, |out: &mut Vec2| {
                        *out = Vec2::new(u, v)
                    });
                }
                let draw =
                    factory.create_render_object(vertices, vec![0, 1, 2, 0, 2, 3], &material, true);
                let entity = CoreEntity::create("PAL5 lens flare".into(), true);
                entity.set_rendering_component(Some(
                    factory.create_rendering_component(vec![draw]).into(),
                ));
                entity.set_visible(false);
                scene.add_entity(entity.clone());
                Some(FlareSprite { record, entity })
            })
            .collect();
        if sprites.is_empty() {
            return None;
        }
        log::info!("PAL5: loaded {} lens-flare sprites", sprites.len());
        Some(Self {
            sprites,
            visibility: FlareVisibility::default(),
        })
    }

    pub fn update(&mut self, camera: &Camera, sun_offset: Vec3, engine: &mut dyn RenderingEngine) {
        let matrix = camera.transform().matrix();
        let local = |column| {
            Vec3::dot(
                &sun_offset,
                &Vec3::new(matrix[0][column], matrix[1][column], matrix[2][column]),
            )
        };
        let projection = camera.projection_matrix();
        let [px, py] = [projection[0][0], projection[1][1]];
        let offset = Vec3::new(local(0), local(1), local(2));
        let sun = project_sun(offset, [px, py]);
        let on_screen = sun.filter(|p| p.iter().all(|v| v.abs() < 1.0));
        let fade = self.visibility.advance(|| {
            let [x, y] = on_screen?;
            let probe = ProbeResult::default();
            if engine.submit_color_visibility_probe([x, y], probe.clone()) {
                return Some(probe);
            }
            let viewport = match camera.viewport() {
                Viewport::CustomViewport(r) => [r.width, r.height],
                Viewport::FullExtent(_) => {
                    let (w, h) = engine.view_extent();
                    [w as f32, h as f32]
                }
            };
            let z = ((projection[2][2] * offset.z + projection[2][3]) / -offset.z + 1.0) * 0.5;
            let draw = Pal3QuadDraw::visibility_probe(Vec3::new(x, y, z), viewport, probe.clone())?;
            if engine.submit_quads(vec![draw]).is_err() {
                probe.set(Some(true));
            }
            Some(probe)
        });
        let depth = camera.near_clip() * 2.0;
        for sprite in &self.sprites {
            let visible = sun.is_some() && fade > 0.0;
            sprite.entity.set_visible(visible);
            let Some([x, y]) = sun.filter(|_| visible) else {
                continue;
            };
            let record = sprite.record;
            let center = [
                x * record.ray_pos * depth / px,
                y * record.ray_pos * depth / py,
            ];
            // Both axes use viewport width so the ghost remains square.
            let size = record.scale * depth / px;
            let [r, g, b, a] = record.color;
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            let argb = u32::from_be_bytes([byte(a * fade), byte(r), byte(g), byte(b)]);
            if let Some(component) = sprite.entity.get_rendering_component() {
                if let Some(draw) = component.render_objects().first() {
                    draw.as_dyn().update_vertices(&|mut vertices| {
                        for (i, (sx, sy)) in [(-1., 1.), (1., 1.), (1., -1.), (-1., -1.)]
                            .into_iter()
                            .enumerate()
                        {
                            let local =
                                Vec3::new(center[0] + sx * size, center[1] + sy * size, -depth);
                            vertices.set_component(
                                i,
                                VertexComponents::POSITION,
                                |out: &mut Vec3| {
                                    *out = Vec3::crossed_mat(&local, &matrix);
                                },
                            );
                            vertices.set_component(
                                i,
                                VertexComponents::DIFFUSE_ARGB,
                                |out: &mut u32| {
                                    *out = argb;
                                },
                            );
                        }
                    });
                }
            }
        }
    }
}

fn project_sun(direction: Vec3, projection_scale: [f32; 2]) -> Option<[f32; 2]> {
    let depth = -direction.z;
    if depth <= f32::EPSILON {
        return None;
    }
    let ndc = [
        direction.x * projection_scale[0] / depth,
        direction.y * projection_scale[1] / depth,
    ];
    ndc.into_iter().all(f32::is_finite).then_some(ndc)
}

fn decode_texture(bytes: &[u8]) -> Option<image::RgbaImage> {
    if let Ok(image) = image::load_from_memory(bytes) {
        return Some(image.into_rgba8());
    }

    // The image crate handles block-compressed DDS but not this legacy BGRA8 surface.
    let word = |offset: usize| {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    if bytes.get(..4)? != b"DDS "
        || word(4)? != 124
        || [76, 80, 84, 88, 92, 96, 100, 104].map(word)
            != [32, 0x41, 0, 32, 0xff0000, 0xff00, 0xff, 0xff000000].map(Some)
    {
        return None;
    }
    let (width, height) = (word(16)?, word(12)?);
    let row_len = (width as usize).checked_mul(4)?;
    let pitch = if word(8)? & 8 != 0 {
        word(20)? as usize
    } else {
        row_len
    };
    if width == 0 || height == 0 || pitch < row_len {
        return None;
    }
    let data = bytes
        .get(128..)?
        .get(..pitch.checked_mul(height as usize)?)?;
    let mut rgba = Vec::with_capacity(row_len * height as usize);
    for row in data.chunks_exact(pitch) {
        for pixel in row[..row_len].chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    image::RgbaImage::from_raw(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use fileformats::pal5::{env::EnvFile, uvlist::UvListFile};

    #[test]
    fn flare_samples_every_tenth_frame_and_holds_visibility_while_pending() {
        let mut visibility = FlareVisibility::default();
        let no_sample = || panic!("unexpected flare visibility sample");
        for _ in 1..10 {
            assert_eq!(visibility.advance(no_sample), 0.0);
        }

        let clear = ProbeResult::default();
        assert_eq!(visibility.advance(|| Some(clear.clone())), 0.0);
        assert_eq!(visibility.advance(no_sample), 0.0);
        clear.set(Some(true));
        assert_eq!(visibility.advance(no_sample), 0.1);
        for _ in 13..20 {
            visibility.advance(no_sample);
        }

        let blocked = ProbeResult::default();
        let fade_while_pending = visibility.advance(|| Some(blocked.clone()));
        assert!((fade_while_pending - 0.9).abs() < 1e-6);
        blocked.set(Some(false));
        assert!((visibility.advance(no_sample) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn offscreen_sample_discards_unfinished_visibility_result() {
        let mut visibility = FlareVisibility::default();
        let no_sample = || panic!("unexpected flare visibility sample");
        for _ in 1..10 {
            visibility.advance(no_sample);
        }
        let stale = ProbeResult::default();
        visibility.advance(|| Some(stale.clone()));
        for _ in 11..20 {
            visibility.advance(no_sample);
        }

        visibility.advance(|| None);
        stale.set(Some(true));
        for _ in 21..30 {
            assert_eq!(visibility.advance(no_sample), 0.0);
        }
        let reentry = Rc::new(Cell::new(Some(true)));
        assert_eq!(visibility.advance(|| Some(reentry)), 0.1);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_opening_flare_textures_decode() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, crate::GameType::PAL5.pkg_key());
        let env =
            EnvFile::read(&vfs.read_to_end("/Map/kuangfengzhai/envinfo.env").unwrap()).unwrap();
        let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
        assert_eq!(env.lens_flares.len(), 12);
        let mut errors = Vec::new();
        for record in env.lens_flares {
            let Some(frame) = uvlist
                .entries
                .get(&record.texture_id)
                .and_then(|e| e.frames.first())
            else {
                errors.push(format!("missing UV entry {}", record.texture_id));
                continue;
            };
            let path = format!("/Texture/{}.dds", frame.atlas.replace('\\', "/"));
            match vfs.read_to_end(&path) {
                Ok(bytes) => {
                    if decode_texture(&bytes).is_none() {
                        errors.push(format!("failed to decode {path}"));
                    }
                }
                Err(e) => errors.push(format!("{path}: {e}")),
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    #[test]
    fn projects_sun_with_camera_aspect_without_clamping_the_flare_axis() {
        let direction = Vec3::new(0.5, 0.25, -1.0);
        assert_eq!(project_sun(direction, [3., 2.]), Some([1.5, 0.5]));
        assert_eq!(project_sun(direction, [2., 2.]), Some([1., 0.5]));
        assert_eq!(project_sun(Vec3::new(0.5, 0.25, 1.), [2., 2.]), None);
    }
}
