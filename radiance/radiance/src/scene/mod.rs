mod camera;
mod entity;
mod light;
pub(crate) mod mutation;
mod scene;
mod scene_camera_control;
mod scene_manager;

pub use camera::{Camera, Frustum, Viewport};
pub(crate) use entity::DetachedPoseNode;
pub use entity::{CoreEntity, IEntityExt};
pub use light::{
    Bloom, DirectionalLight, Fog, FogFalloff, ProjectedSunShadows, SceneLight, SceneLightShading,
    SceneLighting, WaterReflectionScope, sun_billboard_frame,
};
pub use scene::{
    CoreScene, ISceneExt, MainDrawCapture, MainDrawOwners, MirrorSkinDrawCapture, PlanarDrawCapture,
    SceneCaptureClock,
};
#[cfg(vulkan)]
pub(crate) use scene::{VisibleRenderRoster, invalidate_render_roster};
pub use scene_camera_control::{SceneCameraControl, wrap_scene_camera};
pub use scene_manager::{DefaultSceneManager, ISceneManagerExt};
