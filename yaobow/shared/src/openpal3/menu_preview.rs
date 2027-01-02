use radiance::platform_time::Instant;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IAnimatedMeshComponentExt, IComponent, IEntity, IEntityExt, IScene,
        IStaticMeshComponent,
    },
    components::mesh::StaticMeshComponent,
    math::{Transform, Vec3},
    rendering::{RenderTarget, RenderTargetError, RenderingEngine, TextureStore},
    scene::{CoreEntity, CoreScene, ISceneExt},
};
use radiance_scripting::{
    comdef::services::IRenderTarget,
    services::{
        render_target::{RenderTargetRegistrar, ScriptedRenderTarget},
        texture_cache::ImguiTextureCache,
    },
};

use crate::GameType;

use super::{
    asset_manager::AssetManager,
    combat::target_picking::PickRay,
    comdef::IRoleController,
    loaders::pol::create_menu_preview,
    scene::{RoleAnimationRepeatMode, RoleController},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    Item {
        id: i32,
        equipment: bool,
    },
    ShopItem {
        id: i32,
        selling: bool,
        equipment: bool,
    },
    StatusTitle(u32),
    Page(i32),
    Handbook(i32),
    HandbookTurn(i32),
    JusticeBook(BookClip),
}

impl Selection {
    fn shop_screen(self) -> Option<(bool, bool)> {
        match self {
            Self::ShopItem {
                selling, equipment, ..
            } => Some((selling, equipment)),
            _ => None,
        }
    }
}

// PAL3Aunpacked.exe 0x49e774..0x49e7ae: SetOrthosize(80.0), SetOriginPt(33, 103, 0).
const STATUS_TITLE_FRAMING: (f32, f32, f32) = (80., 33., 103.);

// Field Lineup, not PAL3A's Compose/Donate carousel.
// PAL3 0x483bc1/0x485980; PAL3A 0x481503/0x4833c5.
const LINEUP_STAGE_PATH: &str = "/basedata/basedata/ui/GameMainUI/Lineup/wl.pol";
const LINEUP_POINTER_PATH: &str = "/basedata/basedata/ui/GameMainUI/Lineup/pointer.cvd";
const LINEUP_POINTER_Y_OFFSET: f32 = 12.;
pub(super) const LINEUP_INITIAL_PITCH: f32 = -38.;
const LINEUP_STAGE_ORIGIN: [f32; 3] = [-30., 30., 0.];
// Native scene entries reverse saved slots 3 and 4.
pub(super) const LINEUP_MARKER_SCAN: [i32; 6] = [1, 2, 4, 3, 5, 6];
// Saved slot order, not scene entry order.
const LINEUP_SLOT_POSITIONS: [[f32; 3]; 6] = [
    [-30., 30., -56.],
    [25., 30., -18.],
    [-65., 30., 42.],
    [4., 30., 42.],
    [-80., 30., -20.],
    LINEUP_STAGE_ORIGIN,
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct FormationPreviewState {
    pub slots: [Option<u8>; 5],
    pub pitch: f32,
    pub(super) selected_role: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineupHit {
    Role(i32),
    EmptySlot(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineupPick {
    Role(i32),
    Markers([bool; 6]),
}

impl FormationPreviewState {
    fn presence_mask(self) -> [bool; 5] {
        self.slots.map(|slot| slot.is_some())
    }

    fn empty_slots(self) -> [bool; 6] {
        std::array::from_fn(|i| !self.slots.contains(&Some(i as u8 + 1)))
    }
}

fn formation_role_model(game: crate::GameType, role: usize) -> Option<&'static str> {
    match game {
        crate::GameType::PAL3A => ["101", "102", "103", "104", "105"].get(role).copied(),
        _ => ["101", "104", "105", "107", "102"].get(role).copied(),
    }
}

fn formation_reaction(game: crate::GameType, role: usize) -> &'static str {
    if game == crate::GameType::PAL3A {
        // Lineup's action indices 16, 28, 22, 9 and 48 in the shipped action table.
        ["j15", "j12", "j09", "c07", "z14"][role]
    } else {
        "j01"
    }
}

fn load_lineup_role(assets: &Rc<AssetManager>, role: usize) -> Option<ComRc<IEntity>> {
    let model = formation_role_model(assets.game(), role)?;
    let name = format!("menu_lineup_role_{role}");
    let entity = assets
        .load_role(model, "c01", name.clone(), true)
        .or_else(|| assets.load_role(model, "stand", name, true));
    let Some(entity) = entity else {
        log::warn!("Cannot load lineup role {role} (model {model})");
        return None;
    };
    // PAL3-family field roles start absent with no render component attached.
    if let Some(controller) = entity.get_component(IRoleController::uuid()) {
        controller.inner::<RoleController>().set_active(true);
    }
    Some(entity)
}

struct FormationScene {
    scene: ComRc<IScene>,
    stage: ComRc<IEntity>,
    stage_bounds: Option<(Vec3, Vec3)>,
    roles: [Option<ComRc<IEntity>>; 5],
    pointers: [Option<ComRc<IEntity>>; 6],
    selected_pointers: FormationSelectionPointers,
    game: crate::GameType,
    turn: FormationTurn,
    presence_mask: [bool; 5],
    texture: ComRc<IRenderTarget>,
    target: Rc<RefCell<Box<dyn RenderTarget>>>,
}

#[derive(Default)]
struct FormationTurn {
    selected_role: Option<i32>,
    orbit_yaw: f32,
    remaining: Option<f32>,
}

impl FormationTurn {
    fn advance(&mut self, game: GameType, state: FormationPreviewState, dt: f32) -> Option<usize> {
        let mut reaction = None;
        if self.selected_role != state.selected_role {
            self.selected_role = state.selected_role;
            if let Some(role) = state
                .selected_role
                .and_then(|role| usize::try_from(role).ok())
                && let Some(slot) = state.slots.get(role).copied().flatten()
                && let Some((position, _)) = Self::position(slot, self.orbit_yaw)
                && slot != 6
            {
                reaction = Some(role);
                if let Some(delta) = Self::target_delta(game, position) {
                    self.remaining = Some(delta);
                }
            }
        }
        if let Some(remaining) = self.remaining {
            if remaining == 0. {
                self.remaining = None;
            } else {
                let step = 90. * dt;
                let direction = remaining.signum();
                // Native clamping affects the progress counter, not the final pose step.
                self.orbit_yaw = (self.orbit_yaw + direction * step).rem_euclid(360.);
                self.remaining = Some(direction * (remaining.abs() - step).max(0.));
            }
        }
        reaction
    }

    fn target_delta(game: GameType, position: Vec3) -> Option<f32> {
        let [cx, _, cz] = LINEUP_STAGE_ORIGIN;
        let dx = f64::from(position.x - cx);
        let dz = f64::from(position.z - cz);
        let pal3a = game == GameType::PAL3A;
        let length = dx.hypot(dz) + if pal3a { f64::from(f32::EPSILON) } else { 0. };
        let normalized_x = (dx / length) as f32;
        let normalized_z = (dz / length) as f32;
        // Equivalent to the native angle to +Z after its single-precision normalization.
        let unsigned =
            f64::from(normalized_x.abs()).atan2(f64::from(normalized_z)) * 57.295_776_367_187_5;
        let angle = if position.x < cx {
            360. - unsigned
        } else {
            unsigned
        };
        // PAL3 stores the angle before the upper check; PAL3A compares it directly.
        let stored = f64::from(angle as f32);
        if angle < 1.5 || (if pal3a { angle } else { stored }) > 358.5 {
            return None;
        }
        let complement = (360. - if pal3a { angle } else { stored }) as f32;
        // Equality takes the non-right branch. Native orbit progress has the opposite
        // sign to our world yaw, so use the equivalent native stage angle here.
        Some(if position.x > cx {
            complement - 360.
        } else {
            complement
        })
    }

    fn position(slot: u8, yaw: f32) -> Option<(Vec3, f32)> {
        let &[x, y, z] = LINEUP_SLOT_POSITIONS.get(usize::from(slot.checked_sub(1)?))?;
        let [cx, _, cz] = LINEUP_STAGE_ORIGIN;
        let (dx, dz) = (x - cx, z - cz);
        let (sin, cos) = yaw.to_radians().sin_cos();
        let position = Vec3::new(cx + cos * dx + sin * dz, y, cz + cos * dz - sin * dx);
        let facing = if slot == 6 {
            90.
        } else {
            dx.atan2(dz).to_degrees() + yaw
        };
        Some((position, facing))
    }
}

struct FormationSelectionPointers([Option<ComRc<IEntity>>; 5]);

impl FormationSelectionPointers {
    fn sync(&self, selected: Option<(usize, Vec3)>) {
        for (index, pointer) in self.0.iter().enumerate() {
            let Some(pointer) = pointer else { continue };
            let position = selected
                .filter(|&(role, _)| role == index)
                .map(|(_, pos)| pos);
            pointer.set_visible(position.is_some());
            pointer.set_enabled(position.is_some());
            if let Some(position) = position {
                FormationScene::place_pointer(pointer, position);
            }
        }
    }
}

impl Drop for FormationScene {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

impl FormationScene {
    fn load(
        assets: &Rc<AssetManager>,
        registrar: &RenderTargetRegistrar,
        state: FormationPreviewState,
    ) -> Option<Self> {
        use mini_fs::StoreExt;
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
        scene.set_lighting(radiance::scene::SceneLighting::new([1.; 3], Vec::new()));

        let stage = match create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            LINEUP_STAGE_PATH,
            None,
        ) {
            Ok(stage) => stage,
            Err(error) => {
                log::warn!("Cannot load {:?} Formation stage: {error}", assets.game());
                return None;
            }
        };
        let stage_bounds = stage
            .get_component(IStaticMeshComponent::uuid())
            .and_then(|mesh| mesh.inner::<StaticMeshComponent>().model_bounds());
        let [x, y, z] = LINEUP_STAGE_ORIGIN;
        stage
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(x, y, z));
        stage.update_world_transform(&Transform::new());
        scene.add_entity(stage.clone());

        let mut roles: [Option<ComRc<IEntity>>; 5] = Default::default();
        for (idx, slot) in state.slots.iter().enumerate() {
            if slot.is_none() {
                continue;
            }
            if let Some(role_entity) = load_lineup_role(assets, idx) {
                scene.add_entity(role_entity.clone());
                roles[idx] = Some(role_entity);
            }
        }

        let load_pointer = |name: String| {
            let file = assets.vfs().open(LINEUP_POINTER_PATH)?;
            let pointer = super::scene::create_cvd_entity_from_open_file(
                assets.component_factory(),
                assets.texture_source(),
                std::path::Path::new(LINEUP_POINTER_PATH),
                file,
                name,
                true,
            )?;
            super::scene::cvd_entity::configure_looping_playback(&pointer);
            scene.add_entity(pointer.clone());
            Ok::<_, anyhow::Error>(pointer)
        };
        let pointer_or_warn = |name: String| match load_pointer(name.clone()) {
            Ok(pointer) => Some(pointer),
            Err(error) => {
                log::warn!("Cannot load {name}: {error}");
                None
            }
        };
        let pointers = std::array::from_fn(|i| {
            let pointer = pointer_or_warn(format!("menu_lineup_pointer_{i}"))?;
            let [x, y, z] = LINEUP_SLOT_POSITIONS[i];
            Self::place_pointer(&pointer, Vec3::new(x, y, z));
            Some(pointer)
        });
        let selected_pointers = FormationSelectionPointers(std::array::from_fn(|i| {
            roles[i].as_ref()?;
            pointer_or_warn(format!("menu_lineup_selected_pointer_{i}"))
        }));

        scene.load();
        Self::configure_camera(&mut scene.camera_mut());

        let mut target = allocate_menu_target(assets)?;
        target.set_clear_color([0., 0., 0., 0.]);
        let (texture, target) = registrar.register(target);

        let mut loaded = Self {
            scene,
            stage,
            stage_bounds,
            roles,
            pointers,
            selected_pointers,
            game: assets.game(),
            turn: FormationTurn::default(),
            presence_mask: state.presence_mask(),
            texture,
            target,
        };
        loaded.sync(state, 0.);
        Some(loaded)
    }

    fn configure_camera(camera: &mut radiance::scene::Camera) {
        let aspect = 800. / 600.;
        camera.set_aspect(aspect);
        // gbCamera's 50-degree field is horizontal, not vertical.
        camera.set_perspective_vertical_half_tan(25_f32.to_radians().tan() / aspect);
        camera.set_clip_planes(50., 6000.);
    }

    fn sync(&mut self, state: FormationPreviewState, dt: f32) {
        let pitch = -state.pitch.to_radians();
        self.scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0., 50. + 400. * pitch.sin(), 400. * pitch.cos()))
            .look_at(&Vec3::new(0., 50., 0.))
            .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 3.2_f32.to_radians());

        if let Some(index) = self.turn.advance(self.game, state, dt)
            && let Some(entity) = &self.roles[index]
            && let Some(controller) = entity.get_component(IRoleController::uuid())
        {
            let role = controller.inner::<RoleController>();
            let clip = formation_reaction(self.game, index);
            if role.active_animation_name() != clip
                && !role.try_play_anim(clip, RoleAnimationRepeatMode::Repeat(1))
            {
                log::warn!(
                    "Cannot play {:?} Formation selection reaction {clip}",
                    self.game
                );
            }
        }
        let yaw = self.turn.orbit_yaw;
        Self::place_model(&self.stage, Vec3::from(LINEUP_STAGE_ORIGIN), yaw);
        for (idx, entity) in self.roles.iter().enumerate() {
            let Some(role) = entity else { continue };
            let Some((position, facing)) =
                state.slots[idx].and_then(|slot| FormationTurn::position(slot, yaw))
            else {
                role.set_visible(false);
                continue;
            };
            role.set_visible(true);
            Self::place_model(role, position, facing);
        }

        for (index, (pointer, empty)) in self.pointers.iter().zip(state.empty_slots()).enumerate() {
            if let Some(pointer) = pointer {
                pointer.set_visible(empty);
                if let Some((mut position, facing)) = FormationTurn::position(index as u8 + 1, yaw)
                {
                    pointer.set_enabled(empty);
                    position.y += LINEUP_POINTER_Y_OFFSET;
                    Self::place_model(pointer, position, if index == 5 { 0. } else { facing });
                }
            }
        }
        let selected = state.selected_role.and_then(|id| {
            let index = usize::try_from(id).ok()?;
            let role = self
                .roles
                .get(index)?
                .as_ref()
                .filter(|role| role.visible())?;
            let (_, max) = Self::role_bounds(role)?;
            let mut pos = role.transform().borrow().position();
            pos.y += max.y;
            Some((index, pos))
        });
        self.selected_pointers.sync(selected);
    }

    fn place_pointer(pointer: &ComRc<IEntity>, mut position: Vec3) {
        position.y += LINEUP_POINTER_Y_OFFSET;
        Self::place_model(pointer, position, 0.);
    }

    fn place_model(entity: &ComRc<IEntity>, position: Vec3, facing: f32) {
        let mut pose = Transform::new();
        pose.set_position(&position)
            .rotate_axis_angle_local(&Vec3::UP, facing.to_radians());
        entity.transform().borrow_mut().set_matrix(*pose.matrix());
        entity.update_world_transform(&Transform::new());
    }

    fn turning(&self) -> bool {
        self.turn.remaining.is_some()
    }

    fn role_bounds(entity: &ComRc<IEntity>) -> Option<(Vec3, Vec3)> {
        let (min, max) = entity
            .get_component(IRoleController::uuid())?
            .inner::<RoleController>()
            .collision_bounds()?;
        // The Formation getter uses the MV3 file axes, not the renderer's flipped X/Z.
        Some((
            Vec3::new(-max.x, min.y, -max.z),
            Vec3::new(-min.x, max.y, -min.z),
        ))
    }

    fn hits_stage(&self, mouse: [f32; 2]) -> bool {
        if self.turning() {
            return false;
        }
        let Some((min, max)) = self.stage_bounds else {
            return false;
        };
        PickRay::from_screen(&self.scene.camera(), [800., 600.], mouse)
            .is_some_and(|ray| Self::hits_model_bounds(&ray, &self.stage, min, max))
    }

    fn hits_model_bounds(ray: &PickRay, entity: &ComRc<IEntity>, min: Vec3, max: Vec3) -> bool {
        // Retail adds the object's position to the model box. Facing lives on the draw stack.
        let mut pose = Transform::new();
        pose.set_position(&entity.transform().borrow().position());
        ray.hits_actor(min, max, pose.matrix())
    }

    fn hits_marker_bounds(ray: &PickRay, entity: &ComRc<IEntity>) -> bool {
        let Some(mut bounds) = super::scene::cvd_entity::current_model_box(entity) else {
            return false;
        };
        let position = entity.transform().borrow().position();
        for (axis, offset) in [position.x, position.y, position.z].into_iter().enumerate() {
            bounds.transform[axis][3] += offset;
        }
        ray.hits_oriented_box(&bounds.transform, bounds.size)
    }

    fn pick(
        camera: &radiance::scene::Camera,
        roles: &[Option<ComRc<IEntity>>; 5],
        pointers: &[Option<ComRc<IEntity>>; 6],
        mouse: [f32; 2],
    ) -> Option<LineupPick> {
        let ray = PickRay::from_screen(camera, [800., 600.], mouse)?;
        for (role, entity) in roles.iter().enumerate() {
            let Some(entity) = entity.as_ref().filter(|entity| entity.visible()) else {
                continue;
            };
            if Self::role_bounds(entity)
                .is_some_and(|(min, max)| Self::hits_model_bounds(&ray, entity, min, max))
            {
                return Some(LineupPick::Role(role as i32));
            }
        }
        // A move can expose the vacated marker before PAL3A reaches it in the scan.
        let markers = pointers.each_ref().map(|entity| {
            entity
                .as_ref()
                .is_some_and(|entity| Self::hits_marker_bounds(&ray, entity))
        });
        markers
            .contains(&true)
            .then_some(LineupPick::Markers(markers))
    }
}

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
    item_pitch: f32,
    ready: bool,
    failed: bool,
}

impl ActivePreview {
    fn texture_id(&self) -> i32 {
        if self.ready {
            self.texture.texture_id()
        } else {
            0
        }
    }

    fn render(&mut self, engine: &mut dyn RenderingEngine) {
        if self.failed {
            return;
        }
        match engine
            .try_render_scene_to_target(self.scene.clone(), self.target.borrow_mut().as_mut())
        {
            Ok(()) => self.ready = true,
            Err(RenderTargetError::SurfaceUnavailable) => {}
            Err(error) => {
                self.ready = false;
                self.failed = true;
                log::warn!("render PAL3 menu preview: {error}");
            }
        }
    }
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
    formation_registrar: RenderTargetRegistrar,
    formation_engine: Option<Weak<RefCell<dyn RenderingEngine>>>,
    formation_frame: Option<Option<i32>>,
    formation: Option<FormationScene>,
    requested_turn: Cell<Option<i32>>,
    book_turn: Option<ActivePreview>,
    book_turn_direction: Option<i32>,
    requested_book_clip: Cell<Option<BookClip>>,
    playing_book_clip: Option<BookClip>,
    angle: f32,
    shop_angle: f32,
    last_frame: Instant,
    sword_image: Option<(u64, image::RgbaImage)>,
    sword_applied: u64,
}

impl MenuPreview {
    pub fn new(
        assets: Rc<AssetManager>,
        cache: Rc<RefCell<ImguiTextureCache>>,
        formation_engine: Option<Weak<RefCell<dyn RenderingEngine>>>,
    ) -> Self {
        let formation_registrar = RenderTargetRegistrar::new(&cache.borrow());
        Self {
            assets,
            cache,
            requested: Cell::new(None),
            selected: None,
            active: None,
            formation_registrar,
            formation_engine,
            formation_frame: None,
            formation: None,
            requested_turn: Cell::new(None),
            book_turn: None,
            book_turn_direction: None,
            requested_book_clip: Cell::new(None),
            playing_book_clip: None,
            angle: 0.,
            shop_angle: 0.,
            last_frame: Instant::now(),
            sword_image: None,
            sword_applied: 0,
        }
    }

    pub fn request(&self, id: i32, equipment: bool) -> i32 {
        self.request_selection(Selection::Item { id, equipment })
    }

    pub(super) fn request_shop_item(&self, id: i32, selling: bool, equipment: bool) -> i32 {
        self.request_selection(Selection::ShopItem {
            id,
            selling,
            equipment,
        })
    }

    pub fn request_page(&self, page: i32) -> i32 {
        if !matches!(page, 4..=6) {
            return 0;
        }
        self.request_selection(Selection::Page(page))
    }

    pub(super) fn prepare_formation(&mut self, state: FormationPreviewState) {
        if self
            .formation_engine
            .as_ref()
            .and_then(Weak::upgrade)
            .is_none()
        {
            return;
        }
        if self.formation_frame.is_some() {
            return;
        }
        if self
            .formation
            .as_ref()
            .is_none_or(|scene| scene.presence_mask != state.presence_mask())
        {
            // Input is evaluated against the previous pose, not a turn advanced in load().
            self.formation = FormationScene::load(
                &self.assets,
                &self.formation_registrar,
                FormationPreviewState {
                    selected_role: None,
                    ..state
                },
            );
        }
    }

    pub(super) fn render_formation(
        &mut self,
        state: FormationPreviewState,
        dt: f32,
    ) -> Option<i32> {
        if let Some(texture) = self.formation_frame {
            return texture;
        }
        if let Some(scene) = &mut self.formation
            && let Some(engine) = self.formation_engine.as_ref().and_then(Weak::upgrade)
        {
            scene.sync(state, dt);
            scene.scene.update(dt);
            let texture = match engine
                .borrow_mut()
                .try_render_scene_to_target(scene.scene.clone(), &mut **scene.target.borrow_mut())
            {
                Ok(()) => Some(scene.texture.texture_id()),
                Err(radiance::rendering::RenderTargetError::SurfaceUnavailable) => None,
                Err(error) => {
                    log::warn!("render formation preview: {error}");
                    None
                }
            };
            self.formation_frame = Some(texture);
            return texture;
        }
        None
    }

    pub(super) fn formation_hits_stage(&self, mouse: [f32; 2]) -> bool {
        self.formation
            .as_ref()
            .is_some_and(|scene| scene.hits_stage(mouse))
    }

    pub(super) fn pick_formation(&self, mouse: [f32; 2]) -> Option<LineupPick> {
        let scene = self.formation.as_ref()?;
        if scene.turning() {
            return None;
        }
        FormationScene::pick(&scene.scene.camera(), &scene.roles, &scene.pointers, mouse)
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
        self.book_turn.as_ref().map_or(0, ActivePreview::texture_id)
    }

    pub(crate) fn request_justice_book_clip(&self, clip: BookClip) {
        self.requested_book_clip.set(Some(clip));
    }

    pub(crate) fn justice_book_frame(&self) -> (i32, bool) {
        (
            self.book_turn.as_ref().map_or(0, ActivePreview::texture_id),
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
            self.active.as_ref().map_or(0, ActivePreview::texture_id)
        } else {
            0
        }
    }

    pub fn render(&mut self, open: bool, justice_book: bool, engine: &mut dyn RenderingEngine) {
        // Non-Formation previews still prepare in pre-update.
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let selection = self.requested.take().filter(|_| open);
        let turn = self.requested_turn.take().filter(|_| open);
        if self.formation_frame.take().is_none() || !open {
            self.formation = None;
        }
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
            turn.render(engine);
        }
        if selection != self.selected {
            let shop_screen = selection.and_then(Selection::shop_screen);
            if shop_screen.is_some()
                && shop_screen != self.selected.and_then(Selection::shop_screen)
            {
                self.shop_angle = 0.;
            }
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
        if matches!(
            self.selected,
            Some(Selection::Item { .. } | Selection::ShopItem { .. })
        ) {
            let angle = if matches!(self.selected, Some(Selection::ShopItem { .. })) {
                self.shop_angle = advance_shop_angle(self.shop_angle, dt, self.assets.game());
                self.shop_angle
            } else {
                self.angle = (self.angle + dt * 98.).rem_euclid(360.);
                self.angle
            };
            set_item_rotation(
                &mut preview.entity.transform().borrow_mut(),
                angle,
                preview.item_pitch,
            );
        }
        preview
            .scene
            .update(if matches!(self.selected, Some(Selection::Handbook(_))) {
                dt
            } else {
                0.
            });
        preview.render(engine);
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
            preview.render(engine);
        }
    }

    fn prepare(&self, selection: Selection) -> Option<ActivePreview> {
        let mut shop_frame = None;
        let (entity, (size, x, y)) = match selection {
            Selection::Item { id, equipment } | Selection::ShopItem { id, equipment, .. } => {
                let data = self.assets.stats_data();
                let item = data.item(id as u32)?;
                let pal3a_shop = matches!(selection, Selection::ShopItem { .. })
                    && self.assets.game() == crate::GameType::PAL3A;
                let (model, texture) = item_paths(item, pal3a_shop)?;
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
                if let Selection::ShopItem { selling, .. } = selection {
                    shop_frame = Some(shop_framing(item, self.assets.game(), selling, equipment));
                }
                (entity, framing(item, equipment))
            }
            Selection::StatusTitle(id) => {
                let data = self.assets.stats_data();
                let item = data.item(id)?;
                let (model, texture) = item_paths(item, false)?;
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
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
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
            } else if let Some(frame) = shop_frame {
                set_shop_camera(&mut camera, frame);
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
        let mut target = allocate_menu_target(&self.assets)?;
        target.set_clear_color([0., 0., 0., 0.]);
        let (texture, target) = ScriptedRenderTarget::create(target, self.cache.clone());
        Some(ActivePreview {
            scene,
            entity,
            texture,
            target,
            item_pitch: shop_frame.map_or(0., |frame| frame.item_pitch),
            ready: false,
            failed: false,
        })
    }
}

fn allocate_menu_target(assets: &AssetManager) -> Option<Box<dyn RenderTarget>> {
    match assets
        .component_factory()
        .try_create_preview_target(800, 600)
    {
        Ok(target) => Some(target),
        Err(RenderTargetError::Unsupported) => None,
        Err(error) => {
            log::warn!("allocate PAL3 menu preview: {error}");
            None
        }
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

fn item_paths(item: &ItemDefinition, pal3a_shop: bool) -> Option<(String, String)> {
    if item.model.is_empty() || item.model.eq_ignore_ascii_case("NONE") {
        return None;
    }
    // PAL3A keeps WHC's model in Item, but its shop skin in Weapon.
    let weapon = pal3a_shop && item.category == 11;
    let model_root = if weapon && !item.model.eq_ignore_ascii_case("WHC") {
        "Weapon"
    } else {
        "Item"
    };
    let texture_root = if weapon { "Weapon" } else { "Item" };
    Some((
        format!("/basedata/basedata/{model_root}/{0}/{0}.pol", item.model),
        format!(
            "/basedata/basedata/{texture_root}/{0}/{0}{1}.tga",
            item.model, item.image,
        ),
    ))
}

fn advance_shop_angle(angle: f32, dt: f32, game: crate::GameType) -> f32 {
    let speed = if game == crate::GameType::PAL3A {
        50.
    } else {
        98.
    };
    let next = angle + dt * speed;
    // Both retail updaters discard overshoot at 359 degrees.
    if next >= 359. { 0. } else { next }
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

#[derive(Clone, Copy, Debug, PartialEq)]
struct ShopFrame {
    size: f32,
    x: f32,
    y: f32,
    lift: f32,
    item_pitch: f32,
}

fn shop_framing(
    item: &ItemDefinition,
    game: crate::GameType,
    selling: bool,
    equipment: bool,
) -> ShopFrame {
    if game == crate::GameType::PAL3A
        && (selling || !equipment)
        && let Some(frame) = pal3a_goods_framing(item)
    {
        return frame;
    }
    if game == crate::GameType::PAL3A && item.category == 11 {
        // Native jump tables at 0x46d554 and 0x479b47 index subtype minus one.
        let (size, y, item_pitch) = match item.subtype {
            1 => (130., 202., -70.),
            3 => (80., 242., -90.),
            4 => (220., 287., 70.),
            5 => (100., 262., -90.),
            6 => (100., 262., 70.),
            7 => (130., 292., 20.),
            8 => (140., 247., -90.),
            9 => (130., 292., 90.),
            10 => (110., 262., -90.),
            _ => (80., 262., -90.),
        };
        return ShopFrame {
            size,
            x: 330.,
            y,
            lift: 600.,
            item_pitch,
        };
    }
    let (size, y) = if game == crate::GameType::PAL3A {
        // PAL3A 0x46cf87..0x46d548 / 0x478b33..0x478edd, at 800x600.
        match item.category {
            7 => match item.id {
                0x14824
                | 0x14828
                | 0x1482e
                | 0x14830
                | 0x14885
                | 0x14886
                | 0x14889
                | 0x1488e..=0x14892
                | 0x14894
                | 0x14895
                | 0x14898..=0x1489b => (130., 262.),
                _ => (80., 262.),
            },
            10 => match item.id {
                0x1fb0 | 0x1fc2 => (80., 212.),
                0x1fcb | 0x1fc3 | 0x1fc5 => (100., 252.),
                0x1fbb | 0x1fc8 | 0x1fc9 | 0x1fac | 0x1fb6 | 0x1fcf | 0x1fd2 => (80., 252.),
                _ => (60., 262.),
            },
            _ if equipment && !selling => (80., 260.),
            _ => (80., 258.),
        }
    } else {
        // PAL3 0x46c41e..0x46c4ca / 0x4703cb..0x470477 / 0x478051..0x478114.
        if item.subtype == 5 {
            (228., 280.)
        } else if item.category == 11 {
            (228., 272.)
        } else if matches!(item.id, 8114 | 8132) {
            (180., 252.)
        } else {
            (180., 268.)
        }
    };
    ShopFrame {
        size,
        x: 330.,
        y,
        lift: 600.,
        item_pitch: 0.,
    }
}

fn pal3a_goods_framing(item: &ItemDefinition) -> Option<ShopFrame> {
    // Consumable Buy (0x470b7a) and Sell (0x479096), at 800x600.
    let (size, x, y) = match item.category {
        6 => match item.id {
            0x19c9..=0x19ee => (30., 330., 258.),
            0x19f2 => (50., 330., 308.),
            0x19f0 | 0x19f3 | 0x19f7 => (50., 330., 318.),
            0x19f4 => (50., 330., 338.),
            0x19f5 | 0x19f6 | 0x19fa => (60., 330., 268.),
            0x19f8 => (180., 330., 258.),
            0x19f9 | 0x19fb | 0x19ff => (80., 335., 298.),
            0x1a01..=0x1a03 => (60., 330., 288.),
            0x1a2d..=0x1a31 => (160., 335., 308.),
            _ => (40., 330., 278.),
        },
        1 => match item.id {
            0x183b | 0x184c => (80., 330., 258.),
            0x184e => (120., 330., 308.),
            0x1870 => (50., 330., 278.),
            _ => (80., 330., 273.),
        },
        2 => match item.id {
            0x17fc | 0x17e1 => (50., 330., 273.),
            0x17e7..=0x17ea | 0x17ec => (60., 330., 273.),
            _ => (90., 330., 273.),
        },
        3 => match item.id {
            0x1915 => (60., 330., 318.),
            0x1907 => (70., 330., 273.),
            _ => (60., 330., 273.),
        },
        13 => match item.id {
            0x18a3 | 0x18a5 => (110., 330., 273.),
            _ => (60., 330., 273.),
        },
        12 => match item.id {
            0x197f | 0x196b | 0x1975 => (70., 330., 283.),
            0x197d => (50., 330., 273.),
            _ => (70., 330., 273.),
        },
        5 => match item.id {
            0x18ca => (80., 330., 273.),
            0x18cf => (100., 330., 273.),
            0x18d2 => (150., 330., 273.),
            0x18d5 | 0x18d8 => (70., 330., 308.),
            _ => (70., 330., 273.),
        },
        _ => return None,
    };
    let lift = match (item.category, item.id) {
        (6, 0x19c9..=0x19ee) | (1, 0x183b | 0x184c | 0x184e | 0x1870) => 300.,
        _ => 800.,
    };
    Some(ShopFrame {
        size,
        x,
        y,
        lift,
        item_pitch: 0.,
    })
}

fn set_shop_camera(camera: &mut radiance::scene::Camera, frame: ShopFrame) {
    let ShopFrame {
        size, x, y, lift, ..
    } = frame;
    camera.set_orthographic(size * 1.5);
    // Native 0x439930 / 0x441f34 offsets eye and target in world space before pitching.
    let x = (1. - x / 400.) * size;
    let y = (y / 300. - 1.) * size;
    camera
        .transform_mut()
        .set_position(&Vec3::new(x, y + lift, 1600.))
        .look_at(&Vec3::new(x, y, 0.));
}

fn set_item_rotation(transform: &mut Transform, yaw: f32, pitch: f32) {
    transform
        .clear_rotation()
        .rotate_axis_angle(&Vec3::new(0., 1., 0.), yaw.to_radians());
    if pitch != 0. {
        transform.rotate_axis_angle_local(&Vec3::new(1., 0., 0.), pitch.to_radians());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shop_preview_projects_the_world_space_anchor_with_retail_pitch() {
        use radiance::{math::Mat44, scene::Camera};

        let mut camera = Camera::new();
        camera.set_aspect(800. / 600.);
        for (game, category, subtype, id, expected_x, expected_y, lift) in [
            (crate::GameType::PAL3, 11, 3, 0, 330., 265.04, 600.),
            (crate::GameType::PAL3A, 11, 4, 0, 330., 283.77, 600.),
            (crate::GameType::PAL3A, 6, 0, 0x19c9, 330., 244.96, 300.),
            (crate::GameType::PAL3A, 6, 0, 0x1a31, 335., 309.54, 800.),
        ] {
            let item = ItemDefinition {
                category,
                subtype,
                id,
                ..Default::default()
            };
            set_shop_camera(&mut camera, shop_framing(&item, game, true, false));
            let view = Mat44::inversed(camera.transform().matrix());
            let clip = Mat44::multiplied(camera.projection_matrix(), &view);
            let screen_x = (1. + clip[0][3] / clip[3][3]) * 400.;
            let screen_y = (1. - clip[1][3] / clip[3][3]) * 300.;
            assert!((screen_x - expected_x).abs() < 0.01);
            assert!((screen_y - expected_y).abs() < 0.01);
            assert!((view[1][2].abs() / view[1][1] - lift / 1600.).abs() < 0.0001);
        }
    }

    #[test]
    fn pal3a_goods_share_framing_between_consumable_buy_and_sell() {
        for (category, id, expected) in [
            (6, 0x19c8, (40., 330., 278.)),
            (6, 0x19c9, (30., 330., 258.)),
            (6, 0x1a31, (160., 335., 308.)),
            (1, 0x184e, (120., 330., 308.)),
            (2, 0x17eb, (90., 330., 273.)),
            (3, 0x1915, (60., 330., 318.)),
            (5, 0x18d2, (150., 330., 273.)),
            (12, 0x197d, (50., 330., 273.)),
            (13, 0x18a3, (110., 330., 273.)),
        ] {
            let item = ItemDefinition {
                id,
                category,
                ..Default::default()
            };
            for selling in [false, true] {
                let ShopFrame { size, x, y, .. } =
                    shop_framing(&item, crate::GameType::PAL3A, selling, false);
                assert_eq!((size, x, y), expected);
            }
        }
    }

    #[test]
    fn pal3a_weapon_subtypes_use_retail_sizes_and_model_pitch() {
        for (subtype, expected) in [
            (0, (80., 262., -90.)),
            (1, (130., 202., -70.)),
            (2, (80., 262., -90.)),
            (3, (80., 242., -90.)),
            (4, (220., 287., 70.)),
            (6, (100., 262., 70.)),
            (7, (130., 292., 20.)),
            (9, (130., 292., 90.)),
            (10, (110., 262., -90.)),
            (11, (80., 262., -90.)),
        ] {
            let item = ItemDefinition {
                category: 11,
                subtype,
                ..Default::default()
            };
            for selling in [false, true] {
                let frame = shop_framing(&item, crate::GameType::PAL3A, selling, !selling);
                assert_eq!((frame.size, frame.y, frame.item_pitch), expected);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_lineup_pal3a_selection_clips_match_native_role_actions() {
        use common::store_ext::StoreExt2;
        use mini_fs::StoreExt;

        let game = crate::GameType::PAL3A;
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            game,
        );
        let text = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/datascript/action.txt")
            .unwrap();
        let actions: Vec<_> = text
            .lines()
            .filter_map(|line| {
                let (name, rest) = line
                    .split_once(';')
                    .map_or(line, |(code, _)| code)
                    .split_once('$')?;
                name.trim_start()
                    .starts_with("ACT_")
                    .then_some(rest.split_once('&')?.0.trim())
            })
            .collect();
        for (role, index) in [16, 28, 22, 9, 48].into_iter().enumerate() {
            let reaction = formation_reaction(game, role);
            assert_eq!(reaction, actions[index]);
            let path = assets.mv3_path(formation_role_model(game, role).unwrap(), reaction);
            let mut file = assets.vfs().open(&path).unwrap();
            let clip = fileformats::mv3::read_mv3(&mut file).unwrap();
            assert!(clip.models[0].frames.len() > 1, "{path:?}");
        }
    }

    #[test]
    fn formation_draw_yaw_does_not_rotate_the_pick_box() {
        let entity = CoreEntity::create("stage".into(), true);
        FormationScene::place_model(&entity, Vec3::new(0., 0., -100.), 90.);
        let mut camera = radiance::scene::Camera::new();
        camera
            .transform_mut()
            .set_position(&Vec3::new(0., 10., 0.))
            .look_at(&Vec3::new(3., 0., -100.));
        let ray = PickRay::from_screen(&camera, [800., 600.], [400., 300.]).unwrap();
        let min = Vec3::new(-4., -1., -1.);
        let max = Vec3::new(4., 1., 1.);
        assert!(FormationScene::hits_model_bounds(&ray, &entity, min, max));
        assert!(!ray.hits_actor(min, max, entity.transform().borrow().matrix()));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_shop_models_fit_the_preview_canvas() {
        use radiance::{math::Mat44, scene::Camera};

        for (game, root) in [
            (crate::GameType::PAL3, "PAL3_ASSET_PATH"),
            (crate::GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let assets = AssetManager::new_for_game(
                super::super::scene::alpha_test_factory(),
                Rc::new(packfs::init_virtual_fs(std::env::var(root).unwrap(), None)),
                game,
            );
            let data = assets.stats_data();
            let items = if game == crate::GameType::PAL3 {
                vec![data.item(6603).unwrap()]
            } else {
                vec![data.item(0x19c9).unwrap(), data.item(82209).unwrap()]
            };
            for item in items {
                let (model, texture) = item_paths(item, game == crate::GameType::PAL3A).unwrap();
                let entity = create_menu_preview(
                    &assets.component_factory(),
                    assets.texture_source(),
                    &model,
                    Some(&texture),
                )
                .unwrap_or_else(|error| panic!("{game:?} shop item {}: {error}", item.id));
                let bounds = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
                let (min, max) = bounds
                    .inner::<StaticMeshComponent>()
                    .model_bounds()
                    .unwrap();
                let frame = shop_framing(item, game, true, false);
                let mut camera = Camera::new();
                camera.set_aspect(800. / 600.);
                set_shop_camera(&mut camera, frame);
                let view = Mat44::inversed(camera.transform().matrix());
                let view_projection = Mat44::multiplied(camera.projection_matrix(), &view);
                for yaw in [0., 90., 180., 270.] {
                    let mut pose = Transform::new();
                    set_item_rotation(&mut pose, yaw, frame.item_pitch);
                    let clip = Mat44::multiplied(&view_projection, pose.matrix());
                    for x in [min.x, max.x] {
                        for y in [min.y, max.y] {
                            for z in [min.z, max.z] {
                                for axis in 0..2 {
                                    let coordinate = clip[axis][0] * x
                                        + clip[axis][1] * y
                                        + clip[axis][2] * z
                                        + clip[axis][3];
                                    assert!(
                                        coordinate.abs() <= 1.,
                                        "{game:?} item {} at yaw {yaw}: clip axis {axis} is {coordinate}",
                                        item.id
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn shop_yaw_discards_overshoot_at_the_retail_cutoff() {
        assert_eq!(advance_shop_angle(30., 0.5, crate::GameType::PAL3A), 55.);
        assert_eq!(advance_shop_angle(30., 0.5, crate::GameType::PAL3), 79.);
        assert_eq!(advance_shop_angle(308., 1., crate::GameType::PAL3A), 358.);
        assert_eq!(advance_shop_angle(309., 1., crate::GameType::PAL3A), 0.);
        assert_eq!(advance_shop_angle(300., 1., crate::GameType::PAL3), 0.);
    }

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
        let preview = MenuPreview::new(assets, cache, None);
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
        let preview = MenuPreview::new(assets, cache, None);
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
            let (model, texture) = item_paths(item, false)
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
            item_paths(&item, false),
            Some((
                "/basedata/basedata/Item/MB/MB.pol".into(),
                "/basedata/basedata/Item/MB/MB6.tga".into()
            ))
        );
        assert_eq!(framing(&item, false), (160., 110., 268.));
        assert_eq!(framing(&item, true), (200., 128., 258.));
        item.category = 11;
        assert_eq!(framing(&item, true), (228., 128., 262.));
        assert_eq!(
            item_paths(&item, true),
            Some((
                "/basedata/basedata/Weapon/MB/MB.pol".into(),
                "/basedata/basedata/Weapon/MB/MB6.tga".into()
            ))
        );
        item.model = "WHC".into();
        assert_eq!(
            item_paths(&item, true),
            Some((
                "/basedata/basedata/Item/WHC/WHC.pol".into(),
                "/basedata/basedata/Weapon/WHC/WHC6.tga".into()
            ))
        );
        item.category = 0;
        item.id = 6421;
        assert_eq!(framing(&item, true), (160., 128., 276.));
        item.id = 0;
        assert_eq!(framing(&item, true), (160., 128., 258.));
        item.model.clear();
        assert_eq!(item_paths(&item, false), None);
        item.model = "NONE".into();
        assert_eq!(item_paths(&item, false), None);
    }

    #[test]
    fn formation_markers_follow_empty_slots_after_a_move() {
        let mut state = FormationPreviewState {
            slots: [Some(3), Some(6), None, None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: None,
        };
        assert_eq!(state.empty_slots(), [true, true, false, true, true, false]);
        state.slots[0] = Some(1);
        assert_eq!(state.empty_slots(), [false, true, true, true, true, false]);
    }

    #[test]
    fn formation_only_updates_the_selected_roles_pointer() {
        let first = CoreEntity::create("first marker".into(), true);
        let second = CoreEntity::create("second marker".into(), true);
        let pointers = FormationSelectionPointers([
            Some(first.clone()),
            None,
            Some(second.clone()),
            None,
            None,
        ]);
        pointers.sync(Some((0, Vec3::new(-30., 100., 4.))));
        assert!(first.visible() && first.enabled());
        assert!(!second.visible() && !second.enabled());
        assert_eq!(first.transform().borrow().position().y, 112.);

        pointers.sync(Some((2, Vec3::new(25., 90., -18.))));
        assert!(!first.visible() && !first.enabled());
        assert!(second.visible() && second.enabled());
        assert_eq!(second.transform().borrow().position().y, 102.);

        pointers.sync(None);
        assert!(!first.visible() && !first.enabled());
        assert!(!second.visible() && !second.enabled());
    }

    #[test]
    fn pal3_formation_projection_and_picking_use_the_retail_horizontal_window() {
        let mut camera = radiance::scene::Camera::new();
        FormationScene::configure_camera(&mut camera);

        let projection = camera.projection_matrix();
        assert!((50. / projection[0][0] - 23.3154).abs() < 0.0001);
        assert!((50. / projection[1][1] - 17.4865).abs() < 0.0001);
        for (depth, expected_ndc) in [(-50., -1.), (-6000., 1.)] {
            let ndc = (projection[2][2] * depth + projection[2][3]) / -depth;
            assert!((ndc - expected_ndc).abs() < 0.00001);
        }

        let direction = PickRay::from_screen(&camera, [800., 600.], [720., 60.])
            .unwrap()
            .direction();
        assert!((100. * direction.x / -direction.z - 37.3046).abs() < 0.0001);
        assert!((100. * direction.y / -direction.z - 27.9785).abs() < 0.0001);
    }

    #[test]
    fn pal3_formation_turn_moves_outer_slots_around_the_fixed_center() {
        let mut state = FormationPreviewState {
            slots: [Some(4), None, Some(6), None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: Some(2),
        };
        let mut turn = FormationTurn::default();
        assert_eq!(turn.advance(GameType::PAL3, state, 0.1), None);
        assert_eq!((turn.orbit_yaw, turn.remaining), (0., None));

        state.selected_role = Some(0);
        assert_eq!(turn.advance(GameType::PAL3, state, 0.1), Some(0));
        assert_eq!(turn.orbit_yaw, 351.);
        assert!(turn.remaining.is_some());
        for _ in 0..4 {
            turn.advance(GameType::PAL3, state, 0.1);
        }
        assert_eq!(turn.orbit_yaw, 315.);
        assert_eq!(turn.remaining, Some(0.));
        turn.advance(GameType::PAL3, state, 0.1);
        assert_eq!(turn.remaining, None);
        assert_eq!(turn.orbit_yaw, 315.);

        let (outer, facing) = FormationTurn::position(4, turn.orbit_yaw).unwrap();
        assert!((outer.x - (-30. - 8. / 2_f32.sqrt())).abs() < 0.001);
        assert!((outer.z - 76. / 2_f32.sqrt()).abs() < 0.001);
        assert_eq!(outer.y, 30.);
        assert!(facing.rem_euclid(360.) > 350.);
        let (center, facing) = FormationTurn::position(6, turn.orbit_yaw).unwrap();
        assert_eq!([center.x, center.y, center.z], LINEUP_STAGE_ORIGIN);
        assert_eq!(facing, 90.);
        let model = CoreEntity::create("Formation center".into(), true);
        FormationScene::place_model(&model, center, facing);
        let placed = model.transform().borrow().position();
        assert_eq!([placed.x, placed.y, placed.z], LINEUP_STAGE_ORIGIN);

        state.slots.swap(0, 2);
        state.selected_role = None;
        assert_eq!(turn.advance(GameType::PAL3, state, 0.1), None);
        assert_eq!((turn.orbit_yaw, turn.remaining), (315., None));
        let (position, facing) =
            FormationTurn::position(state.slots[2].unwrap(), turn.orbit_yaw).unwrap();
        FormationScene::place_model(&model, position, facing);
        let placed = model.transform().borrow().position();
        assert_eq!([placed.x, placed.y, placed.z], [outer.x, outer.y, outer.z]);
    }

    #[test]
    fn pal3_formation_turn_keeps_overshoot_and_releases_on_the_next_update() {
        let state = FormationPreviewState {
            slots: [Some(4), None, None, None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: Some(0),
        };
        let mut turn = FormationTurn::default();

        assert_eq!(turn.advance(GameType::PAL3, state, 0.09), Some(0));
        for _ in 0..3 {
            assert_eq!(turn.advance(GameType::PAL3, state, 0.09), None);
        }
        assert!(turn.remaining.unwrap() < 0.);
        assert!((turn.orbit_yaw - 327.6).abs() < 0.001);

        assert_eq!(turn.advance(GameType::PAL3, state, 0.09), None);
        assert_eq!(turn.remaining, Some(0.));
        assert!((turn.orbit_yaw - 319.5).abs() < 0.001);

        let final_yaw = turn.orbit_yaw;
        assert_eq!(turn.advance(GameType::PAL3, state, 0.09), None);
        assert_eq!(turn.remaining, None);
        assert_eq!(turn.orbit_yaw, final_yaw);
    }

    #[test]
    fn pal3_formation_turn_uses_the_whole_long_frame() {
        let state = FormationPreviewState {
            slots: [Some(4), None, None, None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: Some(0),
        };
        let mut turn = FormationTurn::default();

        assert_eq!(turn.advance(GameType::PAL3, state, 0.25), Some(0));
        assert_eq!(turn.orbit_yaw, 337.5);
        assert!(turn.remaining.unwrap() < 0.);
        assert_eq!(turn.advance(GameType::PAL3, state, 0.375), None);
        assert_eq!(turn.orbit_yaw, 303.75);
        assert_eq!(turn.remaining, Some(0.));
        assert_eq!(turn.advance(GameType::PAL3, state, 0.016), None);
        assert_eq!(turn.remaining, None);
        assert_eq!(turn.orbit_yaw, 303.75);
    }

    #[test]
    fn pal3_formation_turn_uses_the_strict_right_branch_at_the_rear_axis() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let rear = Vec3::from(LINEUP_SLOT_POSITIONS[0]);
            let right = Vec3::new(f32::from_bits(rear.x.to_bits() - 1), rear.y, rear.z);
            let left = Vec3::new(f32::from_bits(rear.x.to_bits() + 1), rear.y, rear.z);
            assert_eq!(FormationTurn::target_delta(game, rear), Some(180.000_02));
            assert!(FormationTurn::target_delta(game, left).unwrap() > 0.);
            assert!(FormationTurn::target_delta(game, right).unwrap() < 0.);
        }
    }

    #[test]
    fn pal3_formation_turn_reselection_uses_the_overshot_position() {
        let selected = FormationPreviewState {
            slots: [Some(1), None, None, None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: Some(0),
        };
        let deselected = FormationPreviewState {
            selected_role: None,
            ..selected
        };
        for game in [GameType::PAL3, GameType::PAL3A] {
            for (step, restarts) in [(181., false), (182.1, true)] {
                let mut turn = FormationTurn::default();
                assert_eq!(turn.advance(game, selected, step / 90.), Some(0));
                assert_eq!(turn.remaining, Some(0.));
                assert!((turn.orbit_yaw - step).abs() < 0.001);
                turn.advance(game, deselected, 0.);
                assert_eq!(turn.remaining, None);
                assert_eq!(turn.advance(game, selected, 0.), Some(0));
                if restarts {
                    assert!((turn.remaining.unwrap() + 2.1).abs() < 0.001);
                } else {
                    assert_eq!(turn.remaining, None);
                }
            }
        }
    }

    #[test]
    fn pal3_formation_turn_rounds_the_left_deadband_only_in_pal3() {
        let position = Vec3::new(-31.465_899, 30., 55.980_812);
        assert_eq!(
            FormationTurn::target_delta(GameType::PAL3, position),
            Some(1.5)
        );
        assert_eq!(FormationTurn::target_delta(GameType::PAL3A, position), None);
    }

    #[test]
    fn formation_submits_the_post_input_pose_while_the_ui_owns_the_cache() {
        struct Target;
        impl RenderTarget for Target {
            fn extent(&self) -> (u32, u32) {
                (800, 600)
            }
            fn resize(&mut self, _: u32, _: u32) {
                unreachable!()
            }
            fn imgui_texture_id(&self) -> u64 {
                42
            }
        }

        #[derive(Default)]
        struct Sink(Vec<(Vec3, Vec3)>, bool);
        impl RenderingEngine for Sink {
            fn begin_frame(&mut self) {}
            fn end_frame(&mut self) {}
            fn render(
                &mut self,
                _: Option<ComRc<IScene>>,
                _: radiance::scene::Viewport,
                _: radiance::imgui::ImguiFrame,
            ) {
                unreachable!()
            }
            fn view_extent(&self) -> (u32, u32) {
                (800, 600)
            }
            fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
                crate::openpal3::scene::alpha_test_factory()
            }
            fn try_render_scene_to_target(
                &mut self,
                scene: ComRc<IScene>,
                target: &mut dyn RenderTarget,
            ) -> Result<(), radiance::rendering::RenderTargetError> {
                assert_eq!(target.imgui_texture_id(), 42);
                let eye = scene.camera().transform().position();
                let role = scene.visible_entities()[0].transform().borrow().position();
                self.0.push((eye, role));
                if self.1 {
                    return Err(radiance::rendering::RenderTargetError::SurfaceUnavailable);
                }
                Ok(())
            }
        }

        let sink = Rc::new(RefCell::new(Sink::default()));
        let engine: Rc<RefCell<dyn RenderingEngine>> = sink.clone();
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            sink.borrow().component_factory(),
        )));
        let assets = Rc::new(AssetManager::new_for_game(
            sink.borrow().component_factory(),
            Rc::new(mini_fs::MiniFs::new(false)),
            GameType::PAL3,
        ));
        let mut preview = MenuPreview::new(assets, cache.clone(), Some(Rc::downgrade(&engine)));
        let mut frame_cache = cache.borrow_mut();
        let (texture, target) = preview.formation_registrar.register(Box::new(Target));
        let scene = CoreScene::create();
        let role = CoreEntity::create("role".into(), true);
        scene.add_entity(role.clone());
        scene.load();
        let before_input = FormationPreviewState {
            slots: [Some(4), None, None, None, None],
            pitch: LINEUP_INITIAL_PITCH,
            selected_role: None,
        };
        preview.formation = Some(FormationScene {
            scene,
            stage: CoreEntity::create("stage".into(), true),
            stage_bounds: None,
            roles: [Some(role), None, None, None, None],
            pointers: Default::default(),
            selected_pointers: FormationSelectionPointers(Default::default()),
            game: GameType::PAL3,
            turn: FormationTurn::default(),
            presence_mask: before_input.presence_mask(),
            texture,
            target,
        });
        preview.prepare_formation(before_input);
        assert!(sink.borrow().0.is_empty());

        let after_input = FormationPreviewState {
            pitch: -50.,
            selected_role: Some(0),
            ..before_input
        };
        sink.borrow_mut().1 = true;
        assert_eq!(preview.render_formation(after_input, 0.), None);
        assert_eq!(preview.render_formation(after_input, 0.), None);
        assert_eq!(sink.borrow().0.len(), 1);
        preview.render(true, false, &mut *sink.borrow_mut());
        sink.borrow_mut().1 = false;
        let texture_id = preview.render_formation(after_input, 0.1).unwrap();
        assert_eq!(preview.render_formation(after_input, 0.1), Some(texture_id));
        assert_eq!(
            frame_cache.resolve(i64::from(texture_id)),
            Some(imgui::TextureId::new(42))
        );
        assert_eq!(sink.borrow().0.len(), 2);
        let (eye, role) = sink.borrow().0[1];
        assert!((eye.y - (50. + 400. * 50_f32.to_radians().sin())).abs() < 0.001);
        let expected_role = FormationTurn::position(4, 351.).unwrap().0;
        assert!((role.x - expected_role.x).abs() < 0.001);
        assert!((role.z - expected_role.z).abs() < 0.001);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_lineup_selection_clips_keep_authored_bounds_and_return_to_idle() {
        use mini_fs::StoreExt;

        let authored_bounds = |clip: &fileformats::mv3::Mv3File| {
            std::array::from_fn::<_, 3, _>(|axis| {
                [
                    clip.models
                        .iter()
                        .map(|model| model.aabb_min[axis])
                        .min_by(f32::total_cmp)
                        .unwrap(),
                    clip.models
                        .iter()
                        .map(|model| model.aabb_max[axis])
                        .max_by(f32::total_cmp)
                        .unwrap(),
                ]
            })
        };
        for (game, asset_path) in [
            (crate::GameType::PAL3, "PAL3_ASSET_PATH"),
            (crate::GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let assets = Rc::new(AssetManager::new_for_game(
                super::super::scene::alpha_test_factory(),
                Rc::new(packfs::init_virtual_fs(
                    std::env::var(asset_path).unwrap(),
                    None,
                )),
                game,
            ));
            for role in 0..5 {
                let model = formation_role_model(game, role).unwrap();
                let reaction = formation_reaction(game, role);
                let path = assets.mv3_path(model, reaction);
                let mut file = assets.vfs().open(&path).unwrap();
                let clip = fileformats::mv3::read_mv3(&mut file).unwrap();
                let mut idle = assets.vfs().open(assets.mv3_path(model, "c01")).unwrap();
                let idle = fileformats::mv3::read_mv3(&mut idle).unwrap();
                let idle_bounds = authored_bounds(&idle);
                let reaction_bounds = authored_bounds(&clip);
                let end = clip.models[0].frames.last().unwrap().timestamp;
                assert!(end > 0, "{path:?}");
                for event in clip.action_desc {
                    if event.name.as_str().unwrap() == "over" {
                        assert_eq!(event.tick, end, "{path:?}");
                    }
                }
                let entity = load_lineup_role(&assets, role).unwrap();
                let controller = entity.get_component(IRoleController::uuid()).unwrap();
                let controller = controller.inner::<RoleController>();
                let scene = CoreScene::create();
                scene.add_entity(entity.clone());
                scene.load();
                let bounds = || {
                    let (min, max) = FormationScene::role_bounds(&entity).unwrap();
                    [[min.x, max.x], [min.y, max.y], [min.z, max.z]]
                };
                assert_eq!(controller.active_animation_name(), "c01");
                assert_eq!(bounds(), idle_bounds, "{model} c01");
                assert!(controller.try_play_anim(reaction, RoleAnimationRepeatMode::Repeat(1)));
                assert_eq!(bounds(), reaction_bounds, "{path:?}");
                let duration = controller
                    .active_animation()
                    .inner::<radiance::components::mesh::AnimatedMeshComponent>()
                    .morph_animation_length()
                    .unwrap();
                scene.update(duration - 0.001);
                assert_eq!(controller.active_animation_name(), reaction, "{path:?}");
                assert_eq!(bounds(), reaction_bounds, "{path:?}");
                scene.update(0.002);
                scene.update(0.);
                assert_eq!(controller.active_animation_name(), "c01", "{path:?}");
                assert_eq!(bounds(), idle_bounds, "{model} c01");
                scene.unload();
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_lineup_picker_prefers_roles_and_reports_overlapping_markers() {
        use mini_fs::StoreExt;
        use radiance::scene::Camera;

        for (game, root) in [
            (crate::GameType::PAL3, "PAL3_ASSET_PATH"),
            (crate::GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let assets = Rc::new(AssetManager::new_for_game(
                super::super::scene::alpha_test_factory(),
                Rc::new(packfs::init_virtual_fs(std::env::var(root).unwrap(), None)),
                game,
            ));
            let role = load_lineup_role(&assets, 0).unwrap();
            let scene = CoreScene::create();
            scene.add_entity(role.clone());
            scene.load();
            scene.update(0.016);
            assert!(role.get_rendering_component().is_some(), "{game:?}");
            let load_pointer = || {
                super::super::scene::create_cvd_entity_from_open_file(
                    assets.component_factory(),
                    assets.texture_source(),
                    std::path::Path::new(LINEUP_POINTER_PATH),
                    assets.vfs().open(LINEUP_POINTER_PATH).unwrap(),
                    "pick_pointer".into(),
                    true,
                )
                .unwrap()
            };
            let pointer = load_pointer();
            let (role_min, role_max) = FormationScene::role_bounds(&role).unwrap();
            let (marker_min, marker_max) =
                super::super::scene::cvd_entity::model_bounds(&pointer).unwrap();
            for (entity, min, max) in [
                (&role, role_min, role_max),
                (&pointer, marker_min, marker_max),
            ] {
                entity.transform().borrow_mut().set_position(&Vec3::new(
                    -(min.x + max.x) * 0.5,
                    -(min.y + max.y) * 0.5,
                    -100. - (min.z + max.z) * 0.5,
                ));
            }
            let roles = [Some(role.clone()), None, None, None, None];
            let pointers = [None, Some(pointer.clone()), None, None, None, None];
            let mut camera = Camera::new();
            camera
                .transform_mut()
                .set_position(&Vec3::new(-1., -1., 0.))
                .look_at(&Vec3::new(0., 0., -100.));
            let pick = || FormationScene::pick(&camera, &roles, &pointers, [400., 300.]);
            assert_eq!(pick(), Some(LineupPick::Role(0)), "{game:?}");
            role.set_visible(false);
            assert_eq!(
                pick(),
                Some(LineupPick::Markers([
                    false, true, false, false, false, false
                ])),
                "{game:?}"
            );

            FormationScene::place_model(&pointer, Vec3::new(0., 0., -100.), 0.);
            camera
                .transform_mut()
                .set_position(&Vec3::new(65., 35., 0.))
                .look_at(&Vec3::new(-8., 6., -100.));
            let edge_ray = PickRay::from_screen(&camera, [800., 600.], [400., 300.]).unwrap();
            assert!(edge_ray.hits_actor(
                marker_min,
                marker_max,
                pointer.transform().borrow().matrix()
            ));
            assert!(!FormationScene::hits_marker_bounds(&edge_ray, &pointer));

            let other = load_pointer();
            for (slot, entity) in [(3, &pointer), (5, &other)] {
                let (mut position, facing) = FormationTurn::position(slot, 0.).unwrap();
                position.y += LINEUP_POINTER_Y_OFFSET;
                FormationScene::place_model(entity, position, facing);
            }
            FormationScene::configure_camera(&mut camera);
            let pitch = 15_f32.to_radians();
            camera
                .transform_mut()
                .set_position(&Vec3::new(0., 50. + 400. * pitch.sin(), 400. * pitch.cos()))
                .look_at(&Vec3::new(0., 50., 0.))
                .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 3.2_f32.to_radians());
            let overlap = (245..=280)
                .flat_map(|x| (295..=335).map(move |y| [x as f32, y as f32]))
                .find(|&mouse| {
                    let ray = PickRay::from_screen(&camera, [800., 600.], mouse).unwrap();
                    [&pointer, &other]
                        .into_iter()
                        .all(|entity| FormationScene::hits_marker_bounds(&ray, entity))
                })
                .unwrap_or_else(|| panic!("{game:?}: no shallow-pitch overlap for slots 3 and 5"));
            let pointers = [None, None, Some(pointer), None, Some(other), None];
            assert_eq!(
                FormationScene::pick(&camera, &roles, &pointers, overlap),
                Some(LineupPick::Markers([
                    false, false, true, false, true, false
                ])),
                "{game:?}"
            );
            scene.unload();
        }
    }
}
