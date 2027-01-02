use std::{path::Path, rc::Rc};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::{IComponent, IEntity, IEntityExt, IFrameAnimationComponent, IStaticMeshComponent},
    components::{
        frame_anim::FrameAnimationComponent,
        mesh::{Geometry, StaticMeshComponent, TexCoord},
    },
    math::Vec3,
    rendering::{BlendMode, ComponentFactory, CullMode, MaterialDef, MaterialParams, TextureStore},
    scene::CoreEntity,
};

use crate::{GameType, openpal3::loaders::pol::try_create_entity_from_pol_model};

const ATLAS_SIDE: u32 = 4;
const FRAME_COUNT: u32 = ATLAS_SIDE * ATLAS_SIDE;

struct EffectSpec {
    holder: Option<&'static str>,
    frames: &'static str,
    digits: usize,
    anchor: Vec3,
    flame: (f32, f32),
    // Width, height, and bottom offset in view space relative to the flame anchor.
    glow: Option<(f32, f32, f32)>,
}

fn effect_spec(game: GameType, id: u32) -> Option<EffectSpec> {
    // PAL3 0x4b7650 / 0x4b7980; PAL3A 0x4a93ff / 0x4a96b8.
    let origin = Vec3::new(0., 0., 0.);
    let (holder, frames, digits, anchor, flame, glow) = match (game, id) {
        (GameType::PAL3, 0) | (GameType::PAL3A, 1) => (
            None,
            "Fire1/torch",
            2,
            origin,
            (40., if game == GameType::PAL3A { 70. } else { 50. }),
            Some((100., 85., -32.)),
        ),
        (GameType::PAL3, 1) => (None, "Fire2/", 2, origin, (12., 14.), None),
        (GameType::PAL3, 2) | (GameType::PAL3A, 3) => (
            Some("Candle/candle.pol"),
            "Candle/",
            3,
            Vec3::new(0., 30., 0.),
            (12., 20.),
            Some((60., 50., -22.)),
        ),
        (GameType::PAL3, 3) | (GameType::PAL3A, 0) => (None, "Fire4/", 2, origin, (70., 80.), None),
        (GameType::PAL3, 4) | (GameType::PAL3A, 2) => (
            Some("Lamp/lamp.pol"),
            if game == GameType::PAL3A {
                "Fire2/"
            } else {
                "Candle/"
            },
            if game == GameType::PAL3A { 2 } else { 3 },
            Vec3::new(-3.4, 10., -3.4),
            (8., 8.),
            Some((30., 25., -10.)),
        ),
        (GameType::PAL3A, 4) => (
            None,
            "Fire2/",
            2,
            Vec3::new(0., 1., 0.),
            (8., 8.),
            Some((30., 25., -10.)),
        ),
        (GameType::PAL3A, 5) => (
            None,
            "Candle/",
            3,
            Vec3::new(0., 1., 0.),
            (12., 20.),
            Some((60., 50., -22.)),
        ),
        _ => return None,
    };
    Some(EffectSpec {
        holder,
        frames,
        digits,
        anchor,
        flame,
        glow,
    })
}

pub fn build_effect(
    factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    effect_root: &Path,
    game: GameType,
    effect_id: u32,
    index: u16,
) -> Option<ComRc<IEntity>> {
    let spec = effect_spec(game, effect_id)?;
    let extension = if game == GameType::PAL3A {
        "tga"
    } else {
        "dds"
    };
    let name = format!("OBJECT_{index}");
    let holder = spec.holder.and_then(|pol| {
        try_create_entity_from_pol_model(factory, vfs, effect_root.join(pol), name.clone(), true)
            .ok()
    });
    let flame = load_flame_atlas(vfs, effect_root, &spec, extension).map(|(atlas, inset)| {
        let entity = build_sprite(
            factory,
            format!("EFFECT_FLAME_{index}"),
            &format!("{extension}:effectscn/{}", spec.frames),
            atlas,
            spec.anchor,
            (spec.flame.0, spec.flame.1, 0.),
            inset,
            true,
        );
        let animation = FrameAnimationComponent::create(
            entity.clone(),
            ATLAS_SIDE,
            ATLAS_SIDE,
            FRAME_COUNT,
            10.,
        );
        entity.add_component(
            IFrameAnimationComponent::uuid(),
            animation.query_interface::<IComponent>().unwrap(),
        );
        entity
    });
    let glow = spec.glow.and_then(|shape| {
        let extension = if game == GameType::PAL3A {
            "bmp"
        } else {
            "dds"
        };
        let path = effect_root
            .parent()?
            .join(format!("effect/flare4.{extension}"));
        let image = load_texture(vfs, &path)?;
        Some(build_sprite(
            factory,
            format!("EFFECT_GLOW_{index}"),
            &format!("{extension}:effect/flare4"),
            image,
            spec.anchor,
            shape,
            [0.; 2],
            false,
        ))
    });
    if holder.is_none() && flame.is_none() && glow.is_none() {
        return None;
    }
    let root = holder.unwrap_or_else(|| CoreEntity::create(name, true));
    for sprite in flame.into_iter().chain(glow) {
        root.attach(sprite);
    }
    Some(root)
}

pub(super) fn load_texture(vfs: &MiniFs, path: &Path) -> Option<image::RgbaImage> {
    let bytes = vfs.read_to_end(path).ok()?;
    let image = if path.extension().is_some_and(|ext| ext == "tga") {
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
    } else {
        image::load_from_memory(&bytes)
    };
    Some(image.ok()?.to_rgba8())
}

fn load_flame_atlas(
    vfs: &MiniFs,
    root: &Path,
    spec: &EffectSpec,
    extension: &str,
) -> Option<(image::RgbaImage, [f32; 2])> {
    let frames: Vec<_> = (1..=FRAME_COUNT)
        .map(|frame| {
            let mut image = load_texture(
                vfs,
                &root.join(format!(
                    "{}{frame:0width$}.{extension}",
                    spec.frames,
                    width = spec.digits,
                )),
            )?;
            // Retail flame quads sample V=0 at the base. DDS retains that row
            // order; the TGA decoder already yields top-down rows for the atlas.
            if extension == "dds" {
                image::imageops::flip_vertical_in_place(&mut image);
            }
            Some(image)
        })
        .collect::<Option<_>>()?;
    let (width, height) = frames[0].dimensions();
    let mut atlas = image::RgbaImage::new(width * ATLAS_SIDE, height * ATLAS_SIDE);
    for (i, frame) in frames.iter().enumerate() {
        if frame.dimensions() != (width, height) {
            return None;
        }
        let i = i as u32;
        image::imageops::replace(
            &mut atlas,
            frame,
            i % ATLAS_SIDE * width,
            i / ATLAS_SIDE * height,
        );
    }
    // Keep bilinear samples within the current frame at the atlas cell edges.
    Some((atlas, [0.5 / width as f32, 0.5 / height as f32]))
}

#[cfg(test)]
#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_candle_atlas_places_the_flame_base_below_the_tip() {
    for (env, game, id, extension) in [
        ("PAL3_ASSET_PATH", GameType::PAL3, 2, "dds"),
        ("PAL3A_ASSET_PATH", GameType::PAL3A, 3, "tga"),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(env).unwrap(), None);
        let spec = effect_spec(game, id).unwrap();
        let root = Path::new("/basedata/basedata/EffectScn");
        let (atlas, _) = load_flame_atlas(&vfs, root, &spec, extension).unwrap();
        let width = atlas.width() / ATLAS_SIDE;
        let height = atlas.height() / ATLAS_SIDE;
        for frame in [0, 5, 15] {
            let x = frame % ATLAS_SIDE * width;
            let y = frame / ATLAS_SIDE * height;
            let band_red = |row| -> u32 {
                (row..row + height / 4)
                    .flat_map(|row| (x..x + width).map(move |col| (col, row)))
                    .map(|(col, row)| u32::from(atlas.get_pixel(col, row)[0]))
                    .sum()
            };
            assert!(
                band_red(y + 3 * height / 4) > band_red(y),
                "{env} candle frame {}: the bright base must be at the bottom of its atlas cell",
                frame + 1
            );
        }
    }
}

fn build_sprite(
    factory: &Rc<dyn ComponentFactory>,
    name: String,
    texture_name: &str,
    image: image::RgbaImage,
    anchor: Vec3,
    (width, height, bottom): (f32, f32, f32),
    [u, v]: [f32; 2],
    animated: bool,
) -> ComRc<IEntity> {
    let half = width / 2.;
    let top = bottom + height;
    let verts = [
        Vec3::new(-half, bottom, 0.),
        Vec3::new(half, bottom, 0.),
        Vec3::new(half, top, 0.),
        Vec3::new(-half, top, 0.),
    ];
    let uv = [
        TexCoord::new(u, 1. - v),
        TexCoord::new(1. - u, 1. - v),
        TexCoord::new(1. - u, v),
        TexCoord::new(u, v),
    ];
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    let (program, texture) = (
        &crate::openpal3::presentation::PAL3_SCENE_SPRITE_PROGRAM,
        TextureStore::get_or_update_straight(texture_name, || Some(image)),
    );
    #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
    let (program, texture) = (
        &radiance::rendering::TEXTURED_NO_LIGHT_PROGRAM,
        TextureStore::get_or_update(texture_name, || Some(image)),
    );
    let mut material = MaterialDef::builder(program)
        .debug_name(name.clone())
        .textures(vec![texture])
        .blend(BlendMode::Additive)
        .cull(CullMode::None)
        .params(MaterialParams {
            alpha_ref: 0.,
            fog_exempt: true,
            uv_scale: [if animated { 1. / ATLAS_SIDE as f32 } else { 1. }; 2],
            // Native flare diffuse RGB ranges from 200 to 254; use its mean.
            tint: if animated {
                [1.; 4]
            } else {
                [227. / 255., 227. / 255., 227. / 255., 1.]
            },
            ..Default::default()
        })
        .build();
    if animated {
        material = material.make_unique();
    }
    #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
    let (verts, uv, indices) = (
        [verts, verts.map(|p| Vec3::new(0., p.y, p.x))].concat(),
        vec![[uv, uv].concat()],
        vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
    );
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    let indices = vec![0, 1, 2, 0, 2, 3];
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    let uv = [uv.to_vec()];
    let geometry = Geometry::new(&verts, None, &uv, indices, material);
    let entity = CoreEntity::create(name, true);
    entity.transform().borrow_mut().set_position(&anchor);
    let mesh = StaticMeshComponent::new(entity.clone(), vec![geometry], factory.clone());
    entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));
    entity
}
