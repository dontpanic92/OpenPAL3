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

    fn aim(&self, radius: f32, angle: f32, zoom: bool) {
        let (sin, cos) = angle.to_radians().sin_cos();
        let distance = radius * 2.8 + 10.;
        let eye = Vec3::add(
            &self.center,
            &Vec3::new(sin * distance, distance * 0.22, cos * distance),
        );
        let mut camera = self.scene.camera_mut();
        camera.set_aspect(SIZE[0] / SIZE[1]);
        camera.set_fov43(if zoom { 24_f32 } else { 48_f32 }.to_radians());
        camera
            .transform_mut()
            .set_position(&eye)
            .look_at(&self.center);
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
    angle: f32,
    study_zoom: bool,
}

impl AppraisalPreview {
    pub(super) fn draw(
        &mut self,
        ui: &imgui::Ui,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
        ids: &[u32],
        magnified_side: Option<bool>,
    ) -> bool {
        let panels = &mut self.panels[..ids.len()];
        for (panel, &id) in panels.iter_mut().zip(ids) {
            panel.select(assets, id);
        }
        if panels.iter().any(|panel| panel.exhibit.is_none()) {
            return false;
        }
        let radius = panels
            .iter()
            .filter_map(|panel| panel.exhibit.as_ref())
            .map(|exhibit| exhibit.radius)
            .fold(0., f32::max);
        ui.slider("旋转", -180., 180., &mut self.angle);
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
            let zoom = if ids.len() == 1 {
                self.study_zoom
            } else {
                magnified_side == Some(index == 1)
            };
            exhibit.aim(radius, self.angle, zoom);
            let target = panel.target.get_or_insert_with(|| {
                let mut target = assets
                    .component_factory()
                    .create_render_target(SIZE[0] as u32, SIZE[1] as u32);
                target.set_clear_color([0.12, 0.10, 0.09, 1.]);
                target
            });
            renderer.render_scene_to_target(exhibit.scene.clone(), target.as_mut());
            imgui::Image::new(
                imgui::TextureId::new(target.imgui_texture_id() as usize),
                SIZE,
            )
            .build(ui);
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
                exhibit.aim(radius, 180., false);
                let normal = *exhibit.scene.camera().projection_matrix();
                exhibit.aim(radius, 180., true);
                assert!(exhibit.scene.camera().projection_matrix()[1][1] > normal[1][1]);
            }
        }
    }
}
