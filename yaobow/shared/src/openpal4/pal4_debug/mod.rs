//! PAL4 debug overlay and its frame-local data.

pub mod context;
mod overlay;

#[cfg(feature = "protosept")]
pub use crate::script_bridges::pal4_debug::wrap_pal4_debug_overlay as wrap_overlay;
pub use context::{
    Pal4DebugContext, Pal4DebugSession, Pal4DebugSnapshot, Pal4DebugState, create_debug_session,
};
pub use overlay::Pal4DebugOverlay;
