use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IAnimatedMeshComponentExt, IComponent, IEntity, IEntityExt, IScene,
        IStaticMeshComponent,
    },
    components::mesh::StaticMeshComponent,
    math::Vec3,
    rendering::{RenderTarget, RenderingEngine, TextureStore},
    scene::{CoreEntity, CoreScene, ISceneExt},
};
use radiance_scripting::{
    comdef::services::IRenderTarget,
    services::{render_target::ScriptedRenderTarget, texture_cache::ImguiTextureCache},
};

use super::{asset_manager::AssetManager, loaders::pol::create_menu_preview};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    Item { id: i32, equipment: bool },
    StatusTitle(u32),
    Page(i32),
    Handbook(i32),
    HandbookTurn(i32),
    JusticeBook(BookClip),
}

// PAL3Aunpacked.exe 0x49e774..0x49e7ae: SetOrthosize(80.0), SetOriginPt(33, 103, 0).
const STATUS_TITLE_FRAMING: (f32, f32, f32) = (80., 33., 103.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BookClip {
    Cover,
    Opening,
    Previous,
    Next,
}

impl BookClip {
    fn asset(self) -> &'static str {
        match self {
            Self::Cover | Self::Opening => "close",
            Self::Previous => "pgup",
            Self::Next => "pgdw",
        }
    }

    fn path(self) -> String {
        format!(
            "/basedata/basedata/UI/SubGame/JusticeBook/CVD/{}.CVD",
            self.asset()
        )
    }
}

struct ActivePreview {
    scene: ComRc<IScene>,
    entity: ComRc<IEntity>,
    texture: ComRc<IRenderTarget>,
    target: Rc<RefCell<Box<dyn RenderTarget>>>,
}

impl Drop for ActivePreview {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

pub(crate) struct MenuPreview {
    assets: Rc<AssetManager>,
    cache: Rc<RefCell<ImguiTextureCache>>,
    requested: Cell<Option<Selection>>,
    selected: Option<Selection>,
    active: Option<ActivePreview>,
    requested_turn: Cell<Option<i32>>,
    book_turn: Option<ActivePreview>,
    book_turn_direction: Option<i32>,
    requested_book_clip: Cell<Option<BookClip>>,
    playing_book_clip: Option<BookClip>,
    angle: f32,
    last_frame: Instant,
    sword_image: Option<(u64, image::RgbaImage)>,
    sword_applied: u64,
}

impl MenuPreview {
    pub fn new(assets: Rc<AssetManager>, cache: Rc<RefCell<ImguiTextureCache>>) -> Self {
        Self {
            assets,
            cache,
            requested: Cell::new(None),
            selected: None,
            active: None,
            requested_turn: Cell::new(None),
            book_turn: None,
            book_turn_direction: None,
            requested_book_clip: Cell::new(None),
            playing_book_clip: None,
            angle: 0.,
            last_frame: Instant::now(),
            sword_image: None,
            sword_applied: 0,
        }
    }

    pub fn request(&self, id: i32, equipment: bool) -> i32 {
        self.request_selection(Selection::Item { id, equipment })
    }

    pub fn request_page(&self, page: i32) -> i32 {
        if !matches!(page, 4..=6) {
            return 0;
        }
        self.request_selection(Selection::Page(page))
    }

    pub fn request_status_title(&self, id: u32) -> i32 {
        if id == 0 {
            return 0;
        }
        self.request_selection(Selection::StatusTitle(id))
    }

    pub fn request_handbook(&self, id: i32) -> i32 {
        self.request_selection(Selection::Handbook(id))
    }

    pub fn request_handbook_turn(&self, direction: i32) -> i32 {
        if direction == -1 || direction == 1 {
            self.requested_turn.set(Some(direction));
            return 0;
        }
        if self.book_turn.is_none() && self.requested_turn.get().is_none() {
            self.requested_turn.set(Some(0));
        }
        self.book_turn
            .as_ref()
            .map_or(0, |preview| preview.texture.texture_id())
    }

    pub(crate) fn request_justice_book_clip(&self, clip: BookClip) {
        self.requested_book_clip.set(Some(clip));
    }

    pub(crate) fn justice_book_frame(&self) -> (i32, bool) {
        (
            self.book_turn
                .as_ref()
                .map_or(0, |preview| preview.texture.texture_id()),
            self.requested_book_clip
                .get()
                .is_some_and(|clip| clip != BookClip::Cover)
                || self.playing_book_clip.is_some(),
        )
    }

    pub fn set_sword_texture(&mut self, image: &image::RgbaImage, revision: u64) {
        if self
            .sword_image
            .as_ref()
            .is_some_and(|(old, _)| *old == revision)
        {
            return;
        }
        self.sword_image = Some((revision, image.clone()));
    }

    fn apply_sword_texture(&mut self) {
        if self.selected != Some(Selection::Page(5)) {
            return;
        }
        let Some((revision, image)) = &self.sword_image else {
            return;
        };
        if self.sword_applied == *revision {
            return;
        }
        let Some(preview) = &self.active else {
            return;
        };
        if !apply_sword_texture_to_entity(&preview.entity, image) {
            return;
        }
        self.sword_applied = *revision;
    }

    fn request_selection(&self, selection: Selection) -> i32 {
        self.requested.set(Some(selection));
        if self.selected == Some(selection) {
            self.active.as_ref().map_or(0, |p| p.texture.texture_id())
        } else {
            0
        }
    }

    pub fn render(&mut self, open: bool, justice_book: bool, engine: &mut dyn RenderingEngine) {
        // UI requests arrive while its texture cache is borrowed; prepare only
        // in the host's next pre-update, before entering another UI frame.
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let selection = self.requested.take().filter(|_| open);
        let turn = self.requested_turn.take().filter(|_| open);
        if self.assets.game() == crate::GameType::PAL3A {
            self.render_justice_book(justice_book, dt, engine);
        } else if !open {
            self.book_turn = None;
            self.book_turn_direction = None;
        } else if let Some(direction) = turn {
            if direction != 0 || self.book_turn.is_none() {
                self.book_turn = self.prepare(Selection::HandbookTurn(direction));
                self.book_turn_direction = Some(direction);
            }
        }
        if self.assets.game() != crate::GameType::PAL3A
            && let Some(turn) = &mut self.book_turn
        {
            let moving = matches!(self.book_turn_direction, Some(-1 | 1));
            turn.scene.update(if moving { dt } else { 0. });
            engine.render_scene_to_target(turn.scene.clone(), &mut **turn.target.borrow_mut());
        }
        if selection != self.selected {
            self.active = None;
            self.selected = selection;
            self.sword_applied = 0;
            if let Some(selection) = selection {
                self.active = self.prepare(selection);
            }
        }
        self.apply_sword_texture();
        let Some(preview) = &mut self.active else {
            return;
        };
        // PAL3unpacked.exe 0x4390e2 / 0x439b0e: 98 degrees per second.
        if matches!(self.selected, Some(Selection::Item { .. })) {
            self.angle = (self.angle + dt * 98.).rem_euclid(360.);
            preview
                .entity
                .transform()
                .borrow_mut()
                .clear_rotation()
                .rotate_axis_angle(&Vec3::new(0., 1., 0.), self.angle.to_radians());
        }
        preview
            .scene
            .update(if matches!(self.selected, Some(Selection::Handbook(_))) {
                dt
            } else {
                0.
            });
        engine.render_scene_to_target(preview.scene.clone(), &mut **preview.target.borrow_mut());
    }

    fn render_justice_book(&mut self, open: bool, dt: f32, engine: &mut dyn RenderingEngine) {
        use super::scene::cvd_entity::{
            animation_duration, animation_finished, set_animation_time, start_once,
        };
        let request = self.requested_book_clip.take();
        if !open {
            self.book_turn = None;
            self.playing_book_clip = None;
            return;
        }
        if let Some(clip) = request {
            if clip != BookClip::Opening || self.book_turn.is_none() {
                self.book_turn = self.prepare(Selection::JusticeBook(clip));
            }
            self.playing_book_clip = None;
            if let Some(preview) = &self.book_turn {
                if clip == BookClip::Cover {
                    set_animation_time(&preview.entity, 0.);
                } else {
                    start_once(&preview.entity);
                    self.playing_book_clip = Some(clip);
                }
            }
        }
        if let Some(preview) = &mut self.book_turn {
            if let Some(clip) = self.playing_book_clip {
                preview
                    .scene
                    .update(if request.is_some() { 0. } else { dt });
                if animation_finished(&preview.entity) {
                    self.playing_book_clip = None;
                    let pose = if clip == BookClip::Opening {
                        animation_duration(&preview.entity)
                    } else {
                        0.
                    };
                    set_animation_time(&preview.entity, pose);
                }
            }
            engine
                .render_scene_to_target(preview.scene.clone(), &mut **preview.target.borrow_mut());
        }
    }

    fn prepare(&self, selection: Selection) -> Option<ActivePreview> {
        let (entity, (size, x, y)) = match selection {
            Selection::Item { id, equipment } => {
                let data = self.assets.stats_data();
                let item = data.item(id as u32)?;
                let (model, texture) = item_paths(item)?;
                let entity = match create_menu_preview(
                    &self.assets.component_factory(),
                    self.assets.texture_source(),
                    &model,
                    Some(&texture),
                ) {
                    Ok(entity) => entity,
                    Err(error) => {
                        log::warn!("Cannot preview PAL3 item {id}: {error}");
                        return None;
                    }
                };
                (entity, framing(item, equipment))
            }
            Selection::StatusTitle(id) => {
                let data = self.assets.stats_data();
                let item = data.item(id)?;
                let (model, texture) = item_paths(item)?;
                let entity = match create_menu_preview(
                    &self.assets.component_factory(),
                    self.assets.texture_source(),
                    &model,
                    Some(&texture),
                ) {
                    Ok(entity) => entity,
                    Err(error) => {
                        log::warn!("Cannot preview PAL3A status title {id}: {error}");
                        return None;
                    }
                };
                (entity, STATUS_TITLE_FRAMING)
            }
            Selection::Page(page) => {
                use mini_fs::StoreExt;
                let root = "/basedata/basedata/ui/GameMainUI/";
                let (path, framing) = if page == 4 {
                    (format!("{root}Lineup/wl.pol"), (0., 0., 0.))
                } else if page == 5 {
                    (format!("{root}SWORD/Data/Sword.pol"), (100., 392., 400.))
                } else {
                    (
                        format!("{root}JusticeBook/CVD/close.CVD"),
                        (126., 566., 298.),
                    )
                };
                let entity = if page != 6 {
                    create_menu_preview(
                        &self.assets.component_factory(),
                        self.assets.texture_source(),
                        &path,
                        None,
                    )
                    .ok()?
                } else {
                    let file = self.assets.vfs().open(&path).ok()?;
                    super::scene::create_cvd_entity_from_open_file(
                        self.assets.component_factory(),
                        self.assets.texture_source(),
                        std::path::Path::new(&path),
                        file,
                        path.clone(),
                        true,
                    )
                    .unwrap()
                };
                (entity, framing)
            }
            Selection::Handbook(id) => {
                let data = self.assets.stats_data();
                let role = data.combat_role(u32::try_from(id).ok()?)?;
                if role.model.is_empty() {
                    return None;
                }
                let entity = handbook_entity(&self.assets, &role.model, id)?;
                let scale = if self.assets.game() == crate::GameType::PAL3 {
                    220.
                } else {
                    handbook_scale(role.kind, id)
                };
                (entity, (scale, 228., 368.))
            }
            Selection::HandbookTurn(direction) => {
                use mini_fs::StoreExt;
                let name = handbook_turn_name(direction);
                let path = format!("/basedata/basedata/ui/GameMainUI/JusticeBook/CVD/{name}.CVD");
                let file = self
                    .assets
                    .vfs()
                    .open(&path)
                    .map_err(|error| log::warn!("Cannot open PAL3 handbook {name}: {error}"))
                    .ok()?;
                let entity = super::scene::create_cvd_entity_from_open_file(
                    self.assets.component_factory(),
                    self.assets.texture_source(),
                    std::path::Path::new(&path),
                    file,
                    path.clone(),
                    true,
                )
                .map_err(|error| log::warn!("Cannot load PAL3 handbook {name}: {error}"))
                .ok()?;
                if direction != 0 {
                    super::scene::cvd_entity::start_once(&entity);
                }
                (entity, (126., 566., 298.))
            }
            Selection::JusticeBook(clip) => {
                let entity = load_justice_book_clip(&self.assets, clip)
                    .map_err(|error| {
                        log::warn!("Cannot load PAL3A JusticeBook {}: {error}", clip.asset())
                    })
                    .ok()?;
                (entity, (126., 576., 298.))
            }
        };
        let scene = CoreScene::create();
        if matches!(
            selection,
            Selection::Page(_)
                | Selection::Handbook(_)
                | Selection::HandbookTurn(_)
                | Selection::JusticeBook(_)
        ) {
            scene.set_lighting(radiance::scene::SceneLighting::new([1.; 3], Vec::new()));
        }
        scene.add_entity(entity.clone());
        scene.load();
        {
            let mut camera = scene.camera_mut();
            camera.set_aspect(800. / 600.);
            if selection == Selection::Page(4) {
                // Native 0x48322a / 0x483b65: orbit pitch -38, eye distance 400, FOV 50.
                let pitch = 38_f32.to_radians();
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(-30., 30., 0.));
                camera.set_fov43(50_f32.to_radians());
                camera
                    .transform_mut()
                    .set_position(&Vec3::new(0., 50. + 400. * pitch.sin(), 400. * pitch.cos()))
                    .look_at(&Vec3::new(0., 50., 0.))
                    .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 3.2_f32.to_radians());
            } else {
                camera.set_orthographic(size * 1.5);
                // Native 0x439930: screen anchor -> orthographic look-at.
                let x = -(x * 2. / 800. - 1.) * size;
                let y = -(1. - y * 2. / 600.) * size;
                let lift = if matches!(
                    selection,
                    Selection::JusticeBook(_) | Selection::StatusTitle(_)
                ) {
                    0.
                } else {
                    600.
                };
                camera
                    .transform_mut()
                    .set_position(&Vec3::new(x, y + lift, 1600.))
                    .look_at(&Vec3::new(x, y, 0.));
            }
        }
        let mut target = self
            .assets
            .component_factory()
            .create_render_target(800, 600);
        target.set_clear_color([0., 0., 0., 0.]);
        let (texture, target) = ScriptedRenderTarget::create(target, self.cache.clone());
        Some(ActivePreview {
            scene,
            entity,
            texture,
            target,
        })
    }
}

fn load_justice_book_clip(assets: &AssetManager, clip: BookClip) -> anyhow::Result<ComRc<IEntity>> {
    use mini_fs::StoreExt;
    let path = clip.path();
    super::scene::create_cvd_entity_from_open_file(
        assets.component_factory(),
        assets.texture_source(),
        std::path::Path::new(&path),
        assets.vfs().open(&path)?,
        path.clone(),
        true,
    )
}

fn apply_sword_texture_to_entity(entity: &ComRc<IEntity>, image: &image::RgbaImage) -> bool {
    let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) else {
        return false;
    };
    let mesh = component.inner::<StaticMeshComponent>();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = format!(
        "pal3-sword-j131-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let texture = TextureStore::get_or_update_straight(&name, || Some(image.clone()));
    for index in 0..mesh.geometry_count() {
        let material = mesh.get_geometries()[index].material.clone();
        if !material.textures().is_empty() {
            mesh.replace_material(index, material.with_texture(0, texture.clone()));
        }
    }
    component.on_loading();
    true
}

fn handbook_turn_name(direction: i32) -> &'static str {
    match direction {
        -1 => "pgup",
        1 => "pgdw",
        _ => "close",
    }
}

fn handbook_scale(kind: u8, id: i32) -> f32 {
    match kind {
        6 if id == 7409 => 340.,
        6 => 220.,
        4 if matches!(id, 7361 | 720) => 260.,
        4 if id == 7730 => 220.,
        3 if matches!(id, 713 | 723) => 260.,
        3 if matches!(id, 716 | 706) => 450.,
        2 | 5 if matches!(id, 7707 | 722 | 719 | 7370 | 709 | 702) => 220.,
        2 | 5 if matches!(id, 7345 | 7412 | 705) => 300.,
        _ => 180.,
    }
}

fn handbook_entity(assets: &Rc<AssetManager>, model: &str, id: i32) -> Option<ComRc<IEntity>> {
    let entity = CoreEntity::create(format!("Handbook {id}"), true);
    let (_, animation) = assets.load_role_anim_first(entity.clone(), model, &["z1", "c01"])?;
    animation.set_loop_playback(true);
    animation.play(true);
    entity.add_component(
        IAnimatedMeshComponent::uuid(),
        animation.query_interface::<IComponent>()?,
    );
    Some(entity)
}

fn item_paths(item: &ItemDefinition) -> Option<(String, String)> {
    if item.model.is_empty() || item.model.eq_ignore_ascii_case("NONE") {
        return None;
    }
    let folder = format!("/basedata/basedata/Item/{}", item.model);
    Some((
        format!("{folder}/{}.pol", item.model),
        format!("{folder}/{}{}.tga", item.model, item.image),
    ))
}

fn framing(item: &ItemDefinition, equipment: bool) -> (f32, f32, f32) {
    // Native inventory 0x48e487; equipment selection 0x4a0e70.
    if !equipment {
        (160., 110., 268.)
    } else if item.category == 11 {
        (228., 128., 262.)
    } else if item.category == 6 {
        (200., 128., 258.)
    } else if item.id == 6421 {
        (160., 128., 276.)
    } else {
        (160., 128., 258.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handbook_turn_names_match_native_previous_and_next_buttons() {
        assert_eq!(handbook_turn_name(-1), "pgup");
        assert_eq!(handbook_turn_name(1), "pgdw");
        assert_eq!(handbook_turn_name(0), "close");
    }

    #[test]
    fn handbook_turn_requests_are_one_shot_and_polling_does_not_replace_them() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(false)),
            crate::GameType::PAL3,
        ));
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            super::super::scene::alpha_test_factory(),
        )));
        let preview = MenuPreview::new(assets, cache);
        assert_eq!(preview.request_handbook_turn(-1), 0);
        assert_eq!(preview.request_handbook_turn(0), 0);
        assert_eq!(preview.requested_turn.take(), Some(-1));
        assert_eq!(preview.request_handbook_turn(1), 0);
        assert_eq!(preview.requested_turn.take(), Some(1));
        assert_eq!(preview.requested_turn.get(), None);
    }

    #[test]
    fn status_title_preview_ignores_zero_and_selects_earned_title_item() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(false)),
            crate::GameType::PAL3A,
        ));
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            super::super::scene::alpha_test_factory(),
        )));
        let preview = MenuPreview::new(assets, cache);
        assert_eq!(preview.request_status_title(0), 0);
        assert_eq!(preview.requested.get(), None);
        assert_eq!(preview.request_status_title(6626), 0);
        assert_eq!(preview.requested.get(), Some(Selection::StatusTitle(6626)));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_status_title_medals_resolve_and_load() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3A,
        ));
        let data = assets.stats_data();
        for id in 6601..=6638 {
            let item = data
                .item(id)
                .unwrap_or_else(|| panic!("missing PAL3A title item {id}"));
            let (model, texture) = item_paths(item)
                .unwrap_or_else(|| panic!("PAL3A title item {id} has no model path"));
            create_menu_preview(
                &assets.component_factory(),
                assets.texture_source(),
                &model,
                Some(&texture),
            )
            .unwrap_or_else(|error| panic!("cannot load PAL3A title item {id} ({model}): {error}"));
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_sword_j131_texture_binds_to_native_model() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let entity = create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            "/basedata/basedata/ui/GameMainUI/SWORD/Data/Sword.pol",
            None,
        )
        .unwrap();
        let image = image::RgbaImage::from_pixel(512, 256, image::Rgba([1, 2, 3, 255]));
        assert!(apply_sword_texture_to_entity(&entity, &image));
        let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
        let mesh = component.inner::<StaticMeshComponent>();
        assert!(mesh.get_geometries().iter().any(|geometry| {
            geometry
                .material
                .textures()
                .first()
                .is_some_and(|texture| texture.name().starts_with("pal3-sword-j131-"))
        }));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_handbook_page_turn_cvds_play_once() {
        use mini_fs::StoreExt;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        ));
        for direction in [-1, 1] {
            let path = format!(
                "/basedata/basedata/ui/GameMainUI/JusticeBook/CVD/{}.CVD",
                handbook_turn_name(direction)
            );
            let file = assets.vfs().open(&path).unwrap();
            let entity = super::super::scene::create_cvd_entity_from_open_file(
                assets.component_factory(),
                assets.texture_source(),
                std::path::Path::new(&path),
                file,
                path.clone(),
                true,
            )
            .unwrap();
            let scene = CoreScene::create();
            scene.add_entity(entity.clone());
            scene.load();
            let duration = super::super::scene::cvd_entity::animation_duration(&entity);
            assert!(duration > 0.);
            super::super::scene::cvd_entity::start_once(&entity);
            assert!(!super::super::scene::cvd_entity::animation_finished(
                &entity
            ));
            scene.update(duration + 1.);
            assert!(super::super::scene::cvd_entity::animation_finished(&entity));
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_justice_book_cover_and_page_clips_have_playable_tracks() {
        use super::super::scene::cvd_entity::{
            animation_duration, animation_finished, set_animation_time, start_once,
        };
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3A,
        );
        for clip in [BookClip::Opening, BookClip::Previous, BookClip::Next] {
            let entity = load_justice_book_clip(&assets, clip).unwrap();
            let scene = CoreScene::create();
            scene.add_entity(entity.clone());
            scene.load();
            let duration = animation_duration(&entity);
            assert!(duration.is_finite() && duration > 0., "{}", clip.asset());
            set_animation_time(&entity, 0.);
            scene.update(duration);
            assert!(
                !animation_finished(&entity),
                "the cover pose must stay pinned"
            );
            start_once(&entity);
            scene.update(duration * 0.75);
            assert!(!animation_finished(&entity));
            scene.update(duration * 0.26);
            assert!(animation_finished(&entity));
            scene.unload();
        }
        assert!(assets.load_snd_data("wa016").is_ok());
    }

    #[test]
    fn handbook_model_scale_matches_native_role_exceptions() {
        assert_eq!(handbook_scale(1, 710), 180.);
        assert_eq!(handbook_scale(6, 7409), 340.);
        assert_eq!(handbook_scale(4, 720), 260.);
        assert_eq!(handbook_scale(3, 706), 450.);
        assert_eq!(handbook_scale(2, 705), 300.);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_handbook_model_loads_native_z1() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3A,
        ));
        let data = assets.stats_data();
        let role = data.combat_role(701).unwrap();
        let entity = handbook_entity(&assets, &role.model, 701).unwrap();
        assert!(
            entity
                .get_component(IAnimatedMeshComponent::uuid())
                .is_some()
        );
    }

    #[test]
    fn item_preview_uses_model_plus_texture_suffix_and_native_framing() {
        let mut item = ItemDefinition {
            id: 80010,
            model: "MB".into(),
            image: "6".into(),
            category: 6,
            ..Default::default()
        };
        assert_eq!(
            item_paths(&item),
            Some((
                "/basedata/basedata/Item/MB/MB.pol".into(),
                "/basedata/basedata/Item/MB/MB6.tga".into()
            ))
        );
        assert_eq!(framing(&item, false), (160., 110., 268.));
        assert_eq!(framing(&item, true), (200., 128., 258.));
        item.category = 11;
        assert_eq!(framing(&item, true), (228., 128., 262.));
        item.category = 0;
        item.id = 6421;
        assert_eq!(framing(&item, true), (160., 128., 276.));
        item.id = 0;
        assert_eq!(framing(&item, true), (160., 128., 258.));
        item.model.clear();
        assert_eq!(item_paths(&item), None);
        item.model = "NONE".into();
        assert_eq!(item_paths(&item), None);
    }
}
