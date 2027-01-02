//! glTF 2.0 (`.glb`) exporters for PAL3 and PAL4 models.
//!
//! PAL3 uses **vertex animation** (per-frame position snapshots), not
//! skeletal animation, so the natural glTF representation is one base
//! mesh + one **morph target** per remaining frame, driven by a
//! linearly interpolated `weights` animation at the original
//! per-frame timestamps. Static `pol` meshes degrade to a no-animation
//! single primitive per material group. `cvd` composes both: a node
//! hierarchy of geometry parts where each part may have its own
//! morph-target animation **and** TRS keyframes.
//!
//! All exporters embed referenced textures into the `.glb` (as PNG, or
//! pass-through for already-PNG/JPEG sources) so the output is fully
//! self-contained and round-trips cleanly through Blender / Maya /
//! Unity / Unreal.

#[cfg(feature = "pal3-runtime")]
pub mod cvd;
#[cfg(feature = "pal4")]
mod dff;
pub mod glb;
#[cfg(feature = "pal3-runtime")]
pub mod mv3;
#[cfg(feature = "pal3-runtime")]
pub mod pol;
#[cfg(feature = "pal3-runtime")]
pub mod textures;

#[cfg(feature = "pal3-runtime")]
pub use cvd::export_cvd_to_glb;
#[cfg(feature = "pal4")]
pub use dff::export_pal4_dff_to_glb;
#[cfg(feature = "pal3-runtime")]
pub use mv3::export_mv3_to_glb;
#[cfg(feature = "pal3-runtime")]
pub use pol::export_pol_to_glb;
