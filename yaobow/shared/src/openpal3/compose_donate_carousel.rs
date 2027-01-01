use std::rc::Rc;

use anyhow::Result;
use crosscom::ComRc;
use mini_fs::StoreExt;
use radiance::{
    comdef::{IEntity, IScene},
    math::{Mat44, Transform, Vec3},
    rendering::{RenderTarget, RenderTargetError, RenderingEngine},
    scene::{Camera, CoreScene, IEntityExt, ISceneExt, SceneLighting},
};

use super::{
    asset_manager::AssetManager, loaders::pol::create_menu_preview,
    scene::create_cvd_entity_from_open_file, states::persistent_state::PersistentState,
};

pub(crate) const STAGE_PATH: &str = "/basedata/basedata/ui/GameMainUI/Lineup/wl.pol";
pub(crate) const POINTER_PATH: &str = "/basedata/basedata/ui/GameMainUI/Lineup/pointer.cvd";
pub(crate) const COMPANION_MODELS: [&str; 4] = ["102", "103", "104", "105"];

// Retail UI3D carousel constants (PAL3Aunpacked.exe 0x5214db..0x5217d7, 0x47bee6).
pub(crate) const STAGE_ORIGIN: [f32; 3] = [0., 50., 0.];
pub(crate) const POINTER_Y_OFFSET: f32 = 12.;
pub(crate) const CAMERA_DISTANCE: f32 = 450.;
pub(crate) const CAMERA_FOV_RAD: f32 = std::f32::consts::FRAC_PI_4;
pub(crate) const CAMERA_PITCH_INITIAL_DEG: f32 = -38.;
pub(crate) const CAMERA_PITCH_MIN_DEG: f32 = -86.;
pub(crate) const CAMERA_PITCH_MAX_DEG: f32 = -15.;
pub(crate) const ORBIT_SPEED_DEG_PER_SEC: f32 = 90.; // 50.0 (0x5589e0) * 1.8 (+0x7c4)
pub(crate) const ARRIVAL_DEADBAND_DEG: f32 = 1.5;

// Six formation slot offsets relative to STAGE_ORIGIN (1-based formation slots 1..=6).
pub(crate) const SLOT_OFFSETS: [[f32; 3]; 6] = [
    [0., 0., -56.],
    [55., 0., -18.],
    [-35., 0., 42.],
    [34., 0., 42.],
    [-50., 0., -20.],
    [0., 0., 0.],
];

const COMPANION_PICK_RADIUS: f32 = 22.;
const COMPANION_PICK_HEIGHT: f32 = 68.;

fn wrap_360(deg: f32) -> f32 {
    deg.rem_euclid(360.)
}

fn wrap_signed_180(deg: f32) -> f32 {
    let wrapped = (deg + 180.).rem_euclid(360.) - 180.;
    if wrapped == -180. { 180. } else { wrapped }
}

/// Target turntable Y rotation (degrees) that brings a 1-based formation slot to the front (+Z).
/// Slot 6 is the turntable center and does not rotate (PAL3Aunpacked.exe 0x521b33, 0x521db9).
pub(crate) fn slot_front_yaw_deg(slot: u8) -> Option<f32> {
    if !(1..=5).contains(&slot) {
        return None;
    }
    let [x, _, z] = SLOT_OFFSETS[(slot - 1) as usize];
    Some(wrap_360((-x).atan2(z).to_degrees()))
}

pub(crate) fn rotated_slot_world(slot: u8, turntable_yaw_deg: f32) -> [f32; 3] {
    let idx = (slot.saturating_sub(1) as usize).min(SLOT_OFFSETS.len() - 1);
    let [x, y, z] = SLOT_OFFSETS[idx];
    let rad = turntable_yaw_deg.to_radians();
    let (s, c) = rad.sin_cos();
    [
        STAGE_ORIGIN[0] + x * c + z * s,
        STAGE_ORIGIN[1] + y,
        STAGE_ORIGIN[2] - x * s + z * c,
    ]
}

pub(crate) struct CarouselState {
    slots: [Option<u8>; 4],
    selected_group: usize,
    turntable_yaw_deg: f32,
    target_yaw_deg: f32,
    rotating: bool,
    camera_pitch_deg: f32,
}

impl CarouselState {
    pub(crate) fn new(state: &PersistentState, initial_group: usize) -> Self {
        let mut slots = [None; 4];
        for (idx, slot) in slots.iter_mut().enumerate() {
            let role = (idx + 1) as i32;
            if state.party().contains(role) {
                *slot = state.party().formation_slot(role).or(Some((idx + 1) as u8));
            }
        }
        let mut carousel = Self {
            slots,
            selected_group: initial_group,
            turntable_yaw_deg: 0.,
            target_yaw_deg: 0.,
            rotating: false,
            camera_pitch_deg: CAMERA_PITCH_INITIAL_DEG,
        };
        carousel.select_group(initial_group);
        carousel
    }

    pub(crate) fn selected_group(&self) -> usize {
        self.selected_group
    }

    pub(crate) fn is_rotating(&self) -> bool {
        self.rotating
    }

    pub(crate) fn turntable_yaw_deg(&self) -> f32 {
        self.turntable_yaw_deg
    }

    #[cfg(test)]
    pub(crate) fn camera_pitch_deg(&self) -> f32 {
        self.camera_pitch_deg
    }

    pub(crate) fn companion_slot(&self, group: usize) -> Option<u8> {
        group.checked_sub(1).and_then(|idx| *self.slots.get(idx)?)
    }

    pub(crate) fn is_slot_empty(&self, slot: u8) -> bool {
        !self.slots.contains(&Some(slot))
    }

    pub(crate) fn select_group(&mut self, group: usize) -> bool {
        let Some(slot) = self.companion_slot(group) else {
            return false;
        };
        self.selected_group = group;
        let Some(target) = slot_front_yaw_deg(slot) else {
            self.rotating = false;
            return true;
        };
        let delta = wrap_signed_180(target - self.turntable_yaw_deg);
        if delta.abs() < ARRIVAL_DEADBAND_DEG {
            self.turntable_yaw_deg = target;
            self.target_yaw_deg = target;
            self.rotating = false;
        } else {
            self.target_yaw_deg = self.turntable_yaw_deg + delta;
            self.rotating = true;
        }
        true
    }

    pub(crate) fn snap_to_group(&mut self, group: usize) {
        let Some(slot) = self.companion_slot(group) else {
            return;
        };
        self.selected_group = group;
        if let Some(target) = slot_front_yaw_deg(slot) {
            self.turntable_yaw_deg = target;
            self.target_yaw_deg = target;
        }
        self.rotating = false;
    }

    pub(crate) fn advance(&mut self, delta_sec: f32) {
        if !self.rotating || !delta_sec.is_finite() || delta_sec <= 0. {
            return;
        }
        let step = ORBIT_SPEED_DEG_PER_SEC * delta_sec;
        let remaining = self.target_yaw_deg - self.turntable_yaw_deg;
        if remaining.abs() <= step {
            self.turntable_yaw_deg = wrap_360(self.target_yaw_deg);
            self.target_yaw_deg = self.turntable_yaw_deg;
            self.rotating = false;
        } else {
            self.turntable_yaw_deg += remaining.signum() * step;
        }
    }

    pub(crate) fn drag_pitch(&mut self, dy: f32) {
        if dy.is_finite() {
            self.camera_pitch_deg =
                (self.camera_pitch_deg + dy).clamp(CAMERA_PITCH_MIN_DEG, CAMERA_PITCH_MAX_DEG);
        }
    }

    pub(crate) fn camera_eye(&self) -> Vec3 {
        let pitch = (-self.camera_pitch_deg).to_radians();
        Vec3::new(
            STAGE_ORIGIN[0],
            STAGE_ORIGIN[1] + CAMERA_DISTANCE * pitch.sin(),
            STAGE_ORIGIN[2] + CAMERA_DISTANCE * pitch.cos(),
        )
    }

    pub(crate) fn view_projection(&self, aspect: f32) -> Mat44 {
        let mut cam = Camera::new_with_params(CAMERA_FOV_RAD, aspect, 10., 2000.);
        cam.transform_mut()
            .set_position(&self.camera_eye())
            .look_at(&Vec3::new(
                STAGE_ORIGIN[0],
                STAGE_ORIGIN[1],
                STAGE_ORIGIN[2],
            ));
        let view = Mat44::inversed(cam.transform().matrix());
        Mat44::multiplied(cam.projection_matrix(), &view)
    }

    pub(crate) fn project_to_canvas(&self, world: [f32; 3]) -> Option<([f32; 2], f32)> {
        let vp = self.view_projection(800. / 600.);
        let [x, y, z] = world;
        let cx = vp[0][0] * x + vp[0][1] * y + vp[0][2] * z + vp[0][3];
        let cy = vp[1][0] * x + vp[1][1] * y + vp[1][2] * z + vp[1][3];
        let cz = vp[2][0] * x + vp[2][1] * y + vp[2][2] * z + vp[2][3];
        let cw = vp[3][0] * x + vp[3][1] * y + vp[3][2] * z + vp[3][3];
        if cw <= 1e-4 {
            return None;
        }
        let ndc_x = cx / cw;
        let ndc_y = cy / cw;
        let depth = cz / cw;
        Some(([(ndc_x + 1.) * 400., (1. - ndc_y) * 300.], depth))
    }

    pub(crate) fn pick_companion(&self, canvas_pos: [f32; 2]) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for group in 1..=4 {
            let Some(slot) = self.companion_slot(group) else {
                continue;
            };
            let base = rotated_slot_world(slot, self.turntable_yaw_deg);
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut min_depth = f32::INFINITY;
            for dx in [-COMPANION_PICK_RADIUS, COMPANION_PICK_RADIUS] {
                for dy in [0., COMPANION_PICK_HEIGHT] {
                    for dz in [-COMPANION_PICK_RADIUS, COMPANION_PICK_RADIUS] {
                        if let Some(([sx, sy], depth)) =
                            self.project_to_canvas([base[0] + dx, base[1] + dy, base[2] + dz])
                        {
                            min_x = min_x.min(sx);
                            max_x = max_x.max(sx);
                            min_y = min_y.min(sy);
                            max_y = max_y.max(sy);
                            min_depth = min_depth.min(depth);
                        }
                    }
                }
            }
            if (min_x..=max_x).contains(&canvas_pos[0])
                && (min_y..=max_y).contains(&canvas_pos[1])
                && best.is_none_or(|(depth, _)| min_depth < depth)
            {
                best = Some((min_depth, group));
            }
        }
        best.map(|(_, group)| group)
    }
}

pub(crate) struct CarouselScene {
    scene: ComRc<IScene>,
    stage: ComRc<IEntity>,
    companions: [Option<(ComRc<IEntity>, Option<ComRc<IEntity>>)>; 4],
    empty_pointers: [Option<ComRc<IEntity>>; 6],
    target: Option<Box<dyn RenderTarget>>,
    target_size: (u32, u32),
}

impl Drop for CarouselScene {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

fn load_pointer(assets: &AssetManager, name: String) -> Option<ComRc<IEntity>> {
    let file = assets.vfs().open(POINTER_PATH).ok()?;
    create_cvd_entity_from_open_file(
        assets.component_factory(),
        assets.texture_source(),
        std::path::Path::new(POINTER_PATH),
        file,
        name,
        true,
    )
    .ok()
}

fn load_companion(assets: &Rc<AssetManager>, model: &str, name: String) -> Option<ComRc<IEntity>> {
    assets
        .load_role(model, "c01", name.clone(), true)
        .or_else(|| assets.load_role(model, "stand", name, true))
}

impl CarouselScene {
    pub(crate) fn load(assets: &Rc<AssetManager>, carousel: &CarouselState) -> Result<Self> {
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
        let mut lighting = SceneLighting::default();
        lighting.ambient = [0.8, 0.8, 0.8];
        scene.set_lighting(lighting);

        let stage = create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            STAGE_PATH,
            None,
        )?;
        scene.add_entity(stage.clone());

        let mut companions: [Option<(ComRc<IEntity>, Option<ComRc<IEntity>>)>; 4] =
            Default::default();
        for (idx, model) in COMPANION_MODELS.iter().enumerate() {
            let group = idx + 1;
            if carousel.companion_slot(group).is_none() {
                continue;
            }
            if let Some(role) =
                load_companion(assets, model, format!("compose_donate_role_{group}"))
            {
                scene.add_entity(role.clone());
                let pointer = load_pointer(assets, format!("compose_donate_role_ptr_{group}"));
                if let Some(ptr) = &pointer {
                    scene.add_entity(ptr.clone());
                }
                companions[idx] = Some((role, pointer));
            }
        }

        let mut empty_pointers: [Option<ComRc<IEntity>>; 6] = Default::default();
        for (idx, slot_ptr) in empty_pointers.iter_mut().enumerate() {
            let slot = (idx + 1) as u8;
            if carousel.is_slot_empty(slot)
                && let Some(ptr) = load_pointer(assets, format!("compose_donate_empty_ptr_{slot}"))
            {
                scene.add_entity(ptr.clone());
                *slot_ptr = Some(ptr);
            }
        }

        scene.load();
        let mut loaded = Self {
            scene,
            stage,
            companions,
            empty_pointers,
            target: None,
            target_size: (0, 0),
        };
        loaded.sync_transforms(carousel);
        Ok(loaded)
    }

    pub(crate) fn sync_transforms(&mut self, carousel: &CarouselState) {
        let yaw_rad = carousel.turntable_yaw_deg().to_radians();
        {
            let mut pose = Transform::new();
            pose.set_position(&Vec3::new(
                STAGE_ORIGIN[0],
                STAGE_ORIGIN[1],
                STAGE_ORIGIN[2],
            ))
            .rotate_axis_angle(&Vec3::UP, yaw_rad);
            self.stage
                .transform()
                .borrow_mut()
                .set_matrix(*pose.matrix());
        }
        self.stage.update_world_transform(&Transform::new());

        for (idx, entry) in self.companions.iter().enumerate() {
            let group = idx + 1;
            let (Some((role, pointer)), Some(slot)) = (entry, carousel.companion_slot(group))
            else {
                continue;
            };
            let world = rotated_slot_world(slot, carousel.turntable_yaw_deg());
            let role_yaw = if slot == 6 {
                std::f32::consts::FRAC_PI_2
            } else {
                yaw_rad
            };
            {
                let mut pose = Transform::new();
                pose.set_position(&Vec3::new(world[0], world[1], world[2]))
                    .rotate_axis_angle(&Vec3::UP, role_yaw);
                role.transform().borrow_mut().set_matrix(*pose.matrix());
            }
            role.update_world_transform(&Transform::new());

            if let Some(ptr) = pointer {
                let selected = carousel.selected_group() == group;
                ptr.set_visible(selected);
                if selected {
                    let mut pose = Transform::new();
                    pose.set_position(&Vec3::new(world[0], world[1] + POINTER_Y_OFFSET, world[2]))
                        .rotate_axis_angle(&Vec3::UP, yaw_rad);
                    ptr.transform().borrow_mut().set_matrix(*pose.matrix());
                    ptr.update_world_transform(&Transform::new());
                }
            }
        }

        for (idx, ptr) in self.empty_pointers.iter().enumerate() {
            let Some(ptr) = ptr else { continue };
            let slot = (idx + 1) as u8;
            let world = rotated_slot_world(slot, carousel.turntable_yaw_deg());
            {
                let mut pose = Transform::new();
                pose.set_position(&Vec3::new(world[0], world[1] + POINTER_Y_OFFSET, world[2]))
                    .rotate_axis_angle(&Vec3::UP, yaw_rad);
                ptr.transform().borrow_mut().set_matrix(*pose.matrix());
            }
            ptr.update_world_transform(&Transform::new());
        }

        {
            let mut cam = self.scene.camera_mut();
            cam.set_fov43(CAMERA_FOV_RAD);
            cam.set_aspect(800. / 600.);
            cam.set_clip_planes(10., 2000.);
            cam.transform_mut()
                .set_position(&carousel.camera_eye())
                .look_at(&Vec3::new(
                    STAGE_ORIGIN[0],
                    STAGE_ORIGIN[1],
                    STAGE_ORIGIN[2],
                ));
        }
    }

    pub(crate) fn render(
        &mut self,
        ui: &imgui::Ui,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
        carousel: &CarouselState,
        delta_sec: f32,
        origin: [f32; 2],
        scale: f32,
    ) {
        self.sync_transforms(carousel);
        self.scene.update(delta_sec.clamp(0., 0.1));
        let size = [800. * scale, 600. * scale];
        let width = (size[0].round() as u32).max(1);
        let height = (size[1].round() as u32).max(1);
        if self.target.is_none() || self.target_size != (width, height) {
            match assets
                .component_factory()
                .try_create_preview_target(width, height)
            {
                Ok(target) => self.target = Some(target),
                Err(RenderTargetError::Unsupported) => return,
                Err(error) => {
                    log::warn!("allocate donation carousel preview: {error}");
                    return;
                }
            }
            self.target_size = (width, height);
        }
        let target = self.target.as_mut().unwrap();
        target.set_clear_color([0.; 4]);
        if let Err(error) = renderer.try_render_scene_to_target(self.scene.clone(), target.as_mut())
        {
            if !matches!(error, RenderTargetError::SurfaceUnavailable) {
                log::warn!("render donation carousel preview: {error}");
            }
            return;
        }
        ui.get_background_draw_list()
            .add_image(
                imgui::TextureId::new(target.imgui_texture_id() as usize),
                origin,
                [origin[0] + size[0], origin[1] + size[1]],
            )
            .build();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pal3a_party_state(members: &[i32]) -> PersistentState {
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        for &role in members {
            state.party_mut().set_in_team(role, true);
        }
        state
    }

    #[test]
    fn carousel_front_yaw_brings_each_outer_slot_to_front_and_skips_center() {
        assert_eq!(slot_front_yaw_deg(6), None);
        for slot in 1..=5 {
            let yaw = slot_front_yaw_deg(slot).expect("outer slot should have front yaw");
            let [x, y, z] = rotated_slot_world(slot, yaw);
            assert!(x.abs() < 1e-3, "slot {slot} rotated x={x}");
            assert!((y - STAGE_ORIGIN[1]).abs() < 1e-3);
            assert!(z > 0., "slot {slot} rotated z={z} should face +Z");
        }
    }

    #[test]
    fn carousel_rotates_at_retail_90_deg_per_sec_and_stops_within_deadband() {
        let mut state = pal3a_party_state(&[0, 1, 2]);
        state.party_mut().set_formation_slot(1, 1);
        state.party_mut().set_formation_slot(2, 2);
        let mut carousel = CarouselState::new(&state, 1);
        assert!(carousel.is_rotating());
        // Slot 1 starts at 0° and needs 180° at 90°/s -> 2.0s.
        carousel.advance(1.0);
        assert!(carousel.is_rotating());
        carousel.advance(1.0);
        assert!(!carousel.is_rotating());
        assert!((carousel.turntable_yaw_deg() - 180.).abs() < 1e-3);

        // Selecting slot 2 rotates shortest arc from 180° to ~251.87° (~71.87° < 0.8s).
        assert!(carousel.select_group(2));
        assert!(carousel.is_rotating());
        carousel.advance(0.9);
        assert!(!carousel.is_rotating());
        let expected = slot_front_yaw_deg(2).unwrap();
        assert!((carousel.turntable_yaw_deg() - expected).abs() < 1e-3);
    }

    #[test]
    fn carousel_pitch_drag_clamps_to_retail_bounds() {
        let state = pal3a_party_state(&[0, 1]);
        let mut carousel = CarouselState::new(&state, 1);
        assert_eq!(carousel.camera_pitch_deg(), CAMERA_PITCH_INITIAL_DEG);
        carousel.drag_pitch(200.);
        assert_eq!(carousel.camera_pitch_deg(), CAMERA_PITCH_MAX_DEG);
        carousel.drag_pitch(-200.);
        assert_eq!(carousel.camera_pitch_deg(), CAMERA_PITCH_MIN_DEG);
    }

    #[test]
    fn carousel_pick_hits_projected_companion_slot() {
        let mut state = pal3a_party_state(&[0, 1, 2]);
        state.party_mut().set_formation_slot(1, 3);
        state.party_mut().set_formation_slot(2, 4);
        let mut carousel = CarouselState::new(&state, 1);
        carousel.advance(5.0);
        let world = rotated_slot_world(3, carousel.turntable_yaw_deg());
        let (projected, _) = carousel
            .project_to_canvas([world[0], world[1] + 30., world[2]])
            .unwrap();
        assert_eq!(carousel.pick_companion(projected), Some(1));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_compose_donate_carousel_assets_load() {
        let root = std::env::var("PAL3A_ASSET_PATH").expect("PAL3A_ASSET_PATH");
        let vfs = Rc::new(packfs::init_virtual_fs(root, None));
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3A,
        ));
        let mut state = pal3a_party_state(&[0, 1, 2, 3, 4]);
        for role in 1..=4 {
            state.party_mut().set_formation_slot(role, role);
        }
        let carousel = CarouselState::new(&state, 1);
        let loaded = CarouselScene::load(&assets, &carousel).unwrap();
        assert!(loaded.companions.iter().all(Option::is_some));
        assert!(loaded.empty_pointers[4].is_some());
        assert!(loaded.empty_pointers[5].is_some());
    }
}
