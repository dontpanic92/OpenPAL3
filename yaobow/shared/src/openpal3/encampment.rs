use std::rc::Rc;

use crosscom::ComRc;
use radiance::{
    comdef::{IEntityExt, IScene, ISceneExt, ISceneManager},
    math::Vec3,
    scene::CoreScene,
};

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
        Ok(Self { scene, adventure, adventure_active })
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
