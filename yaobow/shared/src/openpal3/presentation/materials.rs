//! PAL3 / PAL3A material constructors backed by game-owned `ProgramDesc`s.

use std::{io::Read, sync::Arc};

use radiance::rendering::{
    AddressMode, BlendMode, MaterialDef, MipmapMode, ProgramSpec, SamplerDef, TextureDef,
    TextureStore,
};

use super::programs::{
    PAL3_ACTOR_PROGRAM, PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM, PAL3_MSH_ACTOR_PROGRAM,
    PAL3_MV3_ACTOR_PROGRAM, PAL3_PROP_PROGRAM,
};

fn decode_texture_reader<R: Read>(reader: Option<R>) -> Option<image::RgbaImage> {
    let mut reader = reader?;
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).ok()?;
    decode_texture_bytes(&buf)
}

fn decode_texture_bytes(bytes: &[u8]) -> Option<image::RgbaImage> {
    image::load_from_memory(bytes)
        .or_else(|_| image::load_from_memory_with_format(bytes, image::ImageFormat::Tga))
        .ok()
        .map(|img| img.to_rgba8())
}

fn single_texture_material(
    program: impl Into<ProgramSpec>,
    debug_name: &str,
    texture: Arc<TextureDef>,
    sampler: SamplerDef,
) -> MaterialDef {
    MaterialDef::builder(program)
        .debug_name(debug_name)
        .textures_with_samplers(vec![texture], vec![sampler])
        .build()
}

pub struct Pal3ActorMaterialDef;

impl Pal3ActorMaterialDef {
    pub(crate) const COVERAGE_ALPHA: u8 = 245;

    // Retail uploads one level and inherits linear min/mag from default.gbf.
    const ACTOR_SAMPLER: SamplerDef = SamplerDef {
        mipmap_mode: MipmapMode::Disabled,
        anisotropy: false,
        ..SamplerDef::DEFAULT
    };

    pub fn create<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
    ) -> MaterialDef {
        Self::create_with_sampler(
            texture_name,
            get_reader,
            SamplerDef {
                address_u: AddressMode::Clamp,
                address_v: AddressMode::Clamp,
                ..Self::ACTOR_SAMPLER
            },
        )
    }

    pub fn create_with_sampler<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
        sampler: SamplerDef,
    ) -> MaterialDef {
        Self::ordinary_material(
            &PAL3_MSH_ACTOR_PROGRAM,
            "pal3_actor_material",
            Self::load_texture(texture_name, get_reader),
            sampler,
        )
    }

    pub fn create_mv3<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
    ) -> MaterialDef {
        Self::ordinary_material(
            &PAL3_MV3_ACTOR_PROGRAM,
            "pal3_mv3_actor_material",
            Self::load_texture(texture_name, get_reader),
            Self::ACTOR_SAMPLER,
        )
    }

    fn ordinary_material(
        program: impl Into<ProgramSpec>,
        debug_name: &str,
        texture: Arc<TextureDef>,
        sampler: SamplerDef,
    ) -> MaterialDef {
        let material = single_texture_material(program, debug_name, texture, sampler);
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        let material = material.with_blend(BlendMode::Opaque);
        material
    }

    fn load_texture<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
    ) -> Arc<TextureDef> {
        let load = || decode_texture_reader(get_reader(texture_name));
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        return TextureStore::get_or_update_straight(texture_name, load);
        #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
        return TextureStore::get_or_update(texture_name, load);
    }

    pub fn from_texture(texture: Arc<TextureDef>) -> MaterialDef {
        single_texture_material(
            &PAL3_ACTOR_PROGRAM,
            "pal3_actor_material",
            texture,
            SamplerDef::default(),
        )
    }
}

pub struct Pal3GeomMaterialDef;

impl Pal3GeomMaterialDef {
    pub fn create<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
    ) -> MaterialDef {
        let load = || decode_texture_reader(get_reader(texture_name));
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        let texture = TextureStore::get_or_update_straight(texture_name, load);
        #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
        let texture = TextureStore::get_or_update(texture_name, load);
        Self::from_texture(texture)
    }

    pub fn from_texture(texture: Arc<TextureDef>) -> MaterialDef {
        single_texture_material(
            &PAL3_GEOM_PROGRAM,
            "pal3_geom_material",
            texture,
            SamplerDef::default(),
        )
    }
}

pub struct Pal3PropMaterialDef;

impl Pal3PropMaterialDef {
    pub fn create<R: Read>(
        texture_name: &str,
        get_reader: impl FnOnce(&str) -> Option<R>,
    ) -> MaterialDef {
        let texture = TextureStore::get_or_update_straight(texture_name, || {
            decode_texture_reader(get_reader(texture_name))
        });
        Self::from_texture(texture)
    }

    pub fn from_texture(texture: Arc<TextureDef>) -> MaterialDef {
        single_texture_material(
            &PAL3_PROP_PROGRAM,
            "pal3_prop_material",
            texture,
            SamplerDef::default(),
        )
    }
}

pub fn create_pal3_lightmap<R: Read>(
    textures: [&str; 2],
    get_reader: impl Fn(&str) -> Option<R>,
) -> MaterialDef {
    let textures = textures.map(|name| {
        TextureStore::get_or_update_straight(name, || {
            if let Some(reader) = get_reader(name) {
                decode_texture_reader(Some(reader))
            } else {
                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
            }
        })
    });
    from_pal3_lightmap_textures(textures)
}

pub fn from_pal3_lightmap_textures(textures: [Arc<TextureDef>; 2]) -> MaterialDef {
    MaterialDef::builder(&PAL3_LIGHTMAP_PROGRAM)
        .debug_name("pal3_lightmap_material")
        .textures_with_samplers(textures.into(), vec![SamplerDef::UI, SamplerDef::DEFAULT])
        .blend(BlendMode::Opaque)
        .build()
}
