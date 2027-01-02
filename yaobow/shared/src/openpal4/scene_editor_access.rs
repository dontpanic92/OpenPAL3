//! Read-only editor access shims around `Pal4Scene`.
//!
//! `Pal4Scene` keeps its inner `ComRc<IScene>` field `pub(crate)` so
//! gameplay callers can't accidentally reach past the wrapper. The
//! editor however only needs the loaded scene (to render an offscreen
//! preview) and discards the gameplay machinery (`events`, `gob`,
//! `script_module`, …). This module exposes the inner `IScene` and its
//! main field geometry for read-only inspection.

use crosscom::ComRc;
use radiance::comdef::{IEntity, IEntityExt, IScene, ISceneExt};

use super::scene::Pal4Scene;

/// Find the field's main BSP entity, excluding sky and auxiliary layers.
pub fn field_world_root(scene: &ComRc<IScene>) -> Option<ComRc<IEntity>> {
    scene
        .root_entities()
        .into_iter()
        .find(|root| root.name() == super::asset_loader::FIELD_WORLD_ROOT)
}

/// Consume the wrapper and return its inner scene. The wrapper's other
/// fields (NPCs, GOB objects, events, …) are dropped; the entities
/// they hold remain alive through the scene because `Pal4Scene::load`
/// has already called `scene.add_entity(...)` on each one.
pub fn take_scene(scene: Pal4Scene) -> ComRc<IScene> {
    scene.into_inner_scene()
}
