use std::sync::Arc;

use fileformats::rwbs::material::Material;
use radiance::rendering::{MaterialDef, MaterialParams, SamplerDef, TextureDef};

#[cfg(feature = "pal4")]
pub(super) fn texture_stem(name: &str) -> Option<&str> {
    std::path::Path::new(name.rsplit('\\').next()?)
        .file_stem()?
        .to_str()
}

#[cfg(feature = "pal4")]
pub(super) fn clump_base_texture(
    clump: &fileformats::rwbs::clump::Clump,
) -> Option<&fileformats::rwbs::material::Texture> {
    clump
        .atomics
        .last()
        .and_then(|atomic| clump.geometries.get(atomic.geometry as usize))
        .and_then(|geometry| geometry.materials.first())
        .and_then(|material| material.texture.as_ref())
}

#[cfg(feature = "pal4")]
pub(super) fn clump_textures_match(
    clump: &fileformats::rwbs::clump::Clump,
    vfs: &mini_fs::MiniFs,
    model: &std::path::Path,
    resolver: &dyn super::TextureResolver,
    name: &str,
) -> anyhow::Result<bool> {
    use anyhow::Context;

    for atomic in &clump.atomics {
        let geometry = clump
            .geometries
            .get(atomic.geometry as usize)
            .context("invalid reflection clump geometry index")?;
        if geometry
            .materials
            .iter()
            .filter_map(|m| m.texture.as_ref())
            .any(|other| {
                other.name != name
                    && super::decode_texture(vfs, model, &other.name, resolver).is_some()
            })
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) enum Pal4Reflection {
    Bump(Pal4BumpReflection),
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    Environment(Pal4Environment),
}

pub(crate) enum GeometryReflection<'a> {
    Bump(&'a Pal4BumpReflection, &'a [super::Vec3f], bool),
    #[cfg(all(feature = "pal4", any(vulkan, vita)))]
    Environment(&'a Pal4Environment, fileformats::rwbs::FormatFlag),
}

#[cfg(all(feature = "pal4", any(vulkan, vita)))]
pub(crate) struct Pal4Environment {
    name: String,
    textures: [Arc<TextureDef>; 2],
    samplers: [SamplerDef; 2],
    gain: f32,
    base_has_alpha: bool,
}

#[cfg(all(feature = "pal4", any(vulkan, vita)))]
impl Pal4Environment {
    pub(super) fn material(
        &self,
        source: &Material,
        flags: fileformats::rwbs::FormatFlag,
        prelit: bool,
        has_uv: bool,
    ) -> MaterialDef {
        use fileformats::rwbs::FormatFlag;
        use radiance::rendering::TextureStore;

        let bound = has_uv
            && source
                .texture
                .as_ref()
                .is_some_and(|texture| texture.name == self.name);
        let base = if bound {
            self.textures[0].clone()
        } else {
            // Admitted materials with no bound texture take the diffuse-only stage 0.
            TextureStore::get_or_update_raw("pal4-environment:white", || {
                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
            })
        };
        let tint = if flags.contains(FormatFlag::MODULATE_MATERIAL_COLOR) {
            source
                .color
                .to_le_bytes()
                .map(|value| f32::from(value) / 255.0)
        } else {
            [1.0; 4]
        };
        MaterialDef::builder(&crate::programs::PAL4_ENVIRONMENT_PROGRAM)
            .debug_name(format!("PAL4 environment: {}", self.name))
            .textures_with_samplers(vec![base, self.textures[1].clone()], self.samplers.to_vec())
            .params(MaterialParams {
                tint,
                ambient: [
                    if flags.contains(FormatFlag::LIGHT) {
                        source.ambient
                    } else {
                        0.0
                    },
                    f32::from(!(bound && self.base_has_alpha) && source.color >> 24 == 255),
                    self.gain,
                    f32::from(prelit),
                ],
                ..Default::default()
            })
            .build()
    }

    pub(super) fn finish_material(base: MaterialDef) -> MaterialDef {
        use radiance::rendering::{BlendMode, DepthMode};

        let mut params = *base.params();
        params.ambient[1] = 2.0;
        let overlay = base
            .clone()
            .with_blend(BlendMode::Additive)
            .with_depth(DepthMode::TestOnlyLessEqual);
        params.alpha_ref = overlay.params().alpha_ref;
        let overlay = overlay.with_params(params);
        let mut base_params = *base.params();
        base_params.shared_clip_depth_write = true;
        let base = base.with_params(base_params);
        if base.params().ambient[1] == 0.0 {
            base.with_follow_up(overlay)
        } else {
            // A live alpha override moves the reflection out of the combined base shader.
            base.with_depth(DepthMode::TestWriteLessEqual)
                .with_translucent_follow_up(overlay)
        }
    }
}

pub(crate) struct Pal4BumpReflection {
    name: String,
    textures: [Arc<TextureDef>; 3],
    samplers: [SamplerDef; 3],
    gain: f32,
    modulate_reflection: bool,
}

impl Pal4BumpReflection {
    pub(super) fn material(&self, source: &Material, modulate_color: bool) -> Option<MaterialDef> {
        let texture = source.texture.as_ref()?;
        if texture.name != self.name {
            return None;
        }
        let tint = if modulate_color {
            source
                .color
                .to_le_bytes()
                .map(|value| f32::from(value) / 255.0)
        } else {
            [1.0; 4]
        };
        Some(
            MaterialDef::builder(&crate::programs::PAL4_BUMP_REFLECTION_PROGRAM)
                .debug_name(format!("PAL4 bump reflection: {}", self.name))
                .textures_with_samplers(self.textures.to_vec(), self.samplers.to_vec())
                .params(MaterialParams {
                    tint,
                    ambient: [
                        source.ambient,
                        source.diffuse,
                        self.gain,
                        f32::from(self.modulate_reflection),
                    ],
                    shared_clip_depth_write: true,
                    ..Default::default()
                })
                .build(),
        )
    }
}

#[cfg(all(feature = "pal4", any(vulkan, vita)))]
mod companion {
    use std::{io::ErrorKind, path::Path};

    use anyhow::{Context, Result, ensure};
    use common::store_ext::StoreExt2;
    use fileformats::{
        pal4::eff::{MaterialCompanion, diffuse_normal_mip},
        rwbs::clump::Clump,
    };
    use image::{Rgba, RgbaImage};
    use mini_fs::MiniFs;
    use radiance::rendering::{AddressMode, FilterMode, MipmapMode, TextureStore};

    use super::{
        super::{
            TextureResolver, apply_mask_alpha, decode_texture, decode_texture_bytes,
            resolved_dff_sampler,
        },
        *,
    };

    pub(crate) fn load(
        clump: &Clump,
        vfs: &MiniFs,
        model: &Path,
        resolver: &dyn TextureResolver,
    ) -> Result<Option<Pal4Reflection>> {
        let Some(texture) = clump_base_texture(clump) else {
            return Ok(None);
        };
        let texture_stem = texture_stem(resolver.source_texture_name(&texture.name))
            .context("invalid base texture name")?;
        let stem = model
            .file_stem()
            .and_then(|s| s.to_str())
            .context("invalid model name")?;
        let sidecar = model.with_file_name(format!("{stem}_{texture_stem}.eff"));
        let bytes = match vfs.read_to_end(&sidecar) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("reading {sidecar:?}")),
        };
        let effect = MaterialCompanion::from_bytes(&bytes)
            .with_context(|| format!("decoding {sidecar:?}"))?;
        if !effect.bump_reflection_enabled && !effect.environment_enabled {
            return Ok(None);
        }
        let Some(reflection_path) = effect.reflection_texture.as_deref() else {
            return Ok(None);
        };
        let environment_gain = if effect.bump_reflection_enabled {
            if effect.normal_texture.is_none() {
                return Ok(None);
            }
            ensure!(
                effect.bump_reflection_gain.is_finite(),
                "non-finite bump gain in {sidecar:?}"
            );
            0.0
        } else {
            let gain = environment_gain_byte(effect.environment_gain)
                .with_context(|| format!("invalid environment gain in {sidecar:?}"))?;
            if gain == 0 {
                return Ok(None);
            }
            f32::from(gain) / 255.0
        };
        let Some(diffuse_bytes) = resolver.resolve_texture(vfs, model, &texture.name) else {
            return Ok(None);
        };
        let mut diffuse = decode_texture_bytes(&diffuse_bytes).with_context(|| {
            format!(
                "invalid PAL4 reflection base texture {} for {model:?}",
                texture.name
            )
        })?;
        let normal_mips =
            cfg!(not(vita)) && generated_normal_has_mips(&diffuse_bytes, texture.filter_mode);
        if !clump_textures_match(clump, vfs, model, resolver, &texture.name)? {
            return Ok(None);
        }
        if !texture.mask_name.is_empty() {
            if let Some(mask) = decode_texture(vfs, model, &texture.mask_name, resolver) {
                apply_mask_alpha(&mut diffuse, &mask);
            } else {
                log::warn!(
                    "PAL4 reflection base alpha mask {} is missing for {model:?}",
                    texture.mask_name
                );
            }
        }

        let reflection_key = companion_path(reflection_path);
        let reflection = read_texture(vfs, &reflection_key)?
            .with_context(|| format!("missing reflection {reflection_key}"))?;
        let reflection_sampler = SamplerDef {
            mipmap_mode: MipmapMode::Disabled,
            anisotropy: false,
            ..SamplerDef::DEFAULT
        };
        if !effect.bump_reflection_enabled {
            ensure!(
                !reflection.pixels().any(|pixel| pixel[3] != 255),
                "alpha-bearing PAL4 environment map {reflection_key} needs a different combine"
            );
            let base_has_alpha = diffuse.pixels().any(|pixel| pixel[3] != 255);
            let base_key = format!("pal4-env:{model:?}:{}|{}", texture.name, texture.mask_name);
            let base = TextureStore::get_or_update_straight(&base_key, || Some(diffuse));
            let reflected = TextureStore::get_or_update_raw(&reflection_key, || Some(reflection));
            return Ok(Some(Pal4Reflection::Environment(Pal4Environment {
                name: texture.name.clone(),
                textures: [base, reflected],
                samplers: [resolved_dff_sampler(texture, resolver), reflection_sampler],
                gain: environment_gain,
                base_has_alpha,
            })));
        }

        let normal_path = effect
            .normal_texture
            .as_deref()
            .context("missing bump normal path")?;
        let base_key = format!("pal4-bump:{model:?}:{}|{}", texture.name, texture.mask_name);
        let mut sampler = resolved_dff_sampler(texture, resolver);
        sampler.anisotropy = false;
        if texture.filter_mode == 5 {
            sampler.min_filter = FilterMode::Nearest;
            sampler.mag_filter = FilterMode::Nearest;
        }
        sampler.mipmap_mode = match texture.filter_mode {
            3 | 4 => MipmapMode::Nearest,
            5 | 6 => MipmapMode::Linear,
            _ => MipmapMode::Disabled,
        };
        let clamp =
            sampler.address_u == AddressMode::Clamp || sampler.address_v == AddressMode::Clamp;
        let normal_key = companion_path(normal_path);
        let authored_normal = read_texture(vfs, &normal_key)?;
        let normal_sampler = if authored_normal.is_some() {
            SamplerDef {
                mipmap_mode: MipmapMode::Disabled,
                anisotropy: false,
                ..SamplerDef::DEFAULT
            }
        } else {
            sampler
        };
        let normal = match authored_normal {
            Some(pixels) => TextureStore::get_or_update_raw(&normal_key, || Some(pixels)),
            None => TextureStore::get_or_create_raw_mip_chain(
                &format!("{base_key}:derived-normal:{clamp}:{normal_mips}"),
                || generate_normal_mips(&diffuse, clamp, normal_mips),
            )?,
        };
        let base = TextureStore::get_or_update_straight(&base_key, || Some(diffuse));
        let reflected = TextureStore::get_or_update_raw(&reflection_key, || Some(reflection));
        Ok(Some(Pal4Reflection::Bump(Pal4BumpReflection {
            name: texture.name.clone(),
            textures: [base, normal, reflected],
            samplers: [sampler, normal_sampler, reflection_sampler],
            gain: effect.bump_reflection_gain,
            modulate_reflection: effect.modulate_reflection_with_base,
        })))
    }

    fn environment_gain_byte(gain: f32) -> Option<u8> {
        let scaled = gain * 255.0;
        if !scaled.is_finite() {
            return None;
        }
        Some(scaled.round_ties_even().rem_euclid(256.0) as u8)
    }

    #[test]
    fn pal4_environment_gain_rounds_and_wraps_like_retail() {
        assert_eq!(
            [0.001, 0.13, 0.20, 0.50, 1.10].map(environment_gain_byte),
            [Some(0), Some(33), Some(51), Some(128), Some(24)]
        );
    }

    fn companion_path(path: &str) -> String {
        format!("/{}", path.replace('\\', "/").trim_start_matches('/'))
    }

    fn read_texture(vfs: &MiniFs, path: &str) -> Result<Option<RgbaImage>> {
        let candidates = if Path::new(path).extension().is_some() {
            vec![path.to_owned()]
        } else {
            [".dds", ".png", ".tga", ".bmp", ""]
                .map(|ext| format!("{path}{ext}"))
                .to_vec()
        };
        for candidate in candidates {
            match vfs.read_to_end(&candidate) {
                Ok(bytes) => {
                    return decode_texture_bytes(&bytes)
                        .map(Some)
                        .with_context(|| format!("invalid companion texture {candidate}"));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error).with_context(|| format!("reading {candidate}")),
            }
        }
        Ok(None)
    }

    fn generated_normal_has_mips(diffuse: &[u8], filter_mode: u32) -> bool {
        const DDSD_MIPMAPCOUNT: u32 = 0x0002_0000;
        // DDS owns raster allocation; the DFF filter controls it only for image reads.
        if diffuse.starts_with(b"DDS ") {
            diffuse
                .get(8..12)
                .and_then(|flags| flags.try_into().ok())
                .is_some_and(|flags| u32::from_le_bytes(flags) & DDSD_MIPMAPCOUNT != 0)
        } else {
            matches!(filter_mode, 3..=6)
        }
    }

    #[test]
    fn generated_normal_allocation_follows_source_raster_not_dds_sampler() {
        let mut dds = [0; 128];
        dds[..4].copy_from_slice(b"DDS ");
        dds[28..32].copy_from_slice(&3_u32.to_le_bytes());
        let image = RgbaImage::from_pixel(4, 2, Rgba([96, 128, 160, 255]));
        let levels = |bytes: &[u8], mode| {
            generate_normal_mips(&image, false, generated_normal_has_mips(bytes, mode))
                .unwrap()
                .iter()
                .map(RgbaImage::dimensions)
                .collect::<Vec<_>>()
        };
        assert_eq!(levels(&dds, 6), [(4, 2)]);
        dds[8..12].copy_from_slice(&0x0002_0000_u32.to_le_bytes());
        assert_eq!(levels(&dds, 2), [(4, 2), (2, 1), (1, 1)]);
        assert_eq!(levels(b"\x89PNG", 2), [(4, 2)]);
        assert_eq!(levels(b"\x89PNG", 6), [(4, 2), (2, 1), (1, 1)]);
    }

    fn generate_normal_mips(base: &RgbaImage, clamp: bool, mips: bool) -> Result<Vec<RgbaImage>> {
        let mut diffuse = std::borrow::Cow::Borrowed(base);
        let mut strength = 1.0;
        let mut output = Vec::new();
        loop {
            let (width, height) = diffuse.dimensions();
            let (pixels, remainder) = diffuse.as_raw().as_chunks::<4>();
            debug_assert!(remainder.is_empty());
            let normal =
                diffuse_normal_mip(width as usize, height as usize, pixels, strength, clamp)?;
            // Retail packs these RGB channels into X8R8G8B8 (BGRX in
            // memory). Vulkan's RGBA8 exposes the same sampled RGB directly.
            let image = RgbaImage::from_raw(width, height, normal.into_flattened())
                .context("invalid generated normal size")?;
            output.push(image);
            if !mips || (width, height) == (1, 1) {
                break;
            }
            diffuse = std::borrow::Cow::Owned(resample_diffuse(
                base,
                (width / 2).max(1),
                (height / 2).max(1),
            ));
            strength *= 0.5;
        }
        Ok(output)
    }

    fn resample_diffuse(base: &RgbaImage, width: u32, height: u32) -> RgbaImage {
        const UNIT: u64 = 1 << 16;
        const BYTE_SCALE: f64 = (1.0_f32 / 255.0) as f64;

        fn step(source: u32, target: u32) -> u64 {
            ((f64::from(source) * UNIT as f64 / f64::from(target)) as f32) as u64
        }

        fn taps(index: u32, step: u64) -> impl Iterator<Item = (u32, f64)> {
            let start = u64::from(index) * step;
            // Retail truncates the stride to 16.16 and subtracts one unit
            // of least precision from the end of each destination interval.
            let end = start + step - 1;
            (start / UNIT..=end / UNIT).map(move |cell| {
                let overlap = end.min((cell + 1) * UNIT) - start.max(cell * UNIT);
                (cell as u32, overlap as f64 / UNIT as f64)
            })
        }

        let dx = step(base.width(), width);
        let dy = step(base.height(), height);
        let row_coverage = (dx - 1) as f64 / UNIT as f64;
        let inverse_column_coverage = UNIT as f64 / (dy - 1) as f64;
        RgbaImage::from_fn(width, height, |x, y| {
            let mut color = [0.0_f64; 4];
            // The x87 loops spill some channels to f32 before summing and keep
            // the others in registers. Applying the same stores preserves ties.
            let mut rows = taps(y, dy).enumerate().peekable();
            while let Some((j, (sy, wy))) = rows.next() {
                let last_row = rows.peek().is_none();
                let mut row = [0.0_f32; 4];
                let mut columns = taps(x, dx).enumerate().peekable();
                while let Some((i, (sx, wx))) = columns.next() {
                    let last_column = columns.peek().is_none();
                    for (c, (sum, byte)) in row.iter_mut().zip(base.get_pixel(sx, sy).0).enumerate()
                    {
                        let value = f64::from(byte) * BYTE_SCALE;
                        let value = if i == 0 || c >= 2 {
                            f64::from(value as f32)
                        } else {
                            value
                        };
                        let weighted = value * wx;
                        let weighted = if i != 0 && last_column && matches!(c, 0 | 3) {
                            f64::from(weighted as f32)
                        } else {
                            weighted
                        };
                        *sum = (f64::from(*sum) + weighted) as f32;
                    }
                }
                for (c, (sum, row)) in color.iter_mut().zip(row).enumerate() {
                    let resampled = (f64::from(row) / row_coverage) as f32;
                    let weighted = f64::from(resampled) * wy;
                    *sum += if j != 0 && last_row {
                        f64::from(weighted as f32)
                    } else {
                        weighted
                    };
                    if !last_row || c == 2 || (j != 0 && c == 3) {
                        *sum = f64::from(*sum as f32);
                    }
                }
            }
            Rgba(std::array::from_fn(|c| {
                let inverse = if c == 0 {
                    inverse_column_coverage
                } else {
                    f64::from(inverse_column_coverage as f32)
                };
                let normalized = (color[c] * inverse) as f32;
                (f64::from(normalized) * 255.0 + 0.5) as f32 as u8
            }))
        })
    }

    #[cfg(test)]
    #[test]
    fn pal4_diffuse_resampling_preserves_retail_rounding_boundaries() {
        for (pixels, expected) in [
            (
                [
                    160, 90, 209, 185, 68, 129, 235, 113, 169, 207, 242, 234, 196, 96, 251, 220,
                ],
                [148, 130, 234, 188],
            ),
            (
                [
                    28, 157, 147, 123, 17, 88, 60, 184, 156, 251, 194, 205, 57, 145, 9, 130,
                ],
                [64, 160, 103, 161],
            ),
            (
                [
                    206, 66, 144, 211, 14, 122, 92, 103, 122, 243, 238, 66, 212, 159, 104, 251,
                ],
                [138, 147, 145, 158],
            ),
        ] {
            let base = RgbaImage::from_raw(2, 2, pixels.to_vec()).unwrap();
            assert_eq!(resample_diffuse(&base, 1, 1).into_raw(), expected);
        }
    }

    #[cfg(test)]
    #[test]
    fn pal4_diffuse_resampling_matches_retail_fractional_coverage() {
        let base = RgbaImage::from_fn(7, 5, |x, y| {
            let pixel = y * 7 + x;
            Rgba(std::array::from_fn(|c| {
                (17 + (pixel * 4 + c as u32) * 29 + pixel * pixel * 13) as u8
            }))
        });
        assert_eq!(
            resample_diffuse(&base, 3, 2).into_raw(),
            [
                124, 109, 138, 123, 131, 160, 145, 87, 141, 170, 155, 162, 162, 103, 132, 161, 114,
                99, 128, 143, 69, 98, 127, 148,
            ],
        );
        assert_eq!(
            resample_diffuse(&base, 1, 1).into_raw(),
            [123, 123, 138, 137]
        );
    }
}

#[cfg(all(feature = "pal4", any(vulkan, vita)))]
pub(super) use companion::load;

#[cfg(all(test, feature = "pal4", vulkan))]
mod tests {
    use std::path::Path;

    use common::store_ext::StoreExt2;
    use mini_fs::RamFs;
    use radiance::{comdef::ISceneExt, rendering::HeadlessSceneRenderer, scene::CoreScene};

    use super::super::*;
    use crate::loaders::Pal4TextureResolver;

    #[test]
    #[ignore = "requires PAL4_ASSET_ROOT"]
    fn pal4_environment_missing_map_and_zero_gain_leave_ordinary_material() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(root, None);
        let path = Path::new("/gamedata/PALObject/CSD/CSD.dff");
        let chunks = read_dff_model(&vfs, path).unwrap();
        let companion = path.with_file_name("CSD_CSD1.eff");
        let mut bytes = vfs.read_to_end(&companion).unwrap();
        let diffuse = Pal4TextureResolver
            .resolve_texture(&vfs, path, "CSD1")
            .unwrap();
        let fixture = |bytes: &[u8]| {
            let mut files = RamFs::new();
            files.touch(companion.strip_prefix("/").unwrap(), bytes);
            files.touch(
                path.with_file_name("CSD1.png").strip_prefix("/").unwrap(),
                diffuse.as_slice(),
            );
            MiniFs::new(false).mount("/", files)
        };
        let missing = super::load(&chunks[0], &fixture(&bytes), path, &Pal4TextureResolver);
        assert!(
            missing
                .err()
                .unwrap()
                .to_string()
                .contains("missing reflection")
        );
        bytes[24..28].copy_from_slice(&0.001_f32.to_le_bytes());
        assert!(
            super::load(&chunks[0], &fixture(&bytes), path, &Pal4TextureResolver)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    #[ignore = "requires PAL4_ASSET_ROOT and a Vulkan ICD"]
    fn pal4_stock_bump_reflection_changes_field_object_pixels() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(root, None);
        let config = DffLoaderConfig {
            ignore_root_frame_translation: true,
            ..DffLoaderConfig::new(&Pal4TextureResolver)
        };
        let mut renderer =
            HeadlessSceneRenderer::try_new(128, 128).expect("Vulkan device required");
        for model in ["JDumy", "CKB"] {
            let path = format!("/gamedata/PALObject/{model}/{model}.dff");
            let path = Path::new(&path);
            let chunks = read_dff_model(&vfs, path).unwrap();
            assert!(
                super::load(&chunks[0], &vfs, path, &Pal4TextureResolver)
                    .unwrap()
                    .is_some(),
                "{model}: companion not admitted"
            );
            let target = &chunks[0].geometries[0].morph_targets[0];
            let center = Vec3::new(
                target.bounding_sphere_x,
                target.bounding_sphere_y,
                target.bounding_sphere_z,
            );
            let radius = target.radius;
            let mut draw = |hooks| {
                let entity = create_dff_entity(
                    &renderer.factory(),
                    &vfs,
                    path,
                    model.into(),
                    true,
                    &config,
                    &chunks,
                    hooks,
                    &[],
                );
                let scene = CoreScene::create();
                {
                    let mut camera = scene.camera_mut();
                    camera.set_aspect(1.0);
                    camera.set_clip_planes(radius * 0.01, radius * 10.0);
                    camera
                        .transform_mut()
                        .set_position(&Vec3::new(
                            center.x + radius * 0.4,
                            center.y + radius * 2.0,
                            center.z + radius * 2.0,
                        ))
                        .look_at(&center);
                }
                scene.add_entity(entity);
                scene.load();
                scene.update(0.0);
                renderer.render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0])
            };
            let ordinary = draw(DffHooks::Pal4);
            let reflected = draw(DffHooks::Pal4Object);
            let changed = reflected
                .chunks_exact(4)
                .zip(ordinary.chunks_exact(4))
                .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(x, y)| x.abs_diff(*y) >= 5))
                .count();
            eprintln!("{model}: {changed} pixels changed");
            let visible = |pixels: &[u8]| {
                pixels
                    .chunks_exact(4)
                    .filter(|pixel| pixel[..3] != [0; 3])
                    .count()
            };
            assert!(
                changed > 30,
                "{model}: only {changed} pixels changed ({} ordinary, {} reflected visible)",
                visible(&ordinary),
                visible(&reflected),
            );
        }
    }
}
