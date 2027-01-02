//! Format-agnostic retained UI runtime for `radiance`.
//!
//! Game-specific format loaders (e.g., PAL5/PAL5Q OIRAMLOOK XML, PAL4 CEGUI
//! `.layout`/`.imageset`) parse their native assets into [`UiTree`] nodes with
//! [`UiVisual`] / [`StateVisuals`] graphics. The runtime handles layout scaling,
//! hit-testing, hover/press/selected/disabled visual states, scrollbar dragging,
//! list selection/activation, word-wrapped scrolling text, and rendering through
//! [`UiSurface`] (primarily implemented for [`crosscom::ComRc<crate::comdef::IUiHost>`]).
//! Composed screens can call [`UiTree::update_frame`] once and
//! [`UiTree::paint_frame`] separately; the `render*` helpers still do both.

use std::sync::Arc;

mod bound_list;
pub mod glyph_atlas;
pub mod glyph_rasterizer;
mod inspection;
mod inspector;
mod list_box;
mod navigation;
mod scrollbar;
pub mod surface;
pub mod text;
pub mod tree;
pub mod widgets;

pub use bound_list::{UiBoundList, UiBoundRow};
pub use inspection::{
    UiInspectionCollector, UiInspectionFrame, UiInspectionHighlight, UiInspectionPass,
    UiInspectionSpace, UiInspectionTarget, UiLayerId, UiLayerInspection, UiScreenId, UiTreeId,
    UiTreeInspection,
};
pub use inspector::UiInspector;
pub use list_box::ListBoxRows;
pub use navigation::{
    RoutedUiInput, UiButtonCommand, UiButtonFocus, UiFocusEntry, UiInputFrame, UiInputMode,
    UiInputRouter, UiLayeredPointer, UiModal, UiModalInput, UiModalRoute, UiNavigationFrame,
    UiNavigationKeys, UiOrderedNavigation, UiPadInput,
};
pub use scrollbar::ScrollBarPolicy;
pub use surface::{
    UiBlendMode, UiDrawLayer, UiFont, UiFrameHost, UiFrameInput, UiPaintScope, UiSurface,
    UiTextureId, UiViewport,
};
pub use text::{
    PositionedGlyph, TextConstraints, TextLayout, TextLine, TextResolveError, UiGlyphQuad,
    UiTextFaceId, UiTextService,
};
pub use tree::{
    CaptionStyle, ControlKind, ScrollBarPart, UiControlState, UiEvent, UiNode, UiNodeInspection,
    UiPaintContext, UiPainter, UiParticipation, UiPointer, UiTree, UiTreeFrame, UiTreeObject,
};
pub use widgets::{
    ListBoxRow, ListBoxStyle, PANEL_TEXT_COLOR, PANEL_TEXT_HIGHLIGHT_COLOR, PanelTextStyle,
    ScrollTextMetrics, caption_pixel_size, caption_scroll_range, draw_colored_prompt,
    draw_panel_text_lines, draw_scroll_text, render_list_box, scroll_text_lines,
    vertically_centered_caption_geometry,
};

/// Axis-aligned rectangle in logical or screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl UiRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    pub fn scaled(&self, origin: [f32; 2], scale: f32) -> Self {
        self.scaled_xy(origin, [scale, scale])
    }

    pub fn scaled_xy(&self, origin: [f32; 2], scale: [f32; 2]) -> Self {
        Self {
            x: origin[0] + self.x * scale[0],
            y: origin[1] + self.y * scale[1],
            width: self.width * scale[0],
            height: self.height * scale[1],
        }
    }
}

/// A resolved atlas sub-rectangle ready to draw on any [`UiSurface`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiSprite {
    pub texture_id: i32,
    /// `[u0, v0, u1, v1]` normalized UV coordinates.
    pub uv: [f32; 4],
}

impl UiSprite {
    pub const fn new(texture: UiTextureId, uv: [f32; 4]) -> Self {
        Self {
            texture_id: texture.0,
            uv,
        }
    }
}

/// Single frame in an animated [`SpriteSequence`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteFrame {
    pub sprite: UiSprite,
    /// Frame duration in seconds.
    pub duration: f32,
}

/// Time-based sprite animation (used by CEGUI `ImageAnimate` and similar).
#[derive(Clone, Debug, PartialEq)]
pub struct SpriteSequence {
    pub frames: Vec<SpriteFrame>,
    /// `0` = loop forever; `N > 0` = stop on last frame after `N` cycles.
    pub loop_count: u32,
}

impl SpriteSequence {
    pub fn sample(&self, elapsed: f32) -> Option<UiSprite> {
        if self.frames.is_empty() {
            return None;
        }
        let total: f32 = self.frames.iter().map(|f| f.duration.max(0.0)).sum();
        if total <= 0.0 {
            return Some(self.frames[0].sprite);
        }
        let t = if self.loop_count == 0 {
            elapsed.rem_euclid(total)
        } else {
            let max_t = total * self.loop_count as f32;
            if elapsed >= max_t {
                return self.frames.last().map(|f| f.sprite);
            }
            elapsed.max(0.0).rem_euclid(total)
        };
        let mut acc = 0.0;
        for frame in &self.frames {
            acc += frame.duration.max(0.0);
            if t < acc {
                return Some(frame.sprite);
            }
        }
        self.frames.last().map(|f| f.sprite)
    }
}

/// 9-slice panel visual drawn as a 3×3 grid (row-major: TL, T, TR, L, C, R, BL, B, BR).
///
/// `edges` specifies `[left, top, right, bottom]` border thicknesses in logical units
/// (multiplied by the tree's render scale).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiNineSlice {
    pub slices: [UiSprite; 9],
    pub edges: [f32; 4],
}

/// Format-agnostic visual attached to a UI node or widget state.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum UiVisual {
    /// Nothing drawn for this slot.
    #[default]
    None,
    /// Direct texture + UV quad.
    Sprite(UiSprite),
    /// An inset outline with thickness in design pixels.
    Outline { color: [f32; 4], thickness: f32 },
    /// Frame-animated sequence of sprites.
    Animated(SpriteSequence),
    /// 9-slice stretchable panel (corners fixed at logical `edges`, edges/center stretched).
    NineSlice(Arc<UiNineSlice>),
    /// Opaque game-specific symbol/picture ID resolved by [`UiSurface::draw_symbol`].
    Symbol(u32),
}

impl UiVisual {
    /// Keep the nine-sprite payload out of every visual slot in a retained node.
    pub fn nine_slice(nine: UiNineSlice) -> Self {
        Self::NineSlice(Arc::new(nine))
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn symbol(&self) -> Option<u32> {
        match *self {
            Self::Symbol(id) => Some(id),
            _ => None,
        }
    }
}

/// Visuals for interactive widget states (covers both 4-state OIRAMLOOK and 5-state CEGUI/OiramLook).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateVisuals {
    pub normal: UiVisual,
    pub hover: UiVisual,
    pub pressed: UiVisual,
    pub disabled: UiVisual,
    pub selected: UiVisual,
}

impl StateVisuals {
    /// Convenience constructor for 4-state symbol IDs (normal / hover / pressed / disabled).
    pub const fn from_symbols(normal: u32, hover: u32, pressed: u32, disabled: u32) -> Self {
        Self {
            normal: UiVisual::Symbol(normal),
            hover: UiVisual::Symbol(hover),
            pressed: UiVisual::Symbol(pressed),
            disabled: UiVisual::Symbol(disabled),
            selected: UiVisual::None,
        }
    }

    /// Collect any `UiVisual::Symbol` IDs referenced by these states.
    pub fn push_symbols(&self, out: &mut Vec<u32>) {
        for v in [
            &self.normal,
            &self.hover,
            &self.pressed,
            &self.disabled,
            &self.selected,
        ] {
            if let UiVisual::Symbol(id) = *v {
                out.push(id);
            }
        }
    }

    /// Resolve the best non-empty visual for the requested state, falling back to `normal`.
    pub fn pick(&self, enabled: bool, pressed: bool, hovered: bool, selected: bool) -> &UiVisual {
        if !enabled && !self.disabled.is_empty() {
            return &self.disabled;
        }
        if pressed && !self.pressed.is_empty() {
            return &self.pressed;
        }
        if hovered && !self.hover.is_empty() {
            return &self.hover;
        }
        if selected && !self.selected.is_empty() {
            return &self.selected;
        }
        &self.normal
    }
}

/// Visual representation for a scrollbar thumb.
#[derive(Clone, Debug, PartialEq)]
pub enum ThumbVisual {
    /// Single stretched sprite/symbol with per-state variants.
    Single(StateVisuals),
    /// Vertical 3-slice (top cap, stretched middle, bottom cap) with normal & hover sets.
    ThreeSlice {
        normal: [UiVisual; 3],
        hover: [UiVisual; 3],
        cap_h: f32,
    },
}

impl Default for ThumbVisual {
    fn default() -> Self {
        Self::Single(StateVisuals::default())
    }
}

impl ThumbVisual {
    pub fn push_symbols(&self, out: &mut Vec<u32>) {
        match self {
            Self::Single(states) => states.push_symbols(out),
            Self::ThreeSlice { normal, hover, .. } => {
                for v in normal.iter().chain(hover.iter()) {
                    if let UiVisual::Symbol(id) = *v {
                        out.push(id);
                    }
                }
            }
        }
    }
}
