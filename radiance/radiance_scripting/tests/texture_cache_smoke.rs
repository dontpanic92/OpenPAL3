use std::cell::{Cell, RefCell};
use std::rc::Rc;

use imgui::TextureId;
use radiance::rendering::{
    ComponentFactory, GlyphAtlasPage, GlyphAtlasTextureId, MaterialDef, RenderObjectHandle,
    RenderTarget, RenderTargetError, RenderingComponent, Texture, TextureDef, VertexBuffer,
    VideoPlayer,
};
use radiance_scripting::services::render_target::RenderTargetRegistrar;
use radiance_scripting::services::sprite::SpriteUploader;
use radiance_scripting::services::{ImguiTextureCache, Texture as ScriptTexture};

struct DummyTexture;

impl Texture for DummyTexture {
    fn width(&self) -> u32 {
        1
    }
    fn height(&self) -> u32 {
        1
    }
}

struct MockFactory {
    uploads: Cell<usize>,
}

struct MockGlyphPage;

#[test]
fn video_frames_can_replace_a_binding_while_the_cache_is_borrowed() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let cache = RefCell::new(ImguiTextureCache::new(factory.clone()));
    let updates = cache.borrow().video_frame_updates();
    let mut cache = cache.borrow_mut();
    let pixels = [0; 4];
    let upload = |previous| {
        radiance::video::upload_frame_texture(factory.as_ref(), &pixels, 1, 1, 1, previous)
    };
    let com_id = -1;

    let (_first, first_frame) = upload(None);
    updates.publish(com_id, first_frame);
    assert_eq!(cache.resolve(com_id), Some(TextureId::new(1)));

    let (_second, second_frame) = upload(Some(first_frame));
    updates.publish(com_id, second_frame);
    assert_eq!(cache.resolve(com_id), Some(TextureId::new(2)));
}

impl GlyphAtlasPage for MockGlyphPage {
    fn texture_id(&self) -> GlyphAtlasTextureId {
        GlyphAtlasTextureId::from_raw(100)
    }

    fn upload(
        &mut self,
        _: [u16; 2],
        _: [u16; 2],
        _: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        Ok(())
    }
}

impl ComponentFactory for MockFactory {
    fn create_glyph_atlas_page(
        &self,
        _: [u16; 2],
    ) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn std::error::Error>> {
        Ok(Box::new(MockGlyphPage))
    }

    fn create_texture(&self, _texture_def: &TextureDef) -> Box<dyn Texture> {
        Box::new(DummyTexture)
    }

    fn create_imgui_texture(
        &self,
        _buffer: &[u8],
        _row_length: u32,
        _width: u32,
        _height: u32,
        _texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let upload = self.uploads.get() + 1;
        self.uploads.set(upload);
        (Box::new(DummyTexture), TextureId::new(upload))
    }

    fn remove_imgui_texture(&self, _texture_id: Option<TextureId>) {}

    fn create_render_object(
        &self,
        _vertices: VertexBuffer,
        _indices: Vec<u32>,
        _material_def: &MaterialDef,
        _host_dynamic: bool,
    ) -> RenderObjectHandle {
        panic!("not used by texture cache smoke test")
    }

    fn create_rendering_component(&self, _objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        RenderingComponent::new()
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }

    fn create_render_target(
        &self,
        _width: u32,
        _height: u32,
    ) -> Box<dyn radiance::rendering::RenderTarget> {
        panic!("not used by texture cache smoke test")
    }
}

#[allow(dead_code)]
fn _check_signatures(c: &mut ImguiTextureCache, com_id: i64) {
    let _: Option<TextureId> = c.resolve(com_id);
}

#[test]
fn resolve_is_idempotent_after_upload() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let mut cache = ImguiTextureCache::new(factory.clone());
    let texture = ScriptTexture::create(1, 1, vec![255, 0, 0, 255], 0);

    let first = cache.upload(42, texture.clone()).expect("first upload");
    let second = cache.upload(42, texture).expect("cached upload");

    assert_eq!(first.id(), second.id());
    assert_eq!(Some(first.id()), cache.resolve(42).map(|id| id.id()));
    assert_eq!(factory.uploads.get(), 1);
}

#[test]
fn host_text_and_buttons_draw_cjk_without_baking_it() {
    use imgui::{Condition, DrawCmd, FontConfig, FontSource, sys};
    use radiance::radiance::UiManager;
    use radiance_scripting::services::ui_host::UiManagerImmediateExt;

    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let manager = UiManager::new_headless();
    manager.set_texture_resolver(Rc::new(RefCell::new(ImguiTextureCache::new(
        factory.clone(),
    ))));
    let context = manager.imgui_context();
    {
        let mut ctx = context.context_mut();
        ctx.io_mut().display_size = [360., 300.];
        ctx.fonts().clear();
        for size_pixels in [14., 22.] {
            ctx.fonts().add_font(&[FontSource::DefaultFontData {
                config: Some(FontConfig {
                    size_pixels,
                    ..FontConfig::default()
                }),
            }]);
        }
        ctx.fonts().build_alpha8_texture();
        ctx.fonts().tex_id = TextureId::new(1);
    }
    context.enable_cached_text(factory);

    let _frame = manager.update(1. / 60., |ui| {
        manager
            .with_ui_host(|host| {
                host.text_at(40., 50., 1., 0., 0., 1., "永");
                host.text_at_small(90., 100., 0., 1., 0., 1., "永");
                host.text_at_small(140., 150., 0., 0., 1., 1., "A");
            })
            .unwrap();
        ui.window("host glyphs")
            .position([0., 0.], Condition::Always)
            .size([340., 280.], Condition::Always)
            .title_bar(false)
            .build(|| {
                assert!(unsafe {
                    sys::ImFont_FindGlyphNoFallback(sys::igGetFont(), '永' as u32).is_null()
                });
                manager
                    .with_ui_host(|host| {
                        let font_size = ui.current_font_size();
                        let expected_size = context
                            .measure_cached_text(ui.current_font().id(), font_size, 0., "永国")
                            .expect("cached text measurement");
                        assert!((host.calc_text_size_x("永国") - expected_size[0]).abs() < 0.01);
                        assert!((host.calc_text_size_y("永国") - expected_size[1]).abs() < 0.01);
                        let wrap_at = ui.cursor_pos()[0] + font_size + 1.;
                        {
                            let _wrap = ui.push_text_wrap_pos_with_pos(wrap_at);
                            host.text("永国");
                            assert_eq!(ui.item_rect_size()[1], font_size * 2.);
                        }
                        host.text_with_font(1, "永");
                        assert_eq!(ui.item_rect_size()[1], 22.);
                        assert_eq!(ui.current_font_size(), font_size);

                        host.button("永##confirm", 110., 30.);
                        assert_eq!(ui.item_rect_size(), [110., 30.]);
                        assert_eq!(unsafe { sys::igGetItemID() }, unsafe {
                            sys::igGetID_Str(c"永##confirm".as_ptr())
                        });
                        let expected_width = (ui.content_region_avail()[0] - 20.).max(4.);
                        assert!(!host.button_enabled("国###cancel", -20., 0., false));
                        assert_eq!(ui.item_rect_size(), [expected_width, ui.frame_height()],);
                        assert_eq!(unsafe { sys::igGetItemID() }, unsafe {
                            sys::igGetID_Str(c"永###cancel".as_ptr())
                        });
                        host.text("ASCII");
                    })
                    .unwrap();
            });
    });
    let mut ctx = context.context_mut();
    let draw = ctx.render();
    let background = draw.draw_lists().next().unwrap();
    let positioned: Vec<_> = background
        .commands()
        .filter_map(|cmd| match cmd {
            DrawCmd::Elements { count, cmd_params } => Some((cmd_params.texture_id.id(), count)),
            _ => None,
        })
        .collect();
    assert_eq!(positioned, [(100, 18)]);
    let vertices = background.vtx_buffer();
    assert_eq!(vertices[0].col, [255, 0, 0, 255]);
    assert_eq!(vertices[4].col, [0, 255, 0, 255]);
    assert_eq!(vertices[8].col, [0, 0, 255, 255]);
    assert_eq!(
        std::array::from_fn::<_, 2, _>(|axis| vertices[4].pos[axis] - vertices[0].pos[axis]),
        [50., 50.],
    );

    let mut alphas = Vec::new();
    for list in draw.draw_lists().skip(1) {
        for cmd in list.commands() {
            if let DrawCmd::Elements { count, cmd_params } = cmd
                && cmd_params.texture_id == TextureId::new(100)
            {
                let offsets = list.idx_buffer()[cmd_params.idx_offset..][..count].chunks_exact(6);
                alphas.extend(offsets.map(|quad| {
                    list.vtx_buffer()[cmd_params.vtx_offset + usize::from(quad[0])].col[3]
                }));
            }
        }
    }
    assert_eq!(
        alphas.len(),
        10,
        "CJK and ASCII labels should use the same glyph cache"
    );
    assert_eq!(&alphas[..4], &[255; 4]);
    assert!(
        alphas[4] > 0 && alphas[4] < 255,
        "disabled label must be dimmed"
    );
    assert_eq!(&alphas[5..], &[255; 5]);
}

#[test]
fn checked_target_resize_preserves_old_mapping_on_failure_and_updates_it_on_success() {
    struct Target(u32);
    impl RenderTarget for Target {
        fn extent(&self) -> (u32, u32) {
            (self.0, 1)
        }
        fn imgui_texture_id(&self) -> u64 {
            u64::from(self.0)
        }
        fn resize(&mut self, _: u32, _: u32) {
            panic!("the script must use checked resize")
        }
        fn try_resize(&mut self, width: u32, height: u32) -> Result<(), RenderTargetError> {
            if width > 10 {
                return Err(RenderTargetError::InvalidExtent { width, height });
            }
            self.0 = width;
            Ok(())
        }
    }

    let mut cache = ImguiTextureCache::new(Rc::new(MockFactory {
        uploads: Cell::new(0),
    }));
    let registrar = RenderTargetRegistrar::new(&cache);
    let (target, _) = registrar.register(Box::new(Target(2)));
    let id = i64::from(target.texture_id());
    assert_eq!(cache.resolve(id), Some(TextureId::new(2)));
    target.resize(11, 1);
    assert_eq!(target.width(), 2);
    assert_eq!(cache.resolve(id), Some(TextureId::new(2)));
    target.resize(3, 1);
    assert_eq!(i64::from(target.texture_id()), id);
    assert_eq!(cache.resolve(id), Some(TextureId::new(3)));
}

#[test]
fn deferred_sprites_upload_while_cache_borrowed_and_release_after_last_owner() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let cache = std::cell::RefCell::new(ImguiTextureCache::new(factory.clone()));
    let uploader = SpriteUploader::new(&cache.borrow());
    let mut frame = cache.borrow_mut();
    assert!(uploader.upload(vec![], u32::MAX, u32::MAX).is_none());
    assert!(uploader.upload(vec![], 0, 1).is_none());
    assert!(uploader.upload(vec![0; 3], 1, 1).is_none());
    let sprite = uploader.upload(vec![255; 4], 1, 1).unwrap();
    let owner = sprite.clone();
    let id = i64::from(sprite.com_id());
    let discarded = uploader.upload(vec![128; 4], 1, 1).unwrap();
    let discarded_id = i64::from(discarded.com_id());
    drop(discarded);
    assert_eq!(
        factory.uploads.get(),
        0,
        "uploading must not reborrow the cache"
    );
    assert!(frame.resolve(id).is_some());
    assert_eq!(factory.uploads.get(), 2);
    drop(sprite);
    for _ in 0..3 {
        frame.advance_frame();
    }
    assert!(
        frame.resolve(id).is_some(),
        "a cloned sprite owns its pixels"
    );
    assert!(
        frame.resolve(discarded_id).is_none(),
        "drop before upload must not leak"
    );
    drop(owner);
    assert!(frame.resolve(id).is_some());
    frame.advance_frame();
    frame.advance_frame();
    assert!(frame.resolve(id).is_some());
    frame.advance_frame();
    assert!(frame.resolve(id).is_none());
}

// --- Frame-gated deletion queue --------------------------------------
// DELETION_GRACE_FRAMES is 3 in the cache; these tests assert a
// forgotten texture survives exactly that many `advance_frame` ticks
// before its cache entry is evicted, so a mid-frame drop never frees a
// texture an in-flight frame still references.

#[test]
fn forgotten_texture_survives_grace_frames_then_evicts() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let mut cache = ImguiTextureCache::new(factory.clone());
    let texture = ScriptTexture::create(1, 1, vec![255, 0, 0, 255], 0);
    cache.upload(7, texture).expect("upload");

    // Simulate a handle Drop pushing the com_id onto the sink mid-frame.
    cache.pending_forgets_sink().borrow_mut().push(7);

    // Same-frame resolve still sees it (drains sink -> deletion queue,
    // stamped GRACE frames out; nothing matured yet).
    assert!(cache.resolve(7).is_some(), "alive same frame as forget");

    // GRACE = 3: survives ticks 1 and 2, evicted on tick 3.
    cache.advance_frame();
    assert!(cache.resolve(7).is_some(), "alive after 1 frame");
    cache.advance_frame();
    assert!(cache.resolve(7).is_some(), "alive after 2 frames");
    cache.advance_frame();
    assert!(cache.resolve(7).is_none(), "evicted after 3 frames");
}

#[test]
fn advance_frame_without_forgets_is_noop() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let mut cache = ImguiTextureCache::new(factory.clone());
    let texture = ScriptTexture::create(1, 1, vec![255, 0, 0, 255], 0);
    cache.upload(3, texture).expect("upload");

    for _ in 0..10 {
        cache.advance_frame();
    }
    assert!(
        cache.resolve(3).is_some(),
        "a live texture is never evicted without a forget"
    );
}

#[test]
fn forget_queued_just_before_tick_still_honors_full_grace() {
    let factory = Rc::new(MockFactory {
        uploads: Cell::new(0),
    });
    let mut cache = ImguiTextureCache::new(factory.clone());
    let texture = ScriptTexture::create(1, 1, vec![255, 0, 0, 255], 0);
    cache.upload(9, texture).expect("upload");

    // Advance a few frames first so the counter isn't zero, then forget.
    cache.advance_frame();
    cache.advance_frame();
    cache.pending_forgets_sink().borrow_mut().push(9);
    // Observe the forget now so its grace is stamped from the current
    // frame (grace is measured from when the forget is processed).
    assert!(cache.resolve(9).is_some(), "alive same frame as forget");

    cache.advance_frame(); // grace 1
    assert!(cache.resolve(9).is_some());
    cache.advance_frame(); // grace 2
    assert!(cache.resolve(9).is_some());
    cache.advance_frame(); // grace 3 -> evicted
    assert!(cache.resolve(9).is_none());
}
