use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::{IScene, IStaticMeshComponent},
    components::mesh::StaticMeshComponent,
    math::Vec3,
    rendering::{RenderTarget, RenderingEngine},
    scene::{CoreScene, ISceneExt, SceneLighting},
};

use super::{asset_manager::AssetManager, loaders::pol::create_menu_preview};

const SIZE: [f32; 2] = [208., 152.];
const MAGNIFIER_SIZE: [f32; 2] = [312., 228.];

struct Exhibit {
    scene: ComRc<IScene>,
    center: Vec3,
    radius: f32,
}

impl Exhibit {
    fn load(assets: &AssetManager, id: u32) -> Result<Self> {
        let stats = assets.stats_data();
        let item = stats.item(id).context("missing antique definition")?;
        // PAL3 0x526318–0x52638c uses each item's model in the exhibit directory.
        let path = format!(
            "/basedata/basedata/SubGame/Appraise/Exhibit/Data/{}.pol",
            item.model
        );
        let entity = create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            &path,
            None,
        )?;
        let mesh = entity
            .get_component(IStaticMeshComponent::uuid())
            .context("missing exhibit mesh")?;
        let (min, max) = mesh
            .inner::<StaticMeshComponent>()
            .model_bounds()
            .context("empty exhibit bounds")?;
        let center = Vec3::lerp(&min, &max, 0.5);
        let radius = Vec3::sub(&max, &center).norm();
        ensure!(radius.is_finite() && radius > 0., "invalid exhibit bounds");
        let scene = CoreScene::create();
        scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
        scene.add_entity(entity);
        scene.load();
        Ok(Self {
            scene,
            center,
            radius,
        })
    }

    fn aim(&self, radius: f32, orbit: Orbit, zoom: bool, size: [f32; 2]) {
        let eye = Vec3::add(&self.center, &orbit.offset(radius * 2.8 + 10.));
        let mut camera = self.scene.camera_mut();
        camera.set_aspect(size[0] / size[1]);
        camera.set_fov43(if zoom { 24_f32 } else { 48_f32 }.to_radians());
        camera
            .transform_mut()
            .set_position(&eye)
            .look_at(&self.center);
    }
}

#[derive(Clone, Copy)]
struct Orbit {
    yaw: f32,
    pitch: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            yaw: 0.,
            pitch: 12.,
        }
    }
}

impl Orbit {
    fn rotate(&mut self, [x, y]: [f32; 2], width: f32) {
        let scale = 180. / width;
        self.yaw = (self.yaw - x * scale).rem_euclid(360.);
        self.pitch = (self.pitch + y * scale).clamp(-85., 85.);
    }

    fn offset(self, distance: f32) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.to_radians().sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.to_radians().sin_cos();
        Vec3::scalar_mul(
            distance,
            &Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch),
        )
    }

    fn input(&mut self, ui: &imgui::Ui, id: &str, size: [f32; 2]) -> [f32; 2] {
        let pos = ui.cursor_screen_pos();
        ui.invisible_button(id, size);
        if ui.is_item_active() && ui.is_mouse_dragging(imgui::MouseButton::Left) {
            self.rotate(ui.io().mouse_delta, size[0]);
        }
        pos
    }
}

impl Drop for Exhibit {
    fn drop(&mut self) {
        self.scene.unload();
    }
}

#[derive(Default)]
struct Panel {
    id: Option<u32>,
    exhibit: Option<Exhibit>,
    target: Option<Box<dyn RenderTarget>>,
    orbit: Orbit,
}

impl Panel {
    fn select(&mut self, assets: &AssetManager, id: u32) {
        if self.id == Some(id) {
            return;
        }
        self.id = Some(id);
        self.orbit = Orbit::default();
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
    magnifier_target: Option<Box<dyn RenderTarget>>,
    magnifier_orbit: Orbit,
    magnifier_use: Option<u32>,
    study_zoom: bool,
}

fn draw_exhibit(
    ui: &imgui::Ui,
    assets: &AssetManager,
    renderer: &mut dyn RenderingEngine,
    exhibit: &Exhibit,
    target: &mut Option<Box<dyn RenderTarget>>,
    size: [f32; 2],
    pos: [f32; 2],
    backdrop: Option<imgui::TextureId>,
) {
    let target = target.get_or_insert_with(|| {
        assets
            .component_factory()
            .create_render_target(size[0] as u32, size[1] as u32)
    });
    target.set_clear_color(if backdrop.is_some() {
        [0.; 4]
    } else {
        [0.12, 0.10, 0.09, 1.]
    });
    renderer.render_scene_to_target(exhibit.scene.clone(), target.as_mut());
    let end = [pos[0] + size[0], pos[1] + size[1]];
    let list = ui.get_window_draw_list();
    if let Some(backdrop) = backdrop {
        list.add_image(backdrop, pos, end).build();
    }
    list.add_image(
        imgui::TextureId::new(target.imgui_texture_id() as usize),
        pos,
        end,
    )
    .build();
}

impl AppraisalPreview {
    pub(super) fn draw(
        &mut self,
        ui: &imgui::Ui,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
        ids: &[u32],
        magnified: Option<(bool, u32, Option<imgui::TextureId>)>,
    ) -> bool {
        let panels = &mut self.panels[..ids.len()];
        for (panel, &id) in panels.iter_mut().zip(ids) {
            panel.select(assets, id);
        }
        if let Some((right, use_count, backdrop)) = magnified {
            let Some(exhibit) = panels[usize::from(right)].exhibit.as_ref() else {
                return false;
            };
            if self.magnifier_use != Some(use_count) {
                self.magnifier_use = Some(use_count);
                self.magnifier_orbit = Orbit::default();
            }
            // Retail accumulates X and Y mouse motion in the zoom view (0x526f61).
            let pos = self
                .magnifier_orbit
                .input(ui, "##appraisal_zoom", MAGNIFIER_SIZE);
            exhibit.aim(exhibit.radius, self.magnifier_orbit, true, MAGNIFIER_SIZE);
            draw_exhibit(
                ui,
                assets,
                renderer,
                exhibit,
                &mut self.magnifier_target,
                MAGNIFIER_SIZE,
                pos,
                backdrop,
            );
            return true;
        }
        if panels.iter().any(|panel| panel.exhibit.is_none()) {
            return false;
        }
        let radius = panels
            .iter()
            .filter_map(|panel| panel.exhibit.as_ref())
            .map(|exhibit| exhibit.radius)
            .fold(0., f32::max);
        ui.text("拖动展品旋转");
        if ids.len() == 1 {
            ui.checkbox("放大展品", &mut self.study_zoom);
        }
        for (index, panel) in panels.iter_mut().enumerate() {
            let Some(exhibit) = &panel.exhibit else {
                continue;
            };
            if index != 0 {
                ui.same_line();
            }
            let pos = panel.orbit.input(
                ui,
                if index == 0 {
                    "##appraisal_left"
                } else {
                    "##appraisal_right"
                },
                SIZE,
            );
            exhibit.aim(radius, panel.orbit, ids.len() == 1 && self.study_zoom, SIZE);
            draw_exhibit(
                ui,
                assets,
                renderer,
                exhibit,
                &mut panel.target,
                SIZE,
                pos,
                None,
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::{GameType, openpal3::minigames::APPRAISAL_PAIRS};

    #[test]
    fn appraisal_drag_orbits_both_axes_without_changing_distance() {
        let mut orbit = Orbit::default();
        let start = orbit.offset(100.);
        orbit.rotate([104., 20.], 208.);
        let end = orbit.offset(100.);
        assert!(end.x < -80. && end.y > start.y);
        assert!((end.norm() - 100.).abs() < 0.001);
        orbit.rotate([0., 1_000.], 208.);
        assert!(orbit.offset(100.).norm() > 99. && orbit.pitch < 90.);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_exhibits_load_both_models_for_each_pair() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            GameType::PAL3,
        );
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
            let radius = genuine.radius.max(fake.radius);
            for exhibit in [genuine, fake] {
                let orbit = Orbit {
                    yaw: 180.,
                    ..Orbit::default()
                };
                exhibit.aim(radius, orbit, false, SIZE);
                let normal = *exhibit.scene.camera().projection_matrix();
                exhibit.aim(radius, orbit, true, MAGNIFIER_SIZE);
                assert!(exhibit.scene.camera().projection_matrix()[1][1] > normal[1][1]);
            }
        }
    }
}
