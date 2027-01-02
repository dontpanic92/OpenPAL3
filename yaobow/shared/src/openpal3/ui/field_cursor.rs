use std::cell::Cell;

use crosscom::ComRc;
use radiance::{
    radiance::UiManager,
    ui::{UiCursor, UiDrawLayer, UiRect, UiSprite, UiTextureId},
};
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use crate::openpal3::scene::FieldPointerCursor;

/// Scale the cursor art with the platform's DPI scale (1x on standard-density
/// displays), keeping the hotspot at the mouse position.
fn cursor_scale(dpi_scale: f32) -> f32 {
    if dpi_scale.is_finite() && dpi_scale > 0. {
        dpi_scale
    } else {
        1.0
    }
}

const PATHS: [&str; 3] = [
    "/basedata/basedata/ui/cursor/jt.tga",
    "/basedata/basedata/ui/cursor/sb_s.tga",
    "/basedata/basedata/ui/cursor/sb_n.tga",
];

pub(crate) struct FieldCursor {
    sprites: [Option<ComRc<ISprite>>; 3],
    slot: Cell<usize>,
}

impl FieldCursor {
    pub(super) fn load(sprites: &ISpriteService) -> Self {
        Self {
            sprites: PATHS.map(|path| sprites.load_sprite(path)),
            slot: Cell::new(0),
        }
    }

    pub(super) fn load_menu(sprites: &ISpriteService) -> Self {
        Self {
            sprites: [sprites.load_sprite(PATHS[0]), None, None],
            slot: Cell::new(0),
        }
    }

    pub(crate) fn draw_menu(&self, ui: &UiManager, dpi_scale: f32) {
        let input = ui.frame_input();
        let mouse = [input.pointer.x, input.pointer.y];
        if (0..2).all(|axis| (0. ..input.viewport.size[axis]).contains(&mouse[axis])) {
            ui.set_mouse_cursor(Some(UiCursor::Arrow));
            self.draw(ui, mouse, Some(FieldPointerCursor::Arrow), dpi_scale);
        }
    }

    pub(crate) fn draw_menu_in_frame(&self, host: &dyn radiance::ui::UiFrameHost, dpi_scale: f32) {
        let input = host.input();
        let mouse = [input.pointer.x, input.pointer.y];
        if !(0..2).all(|axis| (0. ..input.viewport.size[axis]).contains(&mouse[axis])) {
            return;
        }
        host.set_mouse_cursor(Some(UiCursor::Arrow));
        let scale = cursor_scale(dpi_scale);
        self.slot.set(0);
        let mut drawn = false;
        if let Some(sprite) = self.sprites[0].as_ref() {
            let texture = UiTextureId(sprite.com_id());
            host.with_surface(UiDrawLayer::Foreground, &mut |surface| {
                if !surface.has_texture(texture) {
                    return;
                }
                surface.draw_sprite(
                    UiSprite::new(
                        texture,
                        [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()],
                    ),
                    UiRect::new(
                        mouse[0],
                        mouse[1],
                        sprite.width() as f32 * scale,
                        sprite.height() as f32 * scale,
                    ),
                );
                drawn = true;
            });
        }
        if drawn {
            host.set_mouse_cursor(None);
        }
    }

    pub(crate) fn draw(
        &self,
        ui: &UiManager,
        mouse: [f32; 2],
        cursor: Option<FieldPointerCursor>,
        dpi_scale: f32,
    ) {
        let scale = cursor_scale(dpi_scale);
        if let Some(cursor) = cursor {
            self.slot.set(match cursor {
                FieldPointerCursor::Npc => 1,
                FieldPointerCursor::Object => 2,
                FieldPointerCursor::Arrow | FieldPointerCursor::Jump => 0,
            });
        }
        let slot = self.slot.get();
        let jump = cursor == Some(FieldPointerCursor::Jump);
        let drawn = self.sprites[slot].as_ref().is_some_and(|sprite| {
            let texture = UiTextureId(sprite.com_id());
            ui.with_surface(UiDrawLayer::Foreground, |surface| {
                if !surface.has_texture(texture) {
                    return false;
                }
                surface.draw_sprite(
                    UiSprite::new(
                        texture,
                        [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()],
                    ),
                    UiRect::new(
                        mouse[0],
                        mouse[1],
                        sprite.width() as f32 * scale,
                        sprite.height() as f32 * scale,
                    ),
                );
                true
            })
        });
        if drawn {
            ui.set_mouse_cursor(None);
        } else {
            ui.set_mouse_cursor(Some(if slot == 0 {
                UiCursor::Arrow
            } else {
                UiCursor::Hand
            }));
        }
        if jump {
            let [x, y] = mouse;
            let points = [
                [x + 17. * scale, y + 13. * scale],
                [x + 23. * scale, y + 5. * scale],
                [x + 29. * scale, y + 13. * scale],
            ];
            ui.draw_triangle_filled_on_layer(
                UiDrawLayer::Foreground,
                points[0],
                points[1],
                points[2],
                [1., 1., 1., 1.],
            );
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                ui.draw_line_on_layer(
                    UiDrawLayer::Foreground,
                    points[a],
                    points[b],
                    [0., 0., 0., 1.],
                    1.,
                );
            }
        }
    }
}

#[cfg(all(test, not(vita)))]
#[path = "field_cursor_tests.rs"]
pub(super) mod tests;
