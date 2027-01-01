use std::cell::Cell;

use crosscom::ComRc;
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
    #[cfg(windows)]
    native: std::cell::OnceCell<[Option<std::rc::Rc<radiance::imgui::NativeCursor>>; 4]>,
}

impl FieldCursor {
    pub(super) fn load(sprites: &ISpriteService) -> Self {
        Self {
            sprites: PATHS.map(|path| sprites.load_sprite(path)),
            slot: Cell::new(0),
            #[cfg(windows)]
            native: Default::default(),
        }
    }

    pub(super) fn load_menu(sprites: &ISpriteService) -> Self {
        Self {
            sprites: [sprites.load_sprite(PATHS[0]), None, None],
            slot: Cell::new(0),
            #[cfg(windows)]
            native: Default::default(),
        }
    }

    pub(crate) fn draw_menu(
        &self,
        ui: &imgui::Ui,
        dpi_scale: f32,
        #[cfg(windows)] vfs: Option<&mini_fs::MiniFs>,
        resolve: impl FnOnce(i64) -> Option<imgui::TextureId>,
    ) {
        let io = ui.io();
        if (0..2).all(|axis| (0. ..io.display_size[axis]).contains(&io.mouse_pos[axis])) {
            ui.set_mouse_cursor(Some(imgui::MouseCursor::Arrow));
            self.draw(
                ui,
                io.mouse_pos,
                Some(FieldPointerCursor::Arrow),
                dpi_scale,
                #[cfg(windows)]
                vfs,
                resolve,
            );
        }
    }

    pub(crate) fn draw(
        &self,
        ui: &imgui::Ui,
        mouse: [f32; 2],
        cursor: Option<FieldPointerCursor>,
        dpi_scale: f32,
        #[cfg(windows)] vfs: Option<&mini_fs::MiniFs>,
        resolve: impl FnOnce(i64) -> Option<imgui::TextureId>,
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
        #[cfg(windows)]
        if let Some(vfs) = vfs
            && let Some(native) =
                &self.native.get_or_init(|| load_native(vfs))[if jump { 3 } else { slot }]
            && native.request(ui)
        {
            return;
        }
        let draw = ui.get_foreground_draw_list();
        if let Some(sprite) = &self.sprites[slot]
            && let Some(texture) = resolve(i64::from(sprite.com_id()))
        {
            ui.set_mouse_cursor(None);
            draw.add_image(
                texture,
                mouse,
                [
                    mouse[0] + sprite.width() as f32 * scale,
                    mouse[1] + sprite.height() as f32 * scale,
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
            let points = [
                [x + 17. * scale, y + 13. * scale],
                [x + 23. * scale, y + 5. * scale],
                [x + 29. * scale, y + 13. * scale],
            ];
            draw.add_triangle(points[0], points[1], points[2], [1., 1., 1., 1.])
                .filled(true)
                .build();
            draw.add_triangle(points[0], points[1], points[2], [0., 0., 0., 1.])
                .build();
        }
    }
}

#[cfg(windows)]
fn load_native(vfs: &mini_fs::MiniFs) -> [Option<std::rc::Rc<radiance::imgui::NativeCursor>>; 4] {
    use std::{io::Read, rc::Rc};

    use mini_fs::StoreExt;
    use radiance::imgui::NativeCursor;
    use radiance_scripting::services::sprite::decode_sprite_image;

    let mut native = [None, None, None, None];
    for (i, path) in PATHS.into_iter().enumerate() {
        let load = || -> anyhow::Result<image::RgbaImage> {
            let mut bytes = Vec::new();
            vfs.open(path)?.read_to_end(&mut bytes)?;
            Ok(decode_sprite_image(&bytes)?.to_rgba8())
        };
        let create = |image: &image::RgbaImage| match NativeCursor::from_rgba(image) {
            Ok(cursor) => Some(Rc::new(cursor)),
            Err(error) => {
                log::warn!("Cannot create native field cursor for {path}: {error}");
                None
            }
        };
        match load() {
            Ok(mut image) => {
                native[i] = create(&image);
                if i == 0 && image.width() > 29 && image.height() > 13 {
                    add_jump_badge(&mut image);
                    native[3] = create(&image);
                }
            }
            Err(error) => log::warn!("Cannot load native field cursor {path}: {error}"),
        }
    }
    native
}

#[cfg(windows)]
fn add_jump_badge(image: &mut image::RgbaImage) {
    // Rasterize the same 12x8 outlined triangle used in the software cursor.
    for dy in 0..=8 {
        let half_width = (6 * dy + 4) / 8;
        for x in 23 - half_width..=23 + half_width {
            let outline = x == 23 - half_width || x == 23 + half_width || dy == 8;
            let gray = if outline { 0 } else { 255 };
            image.put_pixel(x, 5 + dy, image::Rgba([gray, gray, gray, 255]));
        }
    }
}

#[cfg(all(test, not(vita)))]
#[path = "field_cursor_tests.rs"]
pub(super) mod tests;
