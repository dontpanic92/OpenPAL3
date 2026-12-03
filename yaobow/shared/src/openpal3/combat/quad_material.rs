use std::io;

use image::{ImageFormat, RgbaImage};

use super::effect_playback::PlaybackError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadDestinationBlend {
    One,
    InverseSourceAlpha,
}

/// Native single-pass texture*diffuse RGBA, with SRCALPHA as the source
/// factor for both RGB and alpha. All four disable lighting, alpha testing,
/// depth writes and culling. Unspecified fog/sampler states remain inherited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuadMaterial {
    pub resource_name: &'static str,
    pub destination_blend: QuadDestinationBlend,
    /// None means inherited, not an unconditional enabled depth test.
    pub depth_test: Option<bool>,
}

impl QuadMaterial {
    pub fn from_slot(slot: usize) -> Result<Self, PlaybackError> {
        let resource_name = match slot {
            0 => "gfxscript\\AdditiveBlendNoZ.gbf",
            1 => "gfxscript\\AlphaBlendNoZ.gbf",
            2 => "gfxscript\\AdditiveBlend.gbf",
            3 => "gfxscript\\AlphaBlend.gbf",
            _ => return Err(PlaybackError::InvalidParameters),
        };
        Ok(Self {
            resource_name,
            destination_blend: if slot % 2 == 0 {
                QuadDestinationBlend::One
            } else {
                QuadDestinationBlend::InverseSourceAlpha
            },
            depth_test: if slot < 2 { Some(false) } else { None },
        })
    }
}

#[cfg(not(vita))]
#[derive(Clone, Copy)]
pub struct QuadRenderContext {
    pub depth_test: bool,
    pub fog_enabled: bool,
    pub sampler: radiance::rendering::SamplerDef,
}

#[cfg(not(vita))]
impl QuadRenderContext {
    /// Ordinary frame state after original BeginScene applies default.gbf.
    /// Mip filtering is NOT reset there; the caller must carry its current mode.
    /// Caller-owned effect contexts must supply their actual state instead.
    pub fn frame_baseline(mipmap_mode: radiance::rendering::MipmapMode) -> Self {
        Self {
            depth_test: true,
            fog_enabled: false,
            sampler: radiance::rendering::SamplerDef {
                mipmap_mode,
                anisotropy: false,
                ..radiance::rendering::SamplerDef::DEFAULT
            },
        }
    }
}

#[cfg(not(vita))]
impl QuadMaterial {
    /// Builds the dedicated GPU material, not a queued draw or a renderer.
    /// The caller must supply a straight-alpha texture and inherited state.
    pub fn bind(
        self,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: QuadRenderContext,
    ) -> Result<radiance::rendering::MaterialDef, PlaybackError> {
        use radiance::rendering::{BlendMode, CullMode, DepthMode, MaterialDef, ShaderProgram};
        if context.fog_enabled {
            return Err(PlaybackError::UnsupportedKind);
        }
        Ok(MaterialDef::builder(ShaderProgram::Pal3Quad)
            .debug_name(self.resource_name)
            .textures_with_samplers(vec![texture], vec![context.sampler])
            .blend(match self.destination_blend {
                QuadDestinationBlend::One => BlendMode::Additive,
                QuadDestinationBlend::InverseSourceAlpha => BlendMode::AlphaBlend,
            })
            .depth(if self.depth_test.unwrap_or(context.depth_test) {
                DepthMode::TestOnly
            } else {
                DepthMode::Disabled
            })
            .cull(CullMode::None)
            .build())
    }
}

/// Selected encoded resource, before GPU upload or texture-store conversion.
/// DDS is preferred over the authored TGA/JPG fallback. Decoding preserves
/// straight alpha; the native effects do not premultiply.
pub struct QuadTexture {
    pub resource_name: String,
    bytes: Vec<u8>,
    format: ImageFormat,
}

impl QuadTexture {
    pub fn load(name: &str, mut load: impl FnMut(&str) -> io::Result<Vec<u8>>) -> io::Result<Self> {
        if name.is_empty() || name.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid quad texture name",
            ));
        }
        let dot = name.rfind('.').ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "quad texture has no extension")
        })?;
        let preferred = format!("{}.dds", &name[..dot]);
        match load(&preferred) {
            Ok(bytes) => Ok(Self {
                resource_name: preferred,
                bytes,
                format: ImageFormat::Dds,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let extension = &name[dot + 1..];
                let format = if extension.eq_ignore_ascii_case("tga") {
                    ImageFormat::Tga
                } else if extension.eq_ignore_ascii_case("jpg") {
                    ImageFormat::Jpeg
                } else {
                    return Err(error);
                };
                let bytes = load(name)?;
                Ok(Self {
                    resource_name: name.to_owned(),
                    bytes,
                    format,
                })
            }
            Err(error) => Err(error),
        }
    }

    pub fn decode(&self) -> io::Result<RgbaImage> {
        if self.format == ImageFormat::Tga {
            // Native TGA upload is bottom-up regardless of the file's Y origin.
            if self.bytes.len() < 18
                || self.bytes[2] != 2
                || !matches!(self.bytes[16], 24 | 32)
                || self.bytes[17] & 0x10 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported quad TGA layout",
                ));
            }
        }
        let mut image = image::load_from_memory_with_format(&self.bytes, self.format)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
            .to_rgba8();
        if self.format == ImageFormat::Tga {
            // gbImage2D removes premultiplication with integer truncation,
            // retaining hidden RGB at alpha zero and saturating each channel.
            for pixel in image.pixels_mut() {
                let alpha = pixel[3];
                if alpha != 0 && alpha != 255 {
                    for channel in &mut pixel.0[..3] {
                        *channel = (u16::from(*channel) * 255 / u16::from(alpha)).min(255) as u8;
                    }
                }
            }
        }
        if self.format != ImageFormat::Dds {
            image::imageops::flip_vertical_in_place(&mut image);
        }
        Ok(image)
    }
}

/// Preloaded native resource. Decode failures never enter the texture store;
/// the private texture can only contain the verified straight-alpha pixels.
#[cfg(not(vita))]
pub struct QuadTextureResource {
    pub(super) authored_name: String,
    pub(super) texture: std::sync::Arc<radiance::rendering::TextureDef>,
}

#[cfg(not(vita))]
impl QuadTextureResource {
    pub fn load(vfs: &mini_fs::MiniFs, authored_name: &str) -> io::Result<Self> {
        use common::store_ext::StoreExt2;

        Self::load_with(authored_name, |path| vfs.read_to_end(path))
    }

    pub(super) fn load_with(
        authored_name: &str,
        mut read: impl FnMut(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<Self> {
        let path = |name: &str| format!("/basedata/basedata/{}", name.replace('\\', "/"));
        let selected = QuadTexture::load(authored_name, |name| read(&path(name)))?;
        let image = selected.decode()?;
        let texture = radiance::rendering::TextureStore::get_or_update_straight(
            &format!("pal3::quad::{}", path(&selected.resource_name)),
            || Some(image),
        );
        Ok(Self {
            authored_name: authored_name.to_owned(),
            texture,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn unhex(value: &Value) -> Vec<u8> {
        value
            .as_str()
            .unwrap()
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[cfg(not(vita))]
    #[test]
    fn preloaded_resources_keep_full_paths_straight_pixels_and_retry_decode_failures() {
        use std::sync::Arc;

        let mut tga = vec![0; 18];
        tga[2] = 2;
        tga[12] = 1;
        tga[14] = 1;
        tga[16] = 32;
        tga.extend([10, 20, 30, 128]);
        let mut loaded = Vec::new();
        for folder in ["a", "b"] {
            let name = format!("test\\preloaded-{folder}\\same.tga");
            let path = format!("/basedata/basedata/test/preloaded-{folder}/same");
            let mut requests = Vec::new();
            let error = QuadTextureResource::load_with(&name, |requested| {
                requests.push(requested.to_owned());
                if requested.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(vec![0; 3])
                }
            })
            .err()
            .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(requests, [format!("{path}.dds"), format!("{path}.tga")]);
            requests.clear();
            let resource = QuadTextureResource::load_with(&name, |requested| {
                requests.push(requested.to_owned());
                if requested.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(tga.clone())
                }
            })
            .unwrap();
            assert_eq!(requests, [format!("{path}.dds"), format!("{path}.tga")]);
            assert_eq!(resource.texture.name(), format!("pal3::quad::{path}.tga"));
            resource.texture.with_image(|image| {
                assert_eq!(image.unwrap().as_raw(), &[59, 39, 19, 128]);
            });
            loaded.push(resource);
        }
        assert!(!Arc::ptr_eq(&loaded[0].texture, &loaded[1].texture));
        let mut requests = Vec::new();
        let error = QuadTextureResource::load_with("test\\preloaded-fail.tga", |path| {
            requests.push(path.to_owned());
            Ok(vec![0; 3])
        })
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(requests, ["/basedata/basedata/test/preloaded-fail.dds"]);
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires PAL3_QUAD_CONTEXT_ORACLE"]
    fn original_compiled_effects_verify_frame_baseline_inheritance_and_quad_state_restoration() {
        use radiance::rendering::{
            AddressMode, BlendMode, CullMode, DepthMode, FilterMode, MipmapMode, SamplerDef,
            TextureStore,
        };
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_CONTEXT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let texture = TextureStore::get_or_update_straight("test::quad-native-context", || {
            Some(RgbaImage::from_pixel(1, 1, image::Rgba([120, 80, 40, 64])))
        });
        let mut passes = 0;
        for case in native["cases"].as_array().unwrap() {
            let before = &case["before"];
            let mipmap_mode = match before["sampler"]["7"].as_u64().unwrap() {
                0 => MipmapMode::Disabled,
                1 => MipmapMode::Nearest,
                2 => MipmapMode::Linear,
                value => panic!("unsupported native mip control {value}"),
            };
            let context = if case["frame"] == true {
                QuadRenderContext::frame_baseline(mipmap_mode)
            } else {
                QuadRenderContext {
                    depth_test: before["render"]["7"] != 0,
                    fog_enabled: before["render"]["28"] != 0,
                    sampler: SamplerDef {
                        min_filter: FilterMode::Nearest,
                        mag_filter: FilterMode::Nearest,
                        address_u: AddressMode::Mirror,
                        address_v: AddressMode::Clamp,
                        mipmap_mode,
                        anisotropy: false,
                        ..SamplerDef::DEFAULT
                    },
                }
            };
            assert_eq!(case["baseline"]["sampler"]["7"], before["sampler"]["7"]);
            assert_eq!(case["water"]["sampler"]["7"], 1);
            for (slot, quad) in case["quads"].as_array().unwrap().iter().enumerate() {
                assert_eq!(quad["after"], case["baseline"]);
                let during = &quad["during"];
                let bound = QuadMaterial::from_slot(slot)
                    .unwrap()
                    .bind(texture.clone(), context);
                if during["render"]["28"] != 0 {
                    assert!(matches!(bound, Err(PlaybackError::UnsupportedKind)));
                } else {
                    let bound = bound.unwrap();
                    assert_eq!(during["render"]["137"], 0);
                    assert_eq!(during["render"]["15"], 0);
                    assert_eq!(during["render"]["27"], 1);
                    assert_eq!(during["render"]["19"], 5);
                    assert_eq!(during["render"]["23"], 2);
                    assert_eq!(during["render"]["14"], 0);
                    assert_eq!(during["render"]["22"], 1);
                    assert_eq!(bound.cull(), CullMode::None);
                    assert_eq!(
                        bound.depth(),
                        if during["render"]["7"] == 0 {
                            DepthMode::Disabled
                        } else {
                            DepthMode::TestOnly
                        }
                    );
                    assert_eq!(
                        bound.blend(),
                        match during["render"]["20"].as_u64().unwrap() {
                            2 => BlendMode::Additive,
                            6 => BlendMode::AlphaBlend,
                            value => panic!("unsupported native destination blend {value}"),
                        }
                    );
                    let sampler = bound.samplers()[0];
                    for (state, filter) in [("5", sampler.mag_filter), ("6", sampler.min_filter)] {
                        assert_eq!(
                            during["sampler"][state],
                            match filter {
                                FilterMode::Nearest => 1,
                                FilterMode::Linear => 2,
                            }
                        );
                    }
                    for (state, address) in [
                        ("1", sampler.address_u),
                        ("2", sampler.address_v),
                        ("3", sampler.address_w),
                    ] {
                        assert_eq!(
                            during["sampler"][state],
                            match address {
                                AddressMode::Repeat => 1,
                                AddressMode::Mirror => 2,
                                AddressMode::Clamp => 3,
                                AddressMode::Border => 4,
                            }
                        );
                    }
                    assert_eq!(
                        during["sampler"]["7"],
                        match sampler.mipmap_mode {
                            MipmapMode::Disabled => 0,
                            MipmapMode::Nearest => 1,
                            MipmapMode::Linear => 2,
                        }
                    );
                    assert!(!sampler.uses_anisotropy());
                }
                passes += 1;
            }
        }
        assert!(passes > 0);
    }

    #[cfg(not(vita))]
    #[test]
    fn gpu_binding_preserves_inherited_depth_and_sampler_and_rejects_fog() {
        use radiance::rendering::{
            BlendMode, CullMode, DepthMode, MipmapMode, SamplerDef, ShaderProgram, TextureStore,
        };
        let texture = TextureStore::get_or_update_straight("test::quad-material-context", || {
            Some(RgbaImage::from_pixel(1, 1, image::Rgba([120, 80, 40, 64])))
        });
        let sampler = SamplerDef {
            mipmap_mode: MipmapMode::Disabled,
            anisotropy: false,
            ..SamplerDef::DEFAULT
        };
        for slot in 0..4 {
            for depth_test in [false, true] {
                let material = QuadMaterial::from_slot(slot).unwrap();
                let bound = material
                    .bind(
                        texture.clone(),
                        QuadRenderContext {
                            depth_test,
                            fog_enabled: false,
                            sampler,
                        },
                    )
                    .unwrap();
                assert_eq!(bound.program(), ShaderProgram::Pal3Quad);
                assert_eq!(bound.cull(), CullMode::None);
                assert_eq!(
                    bound.blend(),
                    if slot % 2 == 0 {
                        BlendMode::Additive
                    } else {
                        BlendMode::AlphaBlend
                    }
                );
                assert_eq!(
                    bound.depth(),
                    if slot >= 2 && depth_test {
                        DepthMode::TestOnly
                    } else {
                        DepthMode::Disabled
                    }
                );
                assert_eq!(bound.samplers(), &[sampler]);
                assert!(std::sync::Arc::ptr_eq(&bound.textures()[0], &texture));
                assert!(matches!(
                    material.bind(
                        texture.clone(),
                        QuadRenderContext {
                            depth_test,
                            fog_enabled: true,
                            sampler,
                        }
                    ),
                    Err(PlaybackError::UnsupportedKind)
                ));
            }
        }
    }

    #[test]
    fn texture_selection_prefers_dds_without_hiding_decode_or_io_failures() {
        let mut requests = Vec::new();
        let texture = QuadTexture::load("effect\\native.TGA", |name| {
            requests.push(name.to_owned());
            Ok(vec![1, 2, 3])
        })
        .unwrap();
        assert_eq!(requests, ["effect\\native.dds"]);
        assert_eq!(
            texture.decode().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(requests.len(), 1);
        let mut calls = 0;
        assert_eq!(
            QuadTexture::load("effect\\native.tga", |_| {
                calls += 1;
                Err(io::ErrorKind::PermissionDenied.into())
            })
            .err()
            .unwrap()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn tga_fallback_unpremultiplies_with_truncation_and_keeps_native_bottom_up_rows() {
        for descriptor in [0, 0x20] {
            let mut bytes = vec![0; 18];
            bytes[2] = 2;
            bytes[12] = 1;
            bytes[14] = 4;
            bytes[16] = 32;
            bytes[17] = descriptor;
            bytes.extend([80, 20, 10, 64, 60, 50, 40, 128, 23, 17, 11, 0, 1, 2, 3, 255]);
            let mut requests = Vec::new();
            let texture = QuadTexture::load("effect\\native.tga", |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(bytes.clone())
                }
            })
            .unwrap();
            assert_eq!(requests, ["effect\\native.dds", "effect\\native.tga"]);
            let mut rows = [
                [39, 79, 255, 64],
                [79, 99, 119, 128],
                [11, 17, 23, 0],
                [3, 2, 1, 255],
            ];
            if descriptor != 0 {
                rows.reverse();
            }
            let expected: Vec<u8> = rows.into_iter().flatten().collect();
            assert_eq!(texture.decode().unwrap().into_raw(), expected);
        }
    }

    #[test]
    fn jpg_fallback_keeps_opaque_bottom_up_rows_and_does_not_hide_decode_failures() {
        use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder};

        let source = RgbImage::from_fn(8, 16, |_, y| {
            if y < 8 {
                Rgb([240, 16, 16])
            } else {
                Rgb([16, 16, 240])
            }
        });
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 100)
            .encode_image(&source)
            .unwrap();
        let mut requests = Vec::new();
        let texture = QuadTexture::load("effect\\native.JPG", |name| {
            requests.push(name.to_owned());
            if name.ends_with(".dds") {
                Err(io::ErrorKind::NotFound.into())
            } else {
                Ok(bytes.clone())
            }
        })
        .unwrap();
        assert_eq!(requests, ["effect\\native.dds", "effect\\native.JPG"]);
        let image = texture.decode().unwrap();
        assert_eq!(image.dimensions(), (8, 16));
        let bottom = image.get_pixel(4, 0).0;
        let top = image.get_pixel(4, 15).0;
        assert!(bottom[2] > 230 && bottom[0] < 25);
        assert!(top[0] > 230 && top[2] < 25);
        assert!(image.pixels().all(|pixel| pixel[3] == 255));

        for preferred_present in [false, true] {
            let mut requests = Vec::new();
            let corrupt = QuadTexture::load("effect\\native.jpg", |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") && !preferred_present {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    Ok(vec![0; 3])
                }
            })
            .unwrap();
            let expected = if preferred_present {
                vec!["effect\\native.dds"]
            } else {
                vec!["effect\\native.dds", "effect\\native.jpg"]
            };
            assert_eq!(requests, expected);
            assert_eq!(
                corrupt.decode().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_TEXTURE_ORACLE"]
    fn original_particle_texture_selection_orientation_and_jpeg_decoder_error_are_bounded() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_TEXTURE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let cases = native["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut requests = Vec::new();
            let texture = QuadTexture::load(name, |requested| {
                requests.push(requested.to_owned());
                case["files"]
                    .get(requested)
                    .map(unhex)
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            })
            .unwrap();
            assert_eq!(serde_json::json!(requests), case["requests"], "{name}");
            let upload = &case["uploads"][0];
            let image = texture.decode().unwrap();
            if upload["kind"] == "dds" {
                assert_eq!(texture.bytes, unhex(&upload["bytes"]), "{name}");
                continue;
            }
            assert_eq!(image.width() as u64, upload["width"], "{name}");
            assert_eq!(image.height() as u64, upload["height"], "{name}");
            assert_eq!(upload["bpp"], 24);
            assert!(image.pixels().all(|pixel| pixel[3] == 255));
            let expected = unhex(&upload["bytes"]);
            let errors: Vec<_> = image
                .pixels()
                .zip(expected.chunks_exact(3))
                .flat_map(|(actual, bgr)| {
                    [0, 1, 2].map(move |channel| actual[channel].abs_diff(bgr[2 - channel]))
                })
                .collect();
            let max = errors.iter().copied().max().unwrap();
            let mean =
                errors.iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / errors.len() as f64;
            // IJL and the portable decoder differ in IDCT/chroma upsampling.
            // This guards orientation and bounds known error, not byte parity.
            assert!(max <= 32 && mean <= 2., "{name}: max={max}, mean={mean}");
            eprintln!("{name}: JPEG max={max}, mean={mean:.6}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_MATERIAL_ORACLE"]
    fn original_material_mapping_texture_selection_and_tga_pixels_match() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_MATERIAL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (slot, material) in native["materials"].as_array().unwrap().iter().enumerate() {
            let policy = QuadMaterial::from_slot(slot).unwrap();
            assert_eq!(policy.resource_name, material["name"]);
            let states = &material["states"];
            assert_eq!(states["srcblend"], "srcalpha");
            assert_eq!(
                states["destblend"],
                match policy.destination_blend {
                    QuadDestinationBlend::One => "one",
                    QuadDestinationBlend::InverseSourceAlpha => "invsrcalpha",
                }
            );
            assert_eq!(
                policy.depth_test,
                states["zenable"].as_str().map(|value| value == "true")
            );
            for key in ["lighting", "alphatestenable", "zwriteenable"] {
                assert_eq!(states[key], "false");
            }
            assert_eq!(states["cullmode"], "none");
            assert_eq!(states["alphablendenable"], "true");
            assert_eq!(states["fvf"], "xyz|diffuse|tex1");
            for key in ["colorop[0]", "alphaop[0]"] {
                assert_eq!(states[key], "modulate");
            }
            for key in ["colorarg1[0]", "alphaarg1[0]"] {
                assert_eq!(states[key], "texture");
            }
            for key in ["colorarg2[0]", "alphaarg2[0]"] {
                assert_eq!(states[key], "diffuse");
            }
        }
        for case in native["textures"].as_array().unwrap() {
            if case["loaded"] == true {
                continue;
            }
            let mut requests = Vec::new();
            let texture = QuadTexture::load(case["name"].as_str().unwrap(), |name| {
                requests.push(name.to_owned());
                case["files"]
                    .get(name)
                    .map(unhex)
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            });
            assert_eq!(serde_json::json!(requests), case["requests"]);
            if let Some(upload) = case["uploads"].as_array().unwrap().first() {
                let texture = texture.unwrap();
                if upload["kind"] == "dds" {
                    assert_eq!(texture.bytes, unhex(&upload["bytes"]));
                } else {
                    let mut expected = Vec::new();
                    let bpp = upload["bpp"].as_u64().unwrap() as usize / 8;
                    for pixel in unhex(&upload["bytes"]).chunks_exact(bpp) {
                        expected.extend([
                            pixel[2],
                            pixel[1],
                            pixel[0],
                            if bpp == 4 { pixel[3] } else { 255 },
                        ]);
                    }
                    let image = texture.decode().unwrap();
                    assert_eq!(image.width() as u64, upload["width"]);
                    assert_eq!(image.height() as u64, upload["height"]);
                    assert_eq!(image.into_raw(), expected);
                }
            } else {
                assert!(texture.is_err());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH, PAL3_QUAD_GEOMETRY_ORACLE and PAL3_QUAD_MATERIAL_ORACLE"]
    fn original_quad_dds_resources_and_tga_decoder_pixels_match() {
        use mini_fs::StoreExt;
        use std::{collections::BTreeSet, io::Read};
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_GEOMETRY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let materials: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_MATERIAL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let read = |name: &str| -> io::Result<Vec<u8>> {
            let path = format!("/basedata/basedata/{}", name.replace('\\', "/"));
            let mut bytes = Vec::new();
            vfs.open(path)?.read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let names: BTreeSet<_> = native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| case["resource_name"].as_str().unwrap())
            .collect();
        assert!(!names.is_empty());
        let resources = materials["shipped_textures"].as_array().unwrap();
        assert_eq!(names.len(), resources.len());
        for name in names {
            let texture =
                QuadTexture::load(name, read).unwrap_or_else(|error| panic!("{name}: {error}"));
            let case = resources.iter().find(|case| case["name"] == name).unwrap();
            assert_eq!(texture.resource_name, case["resource_name"], "{name}");
            assert_eq!(
                format!("{:x}", md5::compute(&texture.bytes)),
                case["encoded_md5"],
                "{name}"
            );
            let image = texture
                .decode()
                .unwrap_or_else(|error| panic!("{}: {error}", texture.resource_name));
            assert!(image.width() > 0 && image.height() > 0);
        }
        let shipped = materials["tga_controls"].as_array().unwrap();
        assert!(!shipped.is_empty());
        for case in shipped {
            let name = case["name"].as_str().unwrap();
            let mut requests = Vec::new();
            let texture = QuadTexture::load(name, |name| {
                requests.push(name.to_owned());
                if name.ends_with(".dds") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    read(name)
                }
            })
            .unwrap();
            assert_eq!(serde_json::json!(requests), case["requests"]);
            assert_eq!(
                format!("{:x}", md5::compute(&texture.bytes)),
                case["encoded_md5"],
                "{name}"
            );
            let image = texture.decode().unwrap();
            assert_eq!(image.width() as u64, case["width"], "{name}");
            assert_eq!(image.height() as u64, case["height"], "{name}");
            assert_eq!(
                format!("{:x}", md5::compute(image.as_raw())),
                case["rgba_md5"],
                "{name}"
            );
        }
    }
}
