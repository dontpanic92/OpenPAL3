//! PAL3 / PAL3A presentation layer: game-owned shader programs, fog encoding,
//! per-draw light selection (`Pal3ScenePreparer`), material constructors,
//! reversible POL node blend overrides, and fullscreen bump effect.

pub mod fog;
pub mod materials;
pub mod node_blend;
pub mod preparer;
#[cfg(ohos)]
pub mod prewarm;
pub mod programs;
pub mod screen_bump;

pub use fog::{Pal3Fog, apply_pal3_fog};
pub use materials::{
    Pal3ActorMaterialDef, Pal3GeomMaterialDef, Pal3PropMaterialDef, create_pal3_lightmap,
    from_pal3_lightmap_textures,
};
pub use node_blend::Pal3NodeBlend;
pub use preparer::Pal3ScenePreparer;
pub use programs::{
    PAL3_ACTOR_PROGRAM, PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM, PAL3_PARTICLE_PROGRAM,
    PAL3_PROP_PROGRAM, PAL3_QUAD_PROGRAM, PAL3_SCENE_SPRITE_PROGRAM, PAL3A_SHADOW_PROGRAM,
};
pub use screen_bump::Pal3ScreenBump;
