use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::{IEntityExt, IScene, ISceneExt, ISceneManager},
    math::Vec3,
    scene::CoreScene,
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::asset_manager::AssetManager;

pub(crate) const ENCAMPMODEL: &str = "SubGame/Encampment/Encamp_scene/Encamp_scene.pol";
pub(crate) const FLAGS: [&str; 4] = [
    "SubGame/Encampment/EncampFlag/WZ07/WZ07.pol",
    "SubGame/Encampment/EncampFlag/WZ08/WZ08.pol",
    "SubGame/Encampment/EncampFlag/WZ09/WZ09.pol",
    "SubGame/Encampment/EncampFlag/WZ10/WZ10.pol",
];

pub(crate) struct Encampment {
    scene: ComRc<IScene>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    wheel: Wheel,
    sprites: Option<WheelSprites>,
}

pub(crate) struct WheelSprites {
    table: ComRc<ISprite>,
    pointer: ComRc<ISprite>,
    remark: ComRc<ISprite>,
    heads: [ComRc<ISprite>; 5],
}

struct WheelLayout;

impl WheelLayout {
    const REMARK: [f32; 4] = [125., 172., 675., 428.];
    const TABLE: [f32; 4] = [200., 160., 618., 578.];
    const POINTER: [f32; 4] = [383., 272., 431., 464.];
    const HEADS: [[f32; 4]; 4] = [
        [370., 160., 448., 238.],
        [202., 336., 280., 414.],
        [370., 496., 448., 574.],
        [538., 336., 616., 414.],
    ];
    const CONFIRMATION: [f32; 4] = [246., 245., 446., 345.];

    fn center(rect: [f32; 4]) -> [f32; 2] {
        [(rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5]
    }
}

impl WheelSprites {
    fn load(assets: &AssetManager, uploader: &SpriteUploader) -> anyhow::Result<Self> {
        let load = |name| -> anyhow::Result<ComRc<ISprite>> {
            let path = format!("/basedata/basedata/SubGame/Encampment/{name}.tga");
            let bytes = assets.vfs().read_to_end(&path)?;
            let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
            uploader.upload(rgba.to_vec(), rgba.width(), rgba.height())
                .ok_or_else(|| anyhow::anyhow!("Cannot upload Encampment {name}"))
        };
        Ok(Self { table: load("TurnTable")?, pointer: load("Pointer")?, remark: load("Remark")?,
            heads: [load("head0")?, load("head1")?, load("head2")?, load("head3")?, load("head4")?] })
    }
}

pub(crate) struct Wheel {
    pub(crate) progress: f32,
    pub(crate) running: bool,
    pub(crate) completed: bool,
    pub(crate) direction: bool,
    pub(crate) limit: f32,
    pub(crate) roles: [i32; 4],
}

impl Default for Wheel {
    fn default() -> Self { Self { progress: 0., running: false, completed: false, direction: true, limit: 10., roles: [-1; 4] } }
}

impl Wheel {
    pub(crate) fn start(&mut self) { self.running = true; }
    pub(crate) fn update(&mut self, dt: f32) {
        if self.running {
            self.progress = if self.direction { (self.progress + dt.max(0.) * 0.08).min(self.limit) }
                else { (self.progress - dt.max(0.) * 0.08).max(0.) };
        }
        if self.running && !self.direction && self.progress == 0. { self.running = false; self.completed = true; }
    }
    pub(crate) fn reward(&self) -> f32 {
        let angle = 360. - self.progress * 36.6;
        if angle <= 180. { 0. } else if angle < 270. { 30. }
        else if angle < 318.6 { 50. } else if angle < 354.2 { 75. } else { 100. }
    }

    pub(crate) fn angle(&self) -> f32 { 360. - self.progress * 36.6 }

    pub(crate) fn select_roles(&mut self, roles: i32, draw: &mut impl FnMut() -> i32) {
        for slot in &mut self.roles {
            loop {
                let role = draw().rem_euclid(5);
                if roles & (1 << role) != 0 { *slot = role; break; }
                if roles == 0 { return; }
            }
        }
    }

    pub(crate) fn selected(&self, role: i32) -> bool { self.roles.iter().all(|&selected| selected == role) }

    pub(crate) fn reward_role(&self) -> Option<i32> {
        if self.roles[0] < 0 { return None; }
        (0..5).find(|&role| self.selected(role))
    }

    pub(crate) fn reset(&mut self) { self.progress = 0.; self.running = false; self.completed = false; self.direction = true; self.limit = 5.; self.roles = [-1; 4]; }
}

impl Encampment {
    pub(crate) fn click_wheel(&mut self) {
        if !self.wheel.running && !self.wheel.completed {
            self.wheel.start();
        } else if self.wheel.running {
            self.wheel.direction = false;
        }
    }

    pub(crate) fn select_roles(&mut self, roles: i32, draw: &mut impl FnMut() -> i32) {
        if self.wheel.roles[0] < 0 && self.wheel.completed { self.wheel.select_roles(roles, draw); }
    }

    pub(crate) fn selected_roles(&self) -> [i32; 4] { self.wheel.roles }

    pub(crate) fn reset(&mut self) { self.wheel.reset(); }
}

impl Encampment {
    pub(crate) fn enter(assets: &Rc<AssetManager>, scenes: &ComRc<ISceneManager>, operand: i32) -> anyhow::Result<Self> {
        if assets.game() != crate::GameType::PAL3 {
            anyhow::bail!("Encampment is PAL3-only");
        }

        let adventure = scenes.scene().ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let scene = CoreScene::create();
        let lighting = assets.load_battle_lighting(&std::path::Path::new("/basedata/basedata").join(ENCAMPMODEL));
        scene.set_lighting(lighting);
        let root = assets.load_encampment_model(ENCAMPMODEL)?;
        scene.add_entity(root);
        for (index, name) in ["101", "104", "105", "107", "102"].iter().enumerate() {
            let entity = assets.load_role(name, "stand", format!("Encampment role {index}"), true)
                .ok_or_else(|| anyhow::anyhow!("Cannot load Encampment role {name}"))?;
            let position = [Vec3::new(106., 0., -204.), Vec3::new(4., 0., -167.),
                Vec3::new(-89., 0., -196.), Vec3::new(-86., 0., -276.), Vec3::new(89., 0., -270.)][index];
            entity.transform().borrow_mut().set_position(&position);
            scene.add_entity(entity);
        }
        if let Some(flag) = usize::try_from(operand).ok().and_then(|i| FLAGS.get(i)) {
            scene.add_entity(assets.load_encampment_model(flag)?);
        }
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scene.camera_mut().transform_mut().set_position(&Vec3::new(86., 0., -200.))
            .look_at(&Vec3::new(0., 20., -703.));
        scenes.push_scene(scene.clone());
        Ok(Self { scene, adventure, adventure_active, wheel: Wheel::default(), sprites: None })
    }

    pub(crate) fn load_ui(&mut self, assets: &AssetManager, uploader: &SpriteUploader) {
        if self.sprites.is_none() {
            match WheelSprites::load(assets, uploader) {
                Ok(sprites) => self.sprites = Some(sprites),
                Err(error) => log::warn!("Cannot load PAL3 Encampment wheel: {error:#}"),
            }
        }
    }

    pub(crate) fn wheel(&mut self) -> &mut Wheel { &mut self.wheel }

    pub(crate) fn draw(&self, ui: &imgui::Ui, textures: &mut dyn radiance_scripting::TextureResolver) -> anyhow::Result<()> {
        let Some(sprites) = &self.sprites else { return Ok(()); };
        let mut draw = |sprite: &ComRc<ISprite>, rect: [f32; 4]| -> anyhow::Result<()> {
            let texture = textures.resolve(i64::from(sprite.com_id()))
                .ok_or_else(|| anyhow::anyhow!("Encampment texture unavailable"))?;
            ui.get_background_draw_list().add_image(texture, [rect[0], rect[1]], [rect[2], rect[3]]).build();
            Ok(())
        };
        draw(&sprites.remark, WheelLayout::REMARK)?;
        draw(&sprites.table, WheelLayout::TABLE)?;
        for (index, role) in self.wheel.roles.iter().enumerate() {
            if let Ok(role) = usize::try_from(*role) && let Some(head) = sprites.heads.get(role) {
                draw(head, WheelLayout::HEADS[index])?;
            }
        }
        let radians = self.wheel.angle().to_radians();
        let pivot = WheelLayout::center(WheelLayout::POINTER);
        let point = |x: f32, y: f32| [pivot[0] + (x - pivot[0]) * radians.cos() - (y - pivot[1]) * radians.sin(),
            pivot[1] + (x - pivot[0]) * radians.sin() + (y - pivot[1]) * radians.cos()];
        let pointer = textures.resolve(i64::from(sprites.pointer.com_id()))
            .ok_or_else(|| anyhow::anyhow!("Encampment pointer texture unavailable"))?;
        let [left, top, right, bottom] = WheelLayout::POINTER;
        ui.get_background_draw_list().add_image_quad(pointer, point(left, top), point(right, top), point(right, bottom), point(left, bottom))
            .uv([sprites.pointer.u0(), sprites.pointer.v0()], [sprites.pointer.u1(), sprites.pointer.v0()],
                [sprites.pointer.u1(), sprites.pointer.v1()], [sprites.pointer.u0(), sprites.pointer.v1()]).build();
        if self.wheel.completed {
            let text = format!("{}", self.wheel.reward());
            let [x, y] = WheelLayout::center(WheelLayout::CONFIRMATION);
            let size = ui.calc_text_size(&text);
            ui.get_background_draw_list().add_text([x - size[0] * 0.5, y - size[1] * 0.5], [1., 1., 1., 1.], text);
        }
        Ok(())
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ComRc<ISceneManager>) -> bool {
        scenes.scene().is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(self, scenes: &ComRc<ISceneManager>) {
        if self.owns_current_scene(scenes) { scenes.pop_scene(); }
        self.adventure.set_active(self.adventure_active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::{CoreScene, DefaultSceneManager};

    #[test]
    fn encampment_native_wheel_head_pointer_and_confirmation_geometry() {
        assert_eq!(WheelLayout::REMARK, [125., 172., 675., 428.]);
        assert_eq!(WheelLayout::TABLE, [200., 160., 618., 578.]);
        assert_eq!(WheelLayout::POINTER, [383., 272., 431., 464.]);
        assert_eq!(WheelLayout::center(WheelLayout::POINTER), [407., 368.]);
        assert_eq!(WheelLayout::HEADS, [
            [370., 160., 448., 238.], [202., 336., 280., 414.],
            [370., 496., 448., 574.], [538., 336., 616., 414.],
        ]);
        assert_eq!(WheelLayout::center(WheelLayout::CONFIRMATION), [346., 295.]);
    }

    #[test]
    fn encampment_wheel_start_click_decay_and_native_reward_thresholds() {
        let mut wheel = Wheel::default();
        assert!(!wheel.running);
        wheel.start();
        wheel.update(1.);
        assert!((wheel.progress - 0.08).abs() < 0.0001);
        wheel.direction = false;
        wheel.update(1.);
        assert_eq!(wheel.progress, 0.);
        assert!(wheel.completed);
        for (progress, reward) in [(0., 100.), (1., 75.), (2., 50.), (3., 30.), (5., 0.)] {
            wheel.progress = progress;
            assert_eq!(wheel.reward(), reward);
        }
    }

    #[test]
    fn encampment_role_draws_reject_absent_party_roles_and_allows_repeats() {
        let mut wheel = Wheel::default();
        let mut values = [1, 4, 3, 4, 2, 1].into_iter();
        wheel.select_roles((1 << 1) | (1 << 4), &mut || values.next().unwrap());
        assert_eq!(wheel.roles, [1, 4, 4, 1]);
        assert!(!wheel.selected(4));
    }

    #[test]
    fn encampment_role_reward_and_reset() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.reward_role(), None);
        wheel.roles = [4; 4];
        assert_eq!(wheel.reward_role(), Some(4));
        wheel.reset();
        assert_eq!(wheel.roles, [-1; 4]);
        assert_eq!(wheel.limit, 5.);
        assert_eq!(wheel.reward_role(), None);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_encampment_enters_and_restores_adventure() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None)),
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let arena = Encampment::enter(&assets, &scenes, 0).unwrap();
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        arena.leave(&scenes);
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
    }
}
