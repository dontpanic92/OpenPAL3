use std::{cell::RefCell, rc::Rc};

use imgui::{DrawCmd, DrawVert, MouseCursor, TextureId};
use radiance::rendering::{
    ComponentFactory, MaterialDef, RenderObjectHandle, RenderTarget, RenderingComponent, Texture,
    TextureDef, VertexBuffer, VideoPlayer,
};
use radiance_scripting::services::{ImguiTextureCache, sprite::SpriteService};

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Upload {
    size: [u32; 2],
    rgba: Vec<u8>,
}

impl Texture for Upload {
    fn width(&self) -> u32 {
        self.size[0]
    }

    fn height(&self) -> u32 {
        self.size[1]
    }
}

#[derive(Default)]
pub(in crate::openpal3::ui) struct RecordingFactory(RefCell<Vec<Upload>>);

impl ComponentFactory for RecordingFactory {
    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        _: u32,
        width: u32,
        height: u32,
        _: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let upload = Upload {
            size: [width, height],
            rgba: buffer.to_vec(),
        };
        let mut uploads = self.0.borrow_mut();
        uploads.push(upload.clone());
        (Box::new(upload), TextureId::new(uploads.len()))
    }

    fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
        unreachable!()
    }

    fn remove_imgui_texture(&self, _: Option<TextureId>) {
        unreachable!()
    }

    fn create_render_object(
        &self,
        _: VertexBuffer,
        _: Vec<u32>,
        _: &MaterialDef,
        _: bool,
    ) -> RenderObjectHandle {
        unreachable!()
    }

    fn create_rendering_component(&self, _: Vec<RenderObjectHandle>) -> RenderingComponent {
        unreachable!()
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        unreachable!()
    }

    fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
        unreachable!()
    }
}

fn context() -> crate::test_imgui::TestContext {
    let mut ctx = crate::test_imgui::context();
    ctx.set_ini_filename(None);
    ctx.io_mut().display_size = [960., 540.];
    ctx.fonts().build_rgba32_texture();
    ctx.style_mut().anti_aliased_fill = false;
    ctx.style_mut().anti_aliased_lines = false;
    ctx
}

struct Frame {
    os_request: Option<MouseCursor>,
    quads: Vec<(TextureId, Vec<DrawVert>)>,
    untextured: Vec<DrawVert>,
}

fn render(
    ctx: &mut imgui::Context,
    cursor: &FieldCursor,
    mouse: [f32; 2],
    cursor_update: Option<FieldPointerCursor>,
    resolve: impl FnOnce(i64) -> Option<TextureId>,
) -> Frame {
    capture(ctx, mouse, |ui| {
        cursor.draw(
            ui,
            mouse,
            cursor_update,
            1.0,
            #[cfg(windows)]
            None,
            resolve,
        );
    })
}

fn capture(ctx: &mut imgui::Context, mouse: [f32; 2], draw: impl FnOnce(&imgui::Ui)) -> Frame {
    ctx.io_mut().mouse_pos = mouse;
    let ui = ctx.frame();
    draw(ui);
    let mut frame = Frame {
        os_request: ui.mouse_cursor(),
        quads: Vec::new(),
        untextured: Vec::new(),
    };
    let data = ctx.render();
    if data.draw_lists_count() != 0 {
        for list in data.draw_lists() {
            for cmd in list.commands() {
                if let DrawCmd::Elements { count, cmd_params } = cmd {
                    let vertices = list.idx_buffer()
                        [cmd_params.idx_offset..cmd_params.idx_offset + count]
                        .iter()
                        .map(|&index| {
                            list.vtx_buffer()[cmd_params.vtx_offset + usize::from(index)]
                        });
                    if cmd_params.texture_id == TextureId::new(0) {
                        frame.untextured.extend(vertices);
                    } else {
                        frame
                            .quads
                            .push((cmd_params.texture_id, vertices.collect()));
                    }
                }
            }
        }
    }
    frame
}

fn assert_badge(frame: &Frame, [x, y]: [f32; 2]) {
    let fill: Vec<_> = frame
        .untextured
        .iter()
        .filter(|v| v.col == [255; 4])
        .map(|v| v.pos)
        .collect();
    assert_eq!(
        fill,
        [[x + 17., y + 13.], [x + 23., y + 5.], [x + 29., y + 13.]]
    );
    assert!(
        frame.untextured.iter().any(|v| v.col == [0, 0, 0, 255]),
        "jump badge should have an outline"
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH pointing to original installs"]
fn field_cursor_draws_retail_textures_and_geometry_for_both_titles() {
    let mut ctx = context();
    for install in ["PAL3_ASSET_PATH", "PAL3A_ASSET_PATH"] {
        let path = std::env::var_os(install).unwrap_or_else(|| panic!("{install} is required"));
        let factory = Rc::new(RecordingFactory::default());
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory.clone())));
        let vfs = Rc::new(packfs::init_virtual_fs(path, None));
        let sprites = SpriteService::create(vfs.clone(), cache.clone());
        #[cfg(windows)]
        assert!(
            load_native(&vfs).iter().all(Option::is_some),
            "{install}: all three native cursors and the jump variant must load"
        );
        let cursor = FieldCursor::load(&sprites);
        let expected = ["jt.tga", "sb_s.tga", "sb_n.tga"].map(|name| {
            let path = format!("/basedata/basedata/ui/cursor/{name}");
            let sprite = sprites
                .load_sprite(&path)
                .unwrap_or_else(|| panic!("{install}: could not load {path}"));
            let id = cache
                .borrow_mut()
                .resolve(i64::from(sprite.com_id()))
                .unwrap();
            factory.0.borrow()[id.id() - 1].clone()
        });
        assert_ne!(expected[0], expected[1], "{install}: arrow and talk art");
        assert_ne!(expected[1], expected[2], "{install}: talk and object art");
        assert_ne!(expected[0], expected[2], "{install}: arrow and object art");

        for (target, [x, y], slot, badge) in [
            (FieldPointerCursor::Arrow, [37., 61.], 0, false),
            (FieldPointerCursor::Npc, [421., 12.], 1, false),
            (FieldPointerCursor::Object, [11., 219.], 2, false),
            (FieldPointerCursor::Jump, [519., 309.], 0, true),
        ] {
            let frame = render(&mut ctx, &cursor, [x, y], Some(target), |id| {
                cache.borrow_mut().resolve(id)
            });
            assert_eq!(frame.os_request, None, "{install}: slot {slot}");
            let [(texture, vertices)] = frame.quads.as_slice() else {
                panic!("{install}: slot {slot} should submit exactly one textured quad");
            };
            let uploads = factory.0.borrow();
            let upload = &uploads[texture.id() - 1];
            assert!(
                upload == &expected[slot],
                "{install}: slot {slot} sampled the wrong artwork"
            );
            assert_eq!(upload.size, [32, 32], "{install}: slot {slot}");
            assert_eq!(vertices.len(), 6, "{install}: slot {slot}");
            for (position, uv) in [
                ([x, y], [0., 0.]),
                ([x + 32., y], [1., 0.]),
                ([x + 32., y + 32.], [1., 1.]),
                ([x, y + 32.], [0., 1.]),
            ] {
                assert!(
                    vertices.iter().any(|v| v.pos == position && v.uv == uv),
                    "{install}: slot {slot} missing corner {position:?} with UV {uv:?}"
                );
            }
            if badge {
                assert_badge(&frame, [x, y]);
            } else {
                assert!(
                    frame.untextured.is_empty(),
                    "{install}: unexpected jump badge"
                );
            }
        }

        cursor.slot.set(2);
        for menu_cursor in [&cursor, &FieldCursor::load_menu(&sprites)] {
            let frame = capture(&mut ctx, [120., 120.], |ui| {
                menu_cursor.draw_menu(
                    ui,
                    1.0,
                    #[cfg(windows)]
                    None,
                    |id| cache.borrow_mut().resolve(id),
                );
            });
            assert_eq!(frame.os_request, None);
            assert!(frame.untextured.is_empty());
            let [(texture, _)] = frame.quads.as_slice() else {
                panic!("menu should submit exactly one cursor");
            };
            assert_eq!(factory.0.borrow()[texture.id() - 1], expected[0]);
        }

        for sprite in cursor.sprites.iter().flatten() {
            cache.borrow_mut().forget(i64::from(sprite.com_id()));
        }
        let mouse = [250., 125.];
        for (target, native, badge) in fallback_cases() {
            let frame = render(&mut ctx, &cursor, mouse, target, |id| {
                cache.borrow_mut().resolve(id)
            });
            assert_eq!(
                frame.os_request,
                Some(native),
                "{install}: unresolved texture"
            );
            assert!(frame.quads.is_empty());
            if badge {
                assert_badge(&frame, mouse);
            } else {
                assert!(frame.untextured.is_empty());
            }
        }
    }
}

fn fallback_cases() -> [(Option<FieldPointerCursor>, MouseCursor, bool); 6] {
    [
        (Some(FieldPointerCursor::Arrow), MouseCursor::Arrow, false),
        (Some(FieldPointerCursor::Npc), MouseCursor::Hand, false),
        (Some(FieldPointerCursor::Object), MouseCursor::Hand, false),
        (None, MouseCursor::Hand, false),
        (Some(FieldPointerCursor::Jump), MouseCursor::Arrow, true),
        (None, MouseCursor::Arrow, false),
    ]
}

#[test]
fn field_cursor_keeps_a_native_cursor_when_art_is_missing() {
    let mut ctx = context();
    let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
        RecordingFactory::default(),
    ))));
    let sprites = SpriteService::create(Rc::new(mini_fs::MiniFs::new(true)), cache);
    let cursor = FieldCursor::load(&sprites);
    let mouse = [37., 61.];
    let frame = capture(&mut ctx, mouse, |ui| {
        ui.set_mouse_cursor(Some(MouseCursor::Hand));
        cursor.draw_menu(
            ui,
            1.0,
            #[cfg(windows)]
            None,
            |_| None,
        );
    });
    assert_eq!(frame.os_request, Some(MouseCursor::Arrow));
    assert!(frame.quads.is_empty());
    for (target, native, badge) in fallback_cases() {
        let frame = render(&mut ctx, &cursor, mouse, target, |_| {
            panic!("missing art must not request a texture");
        });
        assert_eq!(frame.os_request, Some(native));
        assert!(frame.quads.is_empty());
        if badge {
            assert_badge(&frame, mouse);
        } else {
            assert!(frame.untextured.is_empty());
        }
    }
}
