//! Pure-Rust decoders for PAL3 game assets.
//!
//! [`gdb`] reads role, spell and item definitions from the compiled gameplay database.
//! [`msh`] reads alternate skinned actors: MSH geometry/skeletons, MOV bone
//! motion (not video), and MTL materials.
//!
//! Each PAL3 scene block ships a `<index>.lgt` / `<index>.dkl` / `<index>.DKM`
//! triple alongside its `.scn` / `.pol` data:
//!
//! * [`lgt`] — dynamic light source table (omni point lights).
//! * [`dkl`] — baked per-atomic vertex lighting ("dark light").
//! * [`dkm`] — per-material surface lighting coefficients ("DARK" magic).
//!
//! See `generated/pal3_scn.md` for the reverse-engineering write-up.

pub mod camera;
pub mod csf;
pub mod cvd;
pub mod effect;
pub mod effect_link;
pub mod gdb;
pub mod ghost_hunt;
pub mod lgt;
pub mod msh;
pub mod particle;
pub mod scene_names;
pub mod sparticle;
// pub mod dkl;  // added in the static-scenery baked-lighting phase
// pub mod dkm;  // added in the static-scenery baked-lighting phase
