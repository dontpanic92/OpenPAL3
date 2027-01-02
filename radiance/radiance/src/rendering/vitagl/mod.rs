mod factory;
mod fullscreen;
mod glyph_atlas;
mod material;
mod native_buffer;
mod preview_viewport;
mod projected_mask;
mod render_object;
mod render_target;
mod shader;
mod texture;
mod vitagl_engine;

// Backend-typed handles surfaced to sibling rendering modules
// (rendering_component, render_object, render_target) so they can store
// concrete VitaGL references alongside the cross-backend trait objects
// without paying a per-frame downcast.
pub(super) use render_object::{VitaGLRenderObject, VitaGlResourceOwner};
pub(super) use render_target::VitaGLRenderTarget;

pub use vitagl_engine::VitaGLRenderingEngine;
