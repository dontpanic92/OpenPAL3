use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IScene, IStaticMeshComponent},
    components::mesh::StaticMeshComponent,
    math::{Transform, Vec3},
    rendering::{RenderTarget, RenderTargetError, RenderingEngine},
    scene::{CoreScene, IEntityExt, ISceneExt, SceneLighting},
    ui::{ImmediateUi, UiKey, UiMouseButton},
};

use super::{
    appraisal_art::AppraisalLayout, asset_manager::AssetManager, loaders::pol::create_menu_preview,
    minigames::APPRAISAL_PAIRS,
};
#[cfg(test)]
use crate::compat::rw::math::RenderWareMat44Ext;

const MAGNIFIER_DRAG_POS: [f32; 2] = [203., 187.];
const MAGNIFIER_DRAG_SIZE: [f32; 2] = [400., 346.];
const APPRAISAL_CANVAS_SIZE: [f32; 2] = [800., 600.];
const MAGNIFIER_HALF_WIDTH: f32 = 580.;
// Retail uses the horizontal half-span for the look-at Y offset too.
const MAGNIFIER_CAMERA_Y: f32 = (2. * 346. / APPRAISAL_CANVAS_SIZE[1] - 1.) * MAGNIFIER_HALF_WIDTH;
const STUDY_HALF_WIDTH: f32 = 1180.;
const STUDY_ZOOM_HALF_WIDTH: f32 = 560.;
const STUDY_ZOOM_CAMERA_Y: f32 =
    (2. * 360. / APPRAISAL_CANVAS_SIZE[1] - 1.) * STUDY_ZOOM_HALF_WIDTH;
const STUDY_SLOTS: [[f32; 2]; APPRAISAL_PAIRS.len()] = [
    [-380., 136.],
    [380., 136.],
    [-620., -520.],
    [0., -520.],
    [620., -520.],
];

const COMPARISON_WORLD_UNITS_PER_PIXEL: f32 = 1200. / 800.;
const COMPARISON_SLOT_X: [f32; 2] = [-220., 220.];
const COMPARISON_SLOT_Y: f32 = -80.;
const COMPARISON_CAMERA_Y: f32 = 40.;
const EXHIBIT_CAMERA_Z: f32 = 1600.;
const EXHIBIT_PICK_NEAR: f32 = 50.;

fn load_exhibit_model(assets: &AssetManager, id: u32) -> Result<ComRc<IEntity>> {
    let stats = assets.stats_data();
    let item = stats.item(id).context("missing antique definition")?;
    // Both retail study and comparison load the authored POL from this directory.
    let path = format!(
        "/basedata/basedata/SubGame/Appraise/Exhibit/Data/{}.pol",
        item.model
    );
    create_menu_preview(
        &assets.component_factory(),
        assets.texture_source(),
        &path,
        None,
    )
}

fn set_model_pose(model: &ComRc<IEntity>, pose: &Transform) {
    model.transform().borrow_mut().set_matrix(*pose.matrix());
    model.update_world_transform(&Transform::new());
}

fn exhibit_model_bounds(model: &ComRc<IEntity>) -> Result<(Vec3, Vec3)> {
    let mesh = model
        .get_component(IStaticMeshComponent::uuid())
        .context("missing exhibit mesh")?;
    mesh.inner::<StaticMeshComponent>()
        .model_bounds()
        .context("empty exhibit bounds")
}

fn exhibit_pick_origin(
    layout: AppraisalLayout,
    pointer: [f32; 2],
    world_units_per_pixel: f32,
    camera_y: f32,
) -> Option<Vec3> {
    let [width, height] = APPRAISAL_CANVAS_SIZE;
    let [x, y] = [
        (pointer[0] - layout.origin[0]) / layout.scale,
        (pointer[1] - layout.origin[1]) / layout.scale,
    ];
    if !(0. ..width).contains(&x) || !(0. ..height).contains(&y) {
        return None;
    }
    Some(Vec3::new(
        (x - width / 2.) * world_units_per_pixel,
        camera_y + (height / 2. - y) * world_units_per_pixel,
        EXHIBIT_CAMERA_Z - EXHIBIT_PICK_NEAR,
    ))
}

fn hits_exhibit_bounds(origin: Vec3, [slot_x, slot_y]: [f32; 2], (min, max): (Vec3, Vec3)) -> bool {
    // The ray points down -Z; retail translates the POL bounds without display yaw.
    (min.x..=max.x).contains(&(origin.x - slot_x))
        && (min.y..=max.y).contains(&(origin.y - slot_y))
        && origin.z >= min.z
}

struct Exhibit {
    scene: ComRc<IScene>,
    model: ComRc<IEntity>,
    bounds: (Vec3, Vec3),
}

impl Exhibit {
    fn load(assets: &AssetManager, id: u32) -> Result<Self> {
        let entity = load_exhibit_model(assets, id)?;
        let bounds = exhibit_model_bounds(&entity)?;
        Self::new(entity, bounds)
    }

    fn new(model: ComRc<IEntity>, bounds: (Vec3, Vec3)) -> Result<Self> {
        let (min, max) = bounds;
        let center = Vec3::lerp(&min, &max, 0.5);
        let radius = Vec3::sub(&max, &center).norm();
        ensure!(radius.is_finite() && radius > 0., "invalid exhibit bounds");
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(std::rc::Rc::new(
                crate::openpal3::presentation::Pal3ScenePreparer,
            ));
        scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
        scene.add_entity(model.clone());
        scene.load();
        Ok(Self {
            scene,
            model,
            bounds,
        })
    }

    fn aim_comparison(&self, side: usize, yaw: f32, size: [f32; 2]) {
        let mut pose = Transform::new();
        pose.set_position(&Vec3::new(COMPARISON_SLOT_X[side], COMPARISON_SLOT_Y, 0.))
            .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians());
        set_model_pose(&self.model, &pose);

        let mut camera = self.scene.camera_mut();
        camera.set_aspect(size[0] / size[1]);
        camera.set_orthographic(APPRAISAL_CANVAS_SIZE[1] * COMPARISON_WORLD_UNITS_PER_PIXEL);
        camera
            .transform_mut()
            .set_position(&Vec3::new(0., COMPARISON_CAMERA_Y, EXHIBIT_CAMERA_Z))
            .look_at(&Vec3::new(0., COMPARISON_CAMERA_Y, 0.));
    }

    fn aim_magnifier(&self, orbit: Orbit, size: [f32; 2]) {
        set_model_pose(&self.model, &Transform::new());
        let mut camera = self.scene.camera_mut();
        camera.set_aspect(size[0] / size[1]);
        camera.set_orthographic(
            2. * MAGNIFIER_HALF_WIDTH * APPRAISAL_CANVAS_SIZE[1] / APPRAISAL_CANVAS_SIZE[0],
        );
        // The unshifted POL rotates around its origin. Apply the inverse to
        // the level camera instead; Orbit already negates dx.
        camera
            .transform_mut()
            .set_position(&Vec3::new(0., MAGNIFIER_CAMERA_Y, 1600.))
            .look_at(&Vec3::new(0., MAGNIFIER_CAMERA_Y, 0.))
            .rotate_axis_angle(&Vec3::UP, orbit.yaw.to_radians())
            .rotate_axis_angle(&Vec3::new(1., 0., 0.), (-orbit.pitch).to_radians());
    }
}

#[derive(Clone, Copy, Default)]
struct Orbit {
    yaw: f32,
    pitch: f32,
}

impl Orbit {
    fn rotate(&mut self, [x, y]: [f32; 2]) {
        self.yaw -= x;
        self.pitch += y;
    }

    fn input(&mut self, imm: &ImmediateUi<'_>, id: &str, size: [f32; 2]) {
        let state = imm.invisible_button(id, size);
        if state.active && imm.is_mouse_down() {
            self.rotate(imm.mouse_delta());
        }
    }
}

impl Drop for Exhibit {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct StudyRotation {
    pitch: f32,
    yaw: f32,
}

impl StudyRotation {
    fn add_cursor_delta(&mut self, [dx, dy]: [f32; 2]) {
        self.pitch += dy;
        self.yaw += dx;
    }

    fn apply(self, pose: &mut Transform) {
        pose.rotate_axis_angle_local(&Vec3::UP, self.yaw.to_radians())
            .rotate_axis_angle_local(&Vec3::new(1., 0., 0.), self.pitch.to_radians());
    }
}

struct StudyGallery {
    scene: ComRc<IScene>,
    models: [Option<ComRc<IEntity>>; STUDY_SLOTS.len()],
}

impl StudyGallery {
    fn load(assets: &AssetManager) -> Self {
        Self::new(
            APPRAISAL_PAIRS.map(|(genuine, _)| match load_exhibit_model(assets, genuine) {
                Ok(model) => Some(model),
                Err(error) => {
                    log::warn!("Cannot preview PAL3 Appraisal study antique {genuine}: {error:#}");
                    None
                }
            }),
        )
    }

    fn new(models: [Option<ComRc<IEntity>>; STUDY_SLOTS.len()]) -> Self {
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(std::rc::Rc::new(
                crate::openpal3::presentation::Pal3ScenePreparer,
            ));
        scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
        for model in models.iter().flatten() {
            scene.add_entity(model.clone());
        }
        scene.load();
        Self { scene, models }
    }

    fn prepare(
        &self,
        gallery_yaw: f32,
        zoom_slot: Option<usize>,
        rotation: StudyRotation,
        size: [f32; 2],
    ) {
        for (slot, (model, [x, y])) in self.models.iter().zip(STUDY_SLOTS).enumerate() {
            let Some(model) = model else { continue };
            model.set_visible(zoom_slot.is_none_or(|selected| selected == slot));
            let mut pose = Transform::new();
            if zoom_slot.is_none() {
                pose.set_position(&Vec3::new(x, y, 0.))
                    .rotate_axis_angle_local(&Vec3::UP, gallery_yaw.to_radians());
            } else if zoom_slot == Some(slot) {
                rotation.apply(&mut pose);
            } else {
                continue;
            }
            set_model_pose(model, &pose);
        }

        let (half_width, camera_y) = if zoom_slot.is_some() {
            (STUDY_ZOOM_HALF_WIDTH, STUDY_ZOOM_CAMERA_Y)
        } else {
            (STUDY_HALF_WIDTH, 0.)
        };
        let mut camera = self.scene.camera_mut();
        camera.set_aspect(size[0] / size[1]);
        camera.set_orthographic(
            2. * half_width * APPRAISAL_CANVAS_SIZE[1] / APPRAISAL_CANVAS_SIZE[0],
        );
        camera
            .transform_mut()
            .set_position(&Vec3::new(0., camera_y, EXHIBIT_CAMERA_Z))
            .look_at(&Vec3::new(0., camera_y, 0.));
    }

    fn pick(&self, layout: AppraisalLayout, pointer: [f32; 2]) -> Option<usize> {
        let origin = exhibit_pick_origin(
            layout,
            pointer,
            2. * STUDY_HALF_WIDTH / APPRAISAL_CANVAS_SIZE[0],
            0.,
        )?;
        self.models
            .iter()
            .zip(STUDY_SLOTS)
            .enumerate()
            .find_map(|(slot, (model, translation))| {
                hits_study_model(model.as_ref()?, origin, translation).then_some(slot)
            })
    }

    fn hits_enlarged(&self, layout: AppraisalLayout, pointer: [f32; 2], slot: usize) -> bool {
        let origin = exhibit_pick_origin(
            layout,
            pointer,
            2. * STUDY_ZOOM_HALF_WIDTH / APPRAISAL_CANVAS_SIZE[0],
            STUDY_ZOOM_CAMERA_Y,
        );
        origin
            .zip(self.models[slot].as_ref())
            .is_some_and(|(origin, model)| hits_study_model(model, origin, [0.; 2]))
    }
}

fn hits_study_model(model: &ComRc<IEntity>, origin: Vec3, translation: [f32; 2]) -> bool {
    match exhibit_model_bounds(model) {
        Ok(bounds) => hits_exhibit_bounds(origin, translation, bounds),
        Err(error) => {
            log::warn!(
                "Cannot pick PAL3 Appraisal study exhibit {}: {error:#}",
                model.name()
            );
            false
        }
    }
}

impl Drop for StudyGallery {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

#[derive(Default)]
struct Panel {
    id: Option<u32>,
    exhibit: Option<Exhibit>,
    comparison_target: Option<Box<dyn RenderTarget>>,
}

impl Panel {
    fn select(&mut self, assets: &AssetManager, id: u32) {
        if self.id == Some(id) {
            return;
        }
        self.id = Some(id);
        self.exhibit = match Exhibit::load(assets, id) {
            Ok(exhibit) => Some(exhibit),
            Err(error) => {
                log::warn!("Cannot preview PAL3 Appraisal antique {id}: {error:#}");
                None
            }
        };
    }
}

#[derive(Default)]
pub(super) struct AppraisalPreview {
    panels: [Panel; 2],
    comparison_yaw: f32,
    comparison_target_press: Option<bool>,
    study_gallery: Option<StudyGallery>,
    study_gallery_yaw: f32,
    study_target: Option<Box<dyn RenderTarget>>,
    study_zoom_slot: Option<usize>,
    study_rotation: StudyRotation,
    study_control_owns_press: bool,
    magnifier_target: Option<Box<dyn RenderTarget>>,
    magnifier_orbit: Orbit,
    magnifier_use: Option<u32>,
    study_zoom: bool,
}

fn advance_mode_one_yaw(yaw: f32, delta_sec: f32) -> f32 {
    let delta_sec = if delta_sec >= 0.5 { 0.1 } else { delta_sec };
    // The x87 comparison uses the unrounded sum, not the value stored into the angle field.
    let yaw = f64::from(yaw) + 98. * f64::from(delta_sec);
    if yaw >= 359. { 0. } else { yaw as f32 }
}

fn draw_preview_scene(
    imm: &ImmediateUi<'_>,
    assets: &AssetManager,
    renderer: &mut dyn RenderingEngine,
    scene: &ComRc<IScene>,
    target: &mut Option<Box<dyn RenderTarget>>,
    size: [f32; 2],
    pos: [f32; 2],
) {
    if target.is_none() {
        match assets
            .component_factory()
            .try_create_preview_target(size[0] as u32, size[1] as u32)
        {
            Ok(new_target) => *target = Some(new_target),
            Err(RenderTargetError::Unsupported) => return,
            Err(error) => {
                log::warn!("allocate appraisal preview: {error}");
                return;
            }
        }
    }
    let target = target.as_mut().unwrap();
    target.set_clear_color([0.; 4]);
    if let Err(error) = renderer.try_render_scene_to_target(scene.clone(), target.as_mut()) {
        if !matches!(error, RenderTargetError::SurfaceUnavailable) {
            log::warn!("render appraisal preview: {error}");
        }
        return;
    }
    imm.draw_render_target(target.as_ref(), pos, size);
}

impl AppraisalPreview {
    pub(super) fn is_study_zoomed(&self) -> bool {
        self.study_zoom
    }

    pub(super) fn exit_study_zoom(&mut self) {
        self.study_zoom = false;
        self.set_study_zoom_slot(None);
    }

    pub(super) fn draw_study(
        &mut self,
        imm: &ImmediateUi<'_>,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
        selected: usize,
        layout: AppraisalLayout,
    ) -> bool {
        let zoom_slot = self.study_zoom.then_some(selected);
        self.set_study_zoom_slot(zoom_slot);
        let gallery = self
            .study_gallery
            .get_or_insert_with(|| StudyGallery::load(assets));
        let has_selected = gallery.models[selected].is_some();
        let size = layout.size(APPRAISAL_CANVAS_SIZE);
        gallery.prepare(self.study_gallery_yaw, zoom_slot, self.study_rotation, size);
        draw_preview_scene(
            imm,
            assets,
            renderer,
            &gallery.scene,
            &mut self.study_target,
            size,
            layout.origin,
        );
        has_selected
    }

    fn set_study_zoom_slot(&mut self, zoom_slot: Option<usize>) {
        if self.study_zoom_slot != zoom_slot {
            self.study_zoom_slot = zoom_slot;
            self.study_rotation = StudyRotation::default();
        }
    }

    pub(super) fn study_pointer_input(
        &mut self,
        imm: &ImmediateUi<'_>,
        layout: AppraisalLayout,
    ) -> Option<usize> {
        let left = UiMouseButton::Left;
        let pressed = imm.is_mouse_button_clicked(left);
        if pressed {
            self.study_control_owns_press = imm.is_any_item_hovered() || imm.is_any_item_active();
        }
        // ImGui marks even a non-movable window active when pressing its background.
        // Only a control that owned the press should block later held samples.
        if !imm.is_window_hovered() || imm.is_any_item_hovered() || self.study_control_owns_press {
            return None;
        }
        if self.study_zoom
            && (imm.is_mouse_button_clicked(UiMouseButton::Right)
                || imm.is_key_pressed_no_repeat(UiKey::Escape))
        {
            self.exit_study_zoom();
            return None;
        }
        let gallery = self.study_gallery.as_ref()?;
        let mouse_pos = imm.mouse_pos();
        let mouse_delta = imm.mouse_delta();
        if self.study_zoom {
            if let Some(slot) = self.study_zoom_slot
                && imm.is_mouse_button_down(left)
                && !pressed
                && mouse_delta != [0., 0.]
                && gallery.hits_enlarged(layout, mouse_pos, slot)
            {
                self.study_rotation.add_cursor_delta(mouse_delta);
            }
            return None;
        }
        if !pressed {
            return None;
        }
        let slot = gallery.pick(layout, mouse_pos)?;
        self.study_zoom = true;
        self.set_study_zoom_slot(Some(slot));
        Some(slot)
    }

    fn pick_comparison(&self, layout: AppraisalLayout, pointer: [f32; 2]) -> Option<bool> {
        let origin = exhibit_pick_origin(
            layout,
            pointer,
            COMPARISON_WORLD_UNITS_PER_PIXEL,
            COMPARISON_CAMERA_Y,
        )?;
        self.panels
            .iter()
            .enumerate()
            .rev()
            .find_map(|(side, panel)| {
                hits_exhibit_bounds(
                    origin,
                    [COMPARISON_SLOT_X[side], COMPARISON_SLOT_Y],
                    panel.exhibit.as_ref()?.bounds,
                )
                .then_some(side == 1)
            })
    }

    pub(super) fn comparison_target_click(
        &mut self,
        imm: &ImmediateUi<'_>,
        layout: AppraisalLayout,
        targeting: bool,
    ) -> Option<bool> {
        if !targeting {
            self.comparison_target_press = None;
            return None;
        }
        if imm.is_mouse_button_clicked(UiMouseButton::Left) {
            self.comparison_target_press = imm
                .is_window_hovered()
                .then(|| self.pick_comparison(layout, imm.mouse_pos()))
                .flatten();
        }
        if imm.is_mouse_button_released(UiMouseButton::Left) {
            let pressed = self.comparison_target_press.take()?;
            if imm.is_window_hovered()
                && self.pick_comparison(layout, imm.mouse_pos()) == Some(pressed)
            {
                return Some(pressed);
            }
        }
        None
    }

    pub(super) fn advance_study_gallery_spin(&mut self, delta_sec: f32) {
        self.study_gallery_yaw = advance_mode_one_yaw(self.study_gallery_yaw, delta_sec);
    }

    pub(super) fn advance_comparison_spin(&mut self, delta_sec: f32) {
        self.comparison_yaw = advance_mode_one_yaw(self.comparison_yaw, delta_sec);
    }

    pub(super) fn draw(
        &mut self,
        imm: &ImmediateUi<'_>,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
        ids: &[u32; 2],
        layout: AppraisalLayout,
        magnified: Option<(bool, u32)>,
    ) -> bool {
        let panels = &mut self.panels;
        for (panel, &id) in panels.iter_mut().zip(ids) {
            panel.select(assets, id);
        }
        if let Some((right, use_count)) = magnified {
            let Some(exhibit) = panels[usize::from(right)].exhibit.as_ref() else {
                return false;
            };
            if self.magnifier_use != Some(use_count) {
                self.magnifier_use = Some(use_count);
                self.magnifier_orbit = Orbit::default();
            }
            layout.place(imm, MAGNIFIER_DRAG_POS);
            self.magnifier_orbit
                .input(imm, "##appraisal_zoom", layout.size(MAGNIFIER_DRAG_SIZE));
            // Retail draws into the full viewport, not a crop around the drag area.
            let size = layout.size(APPRAISAL_CANVAS_SIZE);
            exhibit.aim_magnifier(self.magnifier_orbit, size);
            draw_preview_scene(
                imm,
                assets,
                renderer,
                &exhibit.scene,
                &mut self.magnifier_target,
                size,
                layout.origin,
            );
            return true;
        }
        if panels.iter().any(|panel| panel.exhibit.is_none()) {
            return false;
        }
        let size = layout.size(APPRAISAL_CANVAS_SIZE);
        for (index, panel) in panels.iter_mut().enumerate() {
            let Some(exhibit) = &panel.exhibit else {
                continue;
            };
            exhibit.aim_comparison(index, self.comparison_yaw, size);
            draw_preview_scene(
                imm,
                assets,
                renderer,
                &exhibit.scene,
                &mut panel.comparison_target,
                size,
                layout.origin,
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use radiance::{math::Mat44, scene::CoreEntity};

    use super::*;
    use crate::GameType;

    fn exhibit(center: Vec3, radius: f32) -> Exhibit {
        let half = Vec3::new(0., 0., radius);
        Exhibit::new(
            CoreEntity::create("exhibit".into(), true),
            (Vec3::sub(&center, &half), Vec3::add(&center, &half)),
        )
        .unwrap()
    }

    fn comparison_pick_preview() -> AppraisalPreview {
        let mut preview = AppraisalPreview::default();
        for panel in &mut preview.panels {
            panel.exhibit = Some(
                Exhibit::new(
                    CoreEntity::create("exhibit".into(), true),
                    (Vec3::new(-15., -15., -5.), Vec3::new(45., 15., 5.)),
                )
                .unwrap(),
            );
        }
        preview
    }

    #[test]
    fn appraisal_comparison_pick_uses_unspun_bounds_on_the_letterboxed_canvas() {
        let mut preview = comparison_pick_preview();
        let layout = AppraisalLayout::fit([1600., 900.]);
        let size = layout.size(APPRAISAL_CANVAS_SIZE);
        for (side, panel) in preview.panels.iter().enumerate() {
            panel
                .exhibit
                .as_ref()
                .unwrap()
                .aim_comparison(side, 90., size);
        }
        let hit = |point| preview.pick_comparison(layout, layout.position(point));
        assert_eq!(hit([275., 380.]), Some(false));
        assert_eq!(hit([565., 380.]), Some(true));
        assert_eq!(hit([275., 350.]), None); // Inside the former panel, above the box.
        assert_eq!(hit([535., 380.]), None); // Inside the former panel, beside the box.
        assert_eq!(preview.pick_comparison(layout, [199., 570.]), None);

        preview.panels[0].exhibit = None;
        preview.panels[1].exhibit.as_mut().unwrap().bounds.0.z = 1551.;
        preview.panels[1].exhibit.as_mut().unwrap().bounds.1.z = 1560.;
        assert_eq!(
            preview.pick_comparison(layout, layout.position([275., 380.])),
            None
        );
        assert_eq!(
            preview.pick_comparison(layout, layout.position([565., 380.])),
            None
        );
    }

    #[test]
    fn appraisal_comparison_click_requires_press_and_release_on_the_same_model() {
        let mut preview = comparison_pick_preview();
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        let size = APPRAISAL_CANVAS_SIZE;
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        let layout = AppraisalLayout::fit(size);
        let mut frame = |point, down, armed| {
            context.io_mut().add_mouse_pos_event(point);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            let picked = ui
                .window("Appraisal comparison")
                .position([0., 0.], imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .build(|| {
                    radiance::ui::ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                        preview.comparison_target_click(imm, layout, armed)
                    })
                })
                .flatten();
            context.render();
            picked
        };
        let left = [275., 380.];
        let right = [565., 380.];
        let empty = [275., 350.];
        assert_eq!(frame(left, false, false), None);
        assert_eq!(frame(left, true, true), None);
        assert_eq!(frame(left, false, true), Some(false));
        assert_eq!(frame(empty, true, true), None);
        assert_eq!(frame(left, false, true), None);
        assert_eq!(frame(left, true, true), None);
        assert_eq!(frame(right, false, true), None);
        assert_eq!(frame(right, true, true), None);
        assert_eq!(frame(right, false, false), None);
    }

    fn model_view(exhibit: &Exhibit) -> Mat44 {
        let camera = exhibit.scene.camera();
        let view = Mat44::inversed(camera.transform().matrix());
        Mat44::multiplied(&view, exhibit.model.world_transform().matrix())
    }

    #[test]
    fn appraisal_study_projects_all_five_pivots_and_zooms_only_the_selected_slot() {
        let gallery = StudyGallery::new(std::array::from_fn(|slot| {
            Some(CoreEntity::create(format!("antique {slot}"), true))
        }));
        let layout = AppraisalLayout::fit([1600., 900.]);
        let size @ [width, height] = layout.size(APPRAISAL_CANVAS_SIZE);
        let assert_projection = |slot: usize, origin: [f32; 2], world_per_100px, eye_y: f32| {
            let camera = gallery.scene.camera();
            assert_eq!(camera.projection_matrix()[3], [0., 0., 0., 1.]);
            let eye = camera.transform().position();
            assert!((eye.y - eye_y).abs() < 0.001 && eye.x == 0. && eye.z == 1600.);
            let model = gallery.models[slot].as_ref().unwrap();
            let view = Mat44::inversed(camera.transform().matrix());
            let model_view = Mat44::multiplied(&view, model.world_transform().matrix());
            let clip = Mat44::multiplied(camera.projection_matrix(), &model_view);
            for depth in [-100., 100.] {
                for (offset, expected) in [
                    (0., origin),
                    (world_per_100px, [origin[0] + 100., origin[1] - 100.]),
                ] {
                    let [x, y, _] = clip.transform_renderware_point([offset, offset, depth]);
                    let [expected_x, expected_y] = layout.position(expected);
                    assert!((layout.origin[0] + (1. + x) * width / 2. - expected_x).abs() < 0.001);
                    assert!((layout.origin[1] + (1. - y) * height / 2. - expected_y).abs() < 0.001);
                }
            }
        };
        let origins = [
            [271.186_44, 253.898_3],
            [528.813_54, 253.898_3],
            [189.830_5, 476.271_18],
            [400., 476.271_18],
            [610.169_5, 476.271_18],
        ];
        let assert_gallery = || {
            assert_eq!(gallery.scene.visible_entities().len(), origins.len());
            for (slot, origin) in origins.into_iter().enumerate() {
                assert_projection(slot, origin, 295., 0.);
            }
        };
        gallery.prepare(0., None, StudyRotation::default(), size);
        assert_gallery();
        for selected in 0..origins.len() {
            gallery.prepare(0., Some(selected), StudyRotation::default(), size);
            let visible = gallery.scene.visible_entities();
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].name(), format!("antique {selected}"));
            assert_projection(selected, [400., 380.], 140., 112.);
        }
        gallery.prepare(0., None, StudyRotation::default(), size);
        assert_gallery();
    }

    #[test]
    fn appraisal_gallery_spins_all_slots_and_keeps_time_while_enlarged() {
        let gallery = StudyGallery::new(std::array::from_fn(|slot| {
            Some(CoreEntity::create(format!("antique {slot}"), true))
        }));
        let mut preview = AppraisalPreview::default();
        let assert_gallery_yaw = |degrees: f32| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            for (model, [x, y]) in gallery.models.iter().flatten().zip(STUDY_SLOTS) {
                let pose = model.world_transform();
                let origin = pose.matrix().transform_renderware_point([0.; 3]);
                let nose = pose.matrix().transform_renderware_point([0., 0., 100.]);
                assert_eq!(origin, [x, y, 0.]);
                assert!((nose[0] - x - 100. * sin).abs() < 0.001);
                assert_eq!(nose[1], y);
                assert!((nose[2] - 100. * cos).abs() < 0.001);
            }
        };
        let size = APPRAISAL_CANVAS_SIZE;
        let rotation = StudyRotation::default();
        gallery.prepare(preview.study_gallery_yaw, None, rotation, size);
        assert_gallery_yaw(0.);
        preview.advance_study_gallery_spin(0.25);
        gallery.prepare(preview.study_gallery_yaw, None, rotation, size);
        assert_gallery_yaw(24.5);

        for delta in [0.5, 0.125] {
            preview.advance_study_gallery_spin(delta);
            gallery.prepare(preview.study_gallery_yaw, Some(2), rotation, size);
            let visible = gallery.scene.visible_entities();
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].name(), "antique 2");
            assert_eq!(
                visible[0].world_transform().matrix().floats(),
                Mat44::new_identity().floats()
            );
        }
        gallery.prepare(preview.study_gallery_yaw, None, rotation, size);
        assert_gallery_yaw(46.55);

        preview.study_gallery_yaw = 334.5;
        preview.advance_study_gallery_spin(0.25);
        assert_eq!(preview.study_gallery_yaw, 0.);
        preview.study_gallery_yaw = 350.;
        preview.advance_study_gallery_spin(0.25);
        gallery.prepare(preview.study_gallery_yaw, None, rotation, size);
        assert_gallery_yaw(0.);
        assert_eq!(preview.comparison_yaw, 0.);
    }

    #[test]
    fn appraisal_enlarged_study_applies_accumulated_pitch_before_yaw() {
        let gallery = StudyGallery::new(std::array::from_fn(|slot| {
            (slot == 2).then(|| CoreEntity::create("antique".into(), true))
        }));
        let mut rotation = StudyRotation::default();
        rotation.add_cursor_delta([450., 160.]);
        rotation.add_cursor_delta([-30., -40.]);
        assert_eq!(
            rotation,
            StudyRotation {
                pitch: 120.,
                yaw: 420.
            }
        );
        gallery.prepare(80., None, rotation, APPRAISAL_CANVAS_SIZE);
        gallery.prepare(123., Some(2), rotation, APPRAISAL_CANVAS_SIZE);
        let model = gallery.models[2].as_ref().unwrap();
        let pose = model.world_transform();
        assert_eq!(pose.matrix().transform_renderware_point([0.; 3]), [0.; 3]);
        // +120 degrees around X, then +60 around Y (420 modulo a turn).
        for (axis, expected) in [
            ([1., 0., 0.], [0.5, 0., -0.866_025_4]),
            ([0., 0., 1.], [-0.433_012_7, -0.866_025_4, -0.25]),
        ] {
            let actual = pose.matrix().transform_renderware_point(axis);
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| (a - b).abs() < 0.001)
            );
        }
    }

    #[test]
    fn appraisal_magnifier_matches_retail_pixel_scale_without_perspective() {
        let exhibit = exhibit(Vec3::new_zeros(), 100.);
        let size = AppraisalLayout::fit([1600., 900.]).size(APPRAISAL_CANVAS_SIZE);
        exhibit.aim_magnifier(Orbit::default(), size);
        let projection = *exhibit.scene.camera().projection_matrix();
        // A 145-unit offset projects to 100 authored pixels on either axis.
        assert!((projection[0][0] * 145. * 400. - 100.).abs() < 0.001);
        assert!((projection[1][1] * 145. * 300. - 100.).abs() < 0.001);
        assert_eq!(projection[3], [0., 0., 0., 1.]);
    }

    #[test]
    fn appraisal_comparison_preserves_retail_pixel_scale_at_different_depths() {
        let exhibit = exhibit(Vec3::new(16., 5., -13.), 100.);
        let layout = AppraisalLayout::fit([1600., 900.]);
        let [width, height] = APPRAISAL_CANVAS_SIZE;
        for side in 0..2 {
            exhibit.aim_comparison(side, 0., layout.size(APPRAISAL_CANVAS_SIZE));
            let projection = *exhibit.scene.camera().projection_matrix();
            for depth in [-100., -400.] {
                let [x, y, _] = projection.transform_renderware_point([150., 150., depth]);
                let w = projection[3][2] * depth + projection[3][3];
                assert!((x / w * width / 2. - 100.).abs() < 0.001);
                assert!((y / w * height / 2. - 100.).abs() < 0.001);
            }
        }
    }

    #[test]
    fn appraisal_comparison_projects_both_pol_origins_at_the_retail_slots() {
        let exhibit = exhibit(Vec3::new(16., 5., -13.), 100.);
        for viewport in [[800., 600.], [1600., 900.]] {
            let layout = AppraisalLayout::fit(viewport);
            let [left, top] = layout.origin;
            let [width, height] = layout.size(APPRAISAL_CANVAS_SIZE);
            for (side, authored_origin) in [[760. / 3., 380.], [1640. / 3., 380.]]
                .into_iter()
                .enumerate()
            {
                let [expected_x, expected_y] = layout.position(authored_origin);
                for yaw in [0., 45.] {
                    exhibit.aim_comparison(side, yaw, [width, height]);
                    let model_view = model_view(&exhibit);
                    let camera = exhibit.scene.camera();
                    let [x, y, _] = Mat44::multiplied(camera.projection_matrix(), &model_view)
                        .transform_renderware_point([0.; 3]);
                    assert!((left + (1. + x) * width / 2. - expected_x).abs() < 0.001);
                    assert!((top + (1. - y) * height / 2. - expected_y).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn appraisal_comparison_clips_to_canvas_not_side_rectangles() {
        let exhibit = exhibit(Vec3::new_zeros(), 100.);
        for (side, cross_seam_x, origin_x) in [(0, 410., 760. / 3.), (1, 390., 1640. / 3.)] {
            exhibit.aim_comparison(side, 0., APPRAISAL_CANVAS_SIZE);
            let model_view = model_view(&exhibit);
            let camera = exhibit.scene.camera();
            let clip = Mat44::multiplied(camera.projection_matrix(), &model_view);
            let project = |x: f32, y: f32| {
                clip.transform_renderware_point([(x - origin_x) * 1.5, (380. - y) * 1.5, 0.])
            };
            for (x, y) in [(cross_seam_x, 380.), (1., 1.), (799., 599.)] {
                let [x, y, z] = project(x, y);
                assert!(x.abs() < 1. && y.abs() < 1. && z.abs() < 1.);
            }
            assert!(project(-1., 380.)[0] < -1.);
            assert!(project(801., 380.)[0] > 1.);
            assert!(project(origin_x, -1.)[1] > 1.);
            assert!(project(origin_x, 601.)[1] < -1.);
        }
    }

    #[test]
    fn appraisal_comparison_camera_matches_retail_independent_of_bounds_and_spin() {
        for exhibit in [
            exhibit(Vec3::new(16., 5., -13.), 100.),
            exhibit(Vec3::new(-8., 21., 3.), 300.),
        ] {
            for (side, yaw) in [(0, 0.), (1, 90.)] {
                exhibit.aim_comparison(side, yaw, APPRAISAL_CANVAS_SIZE);
                let transform = *exhibit.scene.camera().transform().matrix();
                assert_eq!(
                    transform.transform_renderware_point([0.; 3]),
                    [0., 40., 1600.]
                );
                let view = Mat44::inversed(&transform);
                for (point, expected) in [
                    ([0., 40., 0.], [0., 0., -1600.]),
                    ([1., 41., 1.], [1., 1., -1599.]),
                ] {
                    assert_eq!(view.transform_renderware_point(point), expected);
                }
            }
        }
    }

    #[test]
    fn appraisal_comparison_spin_uses_frame_delta_and_discards_wrap_overshoot() {
        let mut preview = AppraisalPreview::default();
        assert_eq!(preview.comparison_yaw, 0.);
        preview.advance_comparison_spin(0.125);
        preview.advance_comparison_spin(0.25);
        assert_eq!(preview.comparison_yaw, 36.75);
        preview.advance_comparison_spin(0.5);
        assert!((preview.comparison_yaw - 46.55).abs() < 0.0001);

        for (start, expected) in [(334.25, 358.75), (334.5, 0.), (335., 0.)] {
            preview.comparison_yaw = start;
            preview.advance_comparison_spin(0.25);
            assert_eq!(preview.comparison_yaw, expected);
        }
        preview.advance_comparison_spin(0.25);
        assert_eq!(preview.comparison_yaw, 24.5);

        preview.comparison_yaw = f32::from_bits(359_f32.to_bits() - 1);
        preview.advance_comparison_spin(0.000_000_25);
        assert_eq!(preview.comparison_yaw, 359.);
        preview.advance_comparison_spin(0.);
        assert_eq!(preview.comparison_yaw, 0.);
    }

    #[test]
    fn appraisal_comparison_spin_turns_both_slots_without_moving_their_origins() {
        let exhibit = exhibit(Vec3::new_zeros(), 100.);
        for side in 0..2 {
            let view = |yaw| {
                exhibit.aim_comparison(side, yaw, APPRAISAL_CANVAS_SIZE);
                model_view(&exhibit)
            };
            let unspun = view(0.);
            let spun = view(90.);
            let origin = unspun.transform_renderware_point([0.; 3]);
            assert_eq!(
                unspun.transform_renderware_point([0., 0., 100.]),
                [origin[0], origin[1], origin[2] + 100.]
            );
            let expected = [origin[0] + 100., origin[1], origin[2]];
            for (a, e) in spun
                .transform_renderware_point([0.; 3])
                .into_iter()
                .zip(origin)
            {
                assert!((a - e).abs() < 0.001);
            }
            for (a, e) in spun
                .transform_renderware_point([0., 0., 100.])
                .into_iter()
                .zip(expected)
            {
                assert!((a - e).abs() < 0.001);
            }
        }
    }

    #[test]
    fn appraisal_comparison_pose_does_not_leak_into_magnifier() {
        let exhibit = exhibit(Vec3::new(16., 5., -13.), 100.);
        exhibit.aim_comparison(0, 90., APPRAISAL_CANVAS_SIZE);
        exhibit.aim_magnifier(Orbit::default(), APPRAISAL_CANVAS_SIZE);
        assert_eq!(
            exhibit.model.world_transform().matrix().floats(),
            Mat44::new_identity().floats()
        );
    }

    #[test]
    fn appraisal_magnifier_rest_view_preserves_the_authored_model_offset() {
        let exhibit = exhibit(Vec3::new(16., 5., -13.), 100.);
        exhibit.aim_magnifier(Orbit::default(), APPRAISAL_CANVAS_SIZE);
        let view = Mat44::inversed(exhibit.scene.camera().transform().matrix());
        let origin = view.transform_renderware_point([0., 0., 0.]);
        let center = view.transform_renderware_point([16., 5., -13.]);
        assert_eq!(origin[2], -1600.);
        for (i, offset) in [16., 5., -13.].into_iter().enumerate() {
            assert!((center[i] - origin[i] - offset).abs() < 0.001);
        }
    }

    #[test]
    fn appraisal_magnifier_projects_the_pivot_at_the_retail_canvas_position() {
        let exhibit = exhibit(Vec3::new(16., 5., -13.), 100.);
        for (viewport, expected) in [
            ([800., 600.], [400., 1084. / 3.]),
            ([1600., 900.], [800., 542.]),
        ] {
            let layout = AppraisalLayout::fit(viewport);
            let [left, top] = layout.origin;
            let [width, height] = layout.size(APPRAISAL_CANVAS_SIZE);
            let [drag_width, drag_height] = layout.size(MAGNIFIER_DRAG_SIZE);
            let mut orbit = Orbit::default();
            for delta in [[0., 0.], [drag_width / 5., drag_height / 7.]] {
                orbit.rotate(delta);
                exhibit.aim_magnifier(orbit, [width, height]);
                let camera = exhibit.scene.camera();
                let view = Mat44::inversed(camera.transform().matrix());
                let [x, y, _] = Mat44::multiplied(camera.projection_matrix(), &view)
                    .transform_renderware_point([0.; 3]);
                assert!((left + (1. + x) * width / 2. - expected[0]).abs() < 0.001);
                assert!((top + (1. - y) * height / 2. - expected[1]).abs() < 0.001);
            }
        }
    }

    #[test]
    fn appraisal_magnifier_clips_at_canvas_edges_not_drag_bounds() {
        let exhibit = exhibit(Vec3::new_zeros(), 100.);
        exhibit.aim_magnifier(Orbit::default(), APPRAISAL_CANVAS_SIZE);
        let camera = exhibit.scene.camera();
        let view = Mat44::inversed(camera.transform().matrix());
        let clip = Mat44::multiplied(camera.projection_matrix(), &view);
        // This X=650, Y=121⅓ point was outside the old crop but is inside the native view.
        let [x, y, _] = clip.transform_renderware_point([362.5, 348., 0.]);
        assert!((x - 0.625).abs() < 0.001 && (y - 0.595_556).abs() < 0.001);
        let [x, y, _] = clip.transform_renderware_point([581., 525., 0.]);
        assert!(x > 1. && y > 1.);
    }

    #[test]
    fn appraisal_magnifier_drag_uses_one_degree_per_pointer_pixel() {
        let mut orbit = Orbit::default();
        orbit.rotate([1., -1.]);
        assert_eq!((orbit.pitch, orbit.yaw), (-1., -1.));
        orbit.rotate([-5., 8.]);
        assert_eq!((orbit.pitch, orbit.yaw), (7., 4.));
        orbit.rotate([365., 0.]);
        assert_eq!(orbit.yaw, -361.);
    }

    #[test]
    fn appraisal_magnifier_pitch_crosses_both_former_clamp_edges() {
        for sign in [-1., 1.] {
            let mut orbit = Orbit::default();
            orbit.rotate([0., sign * 84.]);
            for expected in [85., 86.] {
                orbit.rotate([0., sign]);
                assert_eq!(orbit.pitch, sign * expected);
            }
            orbit.rotate([0., sign * 275.]);
            assert_eq!(orbit.pitch, sign * 361.);
            orbit.rotate([0., -sign]);
            assert_eq!(orbit.pitch, sign * 360.);
        }
    }

    #[test]
    fn appraisal_magnifier_drag_rotates_about_positive_model_axes_in_retail_order() {
        let exhibit = exhibit(Vec3::new(20., -15., 10.), 100.);
        let model_rotation = |delta| {
            let mut orbit = Orbit::default();
            exhibit.aim_magnifier(orbit, APPRAISAL_CANVAS_SIZE);
            let rest_pose = *exhibit.scene.camera().transform().matrix();
            orbit.rotate(delta);
            exhibit.aim_magnifier(orbit, APPRAISAL_CANVAS_SIZE);
            let camera = exhibit.scene.camera();
            Mat44::multiplied(&rest_pose, &Mat44::inversed(camera.transform().matrix()))
        };
        let assert_point = |actual: [f32; 3], expected: [f32; 3]| {
            for (a, e) in actual.into_iter().zip(expected) {
                assert!((a - e).abs() < 0.001, "{actual:?} != {expected:?}");
            }
        };
        let right = model_rotation([90., 0.]);
        assert_point(
            right.transform_renderware_point([1., 0., 0.]),
            [0., 0., -1.],
        );
        let down = model_rotation([0., 30.]);
        let cos_30 = 30_f32.to_radians().cos();
        assert_point(
            down.transform_renderware_point([0., 0., 1.]),
            [0., -0.5, cos_30],
        );
        let diagonal = model_rotation([90., 30.]);
        assert_point(
            diagonal.transform_renderware_point([0., 0., 1.]),
            [cos_30, -0.5, 0.],
        );
        assert_point(diagonal.transform_renderware_point([0.; 3]), [0.; 3]);
    }

    fn retail_appraisal_assets() -> AssetManager {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            GameType::PAL3,
        )
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_gallery_click_opens_the_hit_slot_without_capturing_controls() {
        let assets = retail_appraisal_assets();
        let gallery = StudyGallery::load(&assets);
        let display = [1600., 900.];
        let layout = AppraisalLayout::fit(display);
        gallery.prepare(
            90.,
            None,
            StudyRotation::default(),
            layout.size(APPRAISAL_CANVAS_SIZE),
        );
        let stats = assets.stats_data();
        let hits = [6025, 6021, 6023, 6010, 6001].map(|id| {
            let slot = APPRAISAL_PAIRS
                .iter()
                .position(|&(genuine, _)| genuine == id)
                .unwrap();
            let model = gallery.models[slot].as_ref().unwrap();
            let file_stem = &stats.item(id).unwrap().model;
            assert!(model.name().ends_with(&format!("/{file_stem}.pol")));
            let (min, max) = exhibit_model_bounds(model).unwrap();
            let center = Vec3::lerp(&min, &max, 0.5);
            let [x, y] = STUDY_SLOTS[slot];
            layout.position([400. + (center.x + x) / 2.95, 300. - (center.y + y) / 2.95])
        });
        let mut preview = AppraisalPreview {
            study_gallery: Some(gallery),
            ..Default::default()
        };
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = display;
        context.fonts().build_rgba32_texture();
        let mut checkbox = false;
        let mut frame = |point: [f32; 2], down, reopen_gallery, control: Option<&str>| {
            if reopen_gallery {
                preview.study_zoom = false;
            }
            context.io_mut().add_mouse_pos_event(point);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            let result = ui
                .window("Appraisal study")
                .position(layout.origin, imgui::Condition::Always)
                .size(layout.size(APPRAISAL_CANVAS_SIZE), imgui::Condition::Always)
                .build(|| {
                    if let Some(control) = control {
                        // Deliberately overlap a model to exercise UI priority.
                        ui.set_cursor_screen_pos([point[0] - 4., point[1] - 4.]);
                        match control {
                            "list" => {
                                ui.selectable_config("List item").size([80., 30.]).build();
                            }
                            "zoom" => {
                                ui.checkbox("Zoom", &mut checkbox);
                            }
                            _ => {
                                ui.button_with_size("Start", [80., 30.]);
                            }
                        }
                    }
                    radiance::ui::ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                        preview.study_pointer_input(imm, layout)
                    })
                })
                .flatten();
            context.render();
            (result, preview.study_zoom)
        };
        let empty = layout.position([400., 160.]);
        assert_eq!(frame(empty, false, false, None), (None, false));
        assert_eq!(frame(empty, true, false, None), (None, false));
        assert_eq!(frame(hits[0], true, false, None), (None, false));
        for (slot, hit) in hits.into_iter().enumerate() {
            assert_eq!(frame(hit, false, true, None), (None, false));
            assert_eq!(frame(hit, true, false, None), (Some(slot), true));
        }
        assert_eq!(frame(hits[0], false, false, None), (None, true));
        assert_eq!(frame(hits[0], true, false, None), (None, true));
        for control in ["list", "zoom", "start"] {
            assert_eq!(frame(hits[0], false, true, Some(control)), (None, false));
            assert_eq!(frame(hits[0], true, false, Some(control)), (None, false));
        }
        let outside = [layout.origin[0] - 1., layout.position([0., 300.])[1]];
        assert_eq!(frame(outside, false, false, None), (None, false));
        assert_eq!(frame(outside, true, false, None), (None, false));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_enlarged_study_rotates_only_on_held_hits() {
        let gallery = StudyGallery::load(&retail_appraisal_assets());
        let display = [1600., 900.];
        let layout = AppraisalLayout::fit(display);
        let (min, max) = exhibit_model_bounds(gallery.models[0].as_ref().unwrap()).unwrap();
        let center = Vec3::lerp(&min, &max, 0.5);
        let [x, y] = layout.position([400. + center.x / 1.4, 380. - center.y / 1.4]);
        let hit = [x.floor(), y.floor()];
        let miss = layout.position([760., 120.]);
        assert!(gallery.hits_enlarged(layout, hit, 0));
        assert!(!gallery.hits_enlarged(layout, miss, 0));
        let mut preview = AppraisalPreview {
            study_gallery: Some(gallery),
            study_gallery_yaw: 88.,
            ..Default::default()
        };
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = display;
        context.fonts().build_rgba32_texture();
        let mut frame = |point, down, zoom_slot: Option<usize>, over_control| {
            preview.study_zoom = zoom_slot.is_some();
            preview.set_study_zoom_slot(zoom_slot);
            context.io_mut().add_mouse_pos_event(point);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            ui.window("Appraisal enlarged study")
                .position(layout.origin, imgui::Condition::Always)
                .size(layout.size(APPRAISAL_CANVAS_SIZE), imgui::Condition::Always)
                .build(|| {
                    if over_control {
                        ui.set_cursor_screen_pos([x - 6., y - 6.]);
                        ui.button_with_size("Start", [80., 30.]);
                    }
                    assert_eq!(
                        radiance::ui::ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                            preview.study_pointer_input(imm, layout)
                        }),
                        None
                    );
                });
            context.render();
            assert_eq!(preview.study_gallery_yaw, 88.);
            preview.study_rotation
        };
        let zoom = Some(0);
        let rest = StudyRotation::default();
        assert_eq!(frame(miss, false, zoom, false), rest);
        assert_eq!(frame(hit, true, zoom, false), rest); // First press, even with motion.
        let moved = StudyRotation {
            pitch: -1.,
            yaw: 2.,
        };
        assert_eq!(frame([hit[0] + 2., hit[1] - 1.], true, zoom, false), moved);
        assert_eq!(frame(miss, true, zoom, false), moved);
        assert_eq!(frame(miss, false, zoom, false), moved);
        assert_eq!(frame(miss, true, zoom, false), moved);
        let reentered = StudyRotation {
            pitch: moved.pitch + hit[1] - miss[1],
            yaw: moved.yaw + hit[0] - miss[0],
        };
        assert_eq!(frame(hit, true, zoom, false), reentered); // No press capture required.
        assert_eq!(frame(hit, false, zoom, true), reentered);
        assert_eq!(frame(hit, true, zoom, true), reentered);
        assert_eq!(
            frame([hit[0] + 2., hit[1] - 1.], true, zoom, false),
            reentered
        );
        assert_eq!(frame(hit, false, None, false), rest);
        assert_eq!(frame(hit, false, zoom, false), rest);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_exhibits_load_both_models_for_each_pair() {
        use mini_fs::StoreExt;
        use std::io::BufReader;

        let assets = retail_appraisal_assets();
        let gallery = StudyGallery::load(&assets);
        gallery.prepare(0., None, StudyRotation::default(), APPRAISAL_CANVAS_SIZE);
        let visible = gallery.scene.visible_entities();
        let retail_ids = [6025, 6021, 6023, 6010, 6001];
        assert_eq!(visible.len(), retail_ids.len());
        let stats = assets.stats_data();
        for (model, id) in visible.iter().zip(retail_ids) {
            let file_stem = &stats.item(id).unwrap().model;
            assert!(model.name().ends_with(&format!("/{file_stem}.pol")));
        }
        let texture_names = |exhibit: &Exhibit| {
            let entity = &exhibit.scene.entities()[0];
            let mesh = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
            let geometries = mesh.inner::<StaticMeshComponent>().get_geometries();
            geometries
                .iter()
                .flat_map(|geometry| geometry.material.textures())
                .map(|texture| texture.name().to_owned())
                .collect::<Vec<_>>()
        };
        for (genuine, fake) in APPRAISAL_PAIRS {
            let genuine = Exhibit::load(&assets, genuine).unwrap();
            let fake = Exhibit::load(&assets, fake).unwrap();
            assert!(!texture_names(&genuine).is_empty());
            assert!(!texture_names(&fake).is_empty());
            assert_ne!(texture_names(&genuine), texture_names(&fake));
            let mut preview = AppraisalPreview::default();
            for (panel, exhibit) in preview.panels.iter_mut().zip([genuine, fake]) {
                let file = assets.vfs().open(exhibit.model.name()).unwrap();
                let pol = fileformats::pol::read_pol(&mut BufReader::new(file)).unwrap();
                assert_eq!(pol.meshes.len(), 1, "{}", exhibit.model.name());
                panel.exhibit = Some(exhibit);
            }
            let layout = AppraisalLayout::fit(APPRAISAL_CANVAS_SIZE);
            for (side, panel) in preview.panels.iter().enumerate() {
                let (min, max) = panel.exhibit.as_ref().unwrap().bounds;
                let center = Vec3::lerp(&min, &max, 0.5);
                let point = [
                    400. + (center.x + COMPARISON_SLOT_X[side]) / COMPARISON_WORLD_UNITS_PER_PIXEL,
                    300. - (center.y + COMPARISON_SLOT_Y - COMPARISON_CAMERA_Y)
                        / COMPARISON_WORLD_UNITS_PER_PIXEL,
                ];
                assert_eq!(preview.pick_comparison(layout, point), Some(side == 1));
            }
            let left = preview.panels[0].exhibit.as_ref().unwrap();
            let right = preview.panels[1].exhibit.as_ref().unwrap();
            assert!(
                left.bounds.1.x + COMPARISON_SLOT_X[0] < right.bounds.0.x + COMPARISON_SLOT_X[1]
            );
        }
    }
}
