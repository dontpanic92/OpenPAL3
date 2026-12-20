use std::rc::Rc;

use crosscom::ComRc;
use radiance::{comdef::{IScene, ISceneExt, ISceneManager}, scene::CoreScene};

use super::asset_manager::AssetManager;

pub(crate) struct RowArena {
    scene: ComRc<IScene>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
}

impl RowArena {
    pub(crate) fn enter(assets: &Rc<AssetManager>, scenes: &ComRc<ISceneManager>, id: i32) -> anyhow::Result<Self> {
        if assets.game() != crate::GameType::PAL3 { anyhow::bail!("Row is PAL3-only"); }
        let stage = if id == 1 { 3 } else { 1 };
        let adventure = scenes.scene().ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let scene = CoreScene::create();
        let model = assets.load_encampment_model("SubGame/Row/Q17/Q17/Q17.POL")?;
        scene.add_entity(model);
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scenes.push_scene(scene.clone());
        log::debug!("PAL3 Row stage {stage}");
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
    use radiance::scene::DefaultSceneManager;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_row_enters_and_restores_adventure() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None)),
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let arena = RowArena::enter(&assets, &scenes, 0).unwrap();
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        arena.leave(&scenes);
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
    }
}
