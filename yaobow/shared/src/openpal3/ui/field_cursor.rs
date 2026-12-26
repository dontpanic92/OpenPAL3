use crosscom::ComRc;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use crate::openpal3::scene::FieldPointerTarget;

pub(crate) struct FieldCursor([Option<ComRc<ISprite>>; 3]);

impl FieldCursor {
    pub(super) fn load(sprites: &ISpriteService) -> Self {
        Self(
            ["jt", "sb_s", "sb_n"].map(|stem| {
                sprites.load_sprite(&format!("/basedata/basedata/ui/cursor/{stem}.tga"))
            }),
        )
    }

    pub(crate) fn draw(
        &self,
        ui: &imgui::Ui,
        mouse: [f32; 2],
        target: &FieldPointerTarget,
        resolve: impl FnOnce(i64) -> Option<imgui::TextureId>,
    ) {
        let (slot, jump) = match target {
            FieldPointerTarget::Npc(_) => (1, false),
            FieldPointerTarget::Object(_) => (2, false),
            FieldPointerTarget::Jump(_) => (0, true),
            FieldPointerTarget::Ground(_) => (0, false),
        };
        let draw = ui.get_foreground_draw_list();
        if let Some(sprite) = &self.0[slot]
            && let Some(texture) = resolve(i64::from(sprite.com_id()))
        {
            ui.set_mouse_cursor(None);
            draw.add_image(
                texture,
                mouse,
                [
                    mouse[0] + sprite.width() as f32,
                    mouse[1] + sprite.height() as f32,
                ],
            )
            .uv_min([sprite.u0(), sprite.v0()])
            .uv_max([sprite.u1(), sprite.v1()])
            .build();
        } else if slot != 0 {
            ui.set_mouse_cursor(Some(imgui::MouseCursor::Hand));
        }
        if jump {
            let [x, y] = mouse;
            let points = [[x + 17., y + 13.], [x + 23., y + 5.], [x + 29., y + 13.]];
            draw.add_triangle(points[0], points[1], points[2], [1., 1., 1., 1.])
                .filled(true)
                .build();
            draw.add_triangle(points[0], points[1], points[2], [0., 0., 0., 1.])
                .build();
        }
    }
}

#[cfg(all(test, not(vita)))]
#[path = "field_cursor_tests.rs"]
mod tests;
