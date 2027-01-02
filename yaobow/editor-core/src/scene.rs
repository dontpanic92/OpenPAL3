use std::{cell::RefCell, path::Path, rc::Rc};

use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    audio::SoftwareAudioEngine,
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    input::{Axis, AxisState, InputEngine, Key, KeyState},
    math::Vec3,
    rendering::ComponentFactory,
};
use shared::openpal4::{
    asset_loader::AssetLoader, scene::Pal4Scene, scene_editor_access::take_scene,
};

#[derive(Debug, PartialEq, Eq)]
pub struct Pal4SceneBlock<'a> {
    pub scene: &'a str,
    pub block: &'a str,
}

impl<'a> Pal4SceneBlock<'a> {
    pub fn from_path(path: &'a str) -> Option<Self> {
        let [data, world, scene, block, file]: [&str; 5] = path
            .trim_start_matches('/')
            .split('/')
            .collect::<Vec<_>>()
            .try_into()
            .ok()?;
        if !data.eq_ignore_ascii_case("gamedata")
            || !world.eq_ignore_ascii_case("palworld")
            || scene.eq_ignore_ascii_case("combatworld")
            || [scene, block]
                .iter()
                .any(|name| matches!(*name, "" | "." | ".."))
        {
            return None;
        }
        let file = Path::new(file);
        (file.extension()?.eq_ignore_ascii_case("bsp")
            && file.file_stem()?.eq_ignore_ascii_case(block))
        .then_some(Self { scene, block })
    }

    /// Build the game scene on the renderer's thread. The frontend loads it
    /// and owns its rendering and presentation lifecycle.
    pub fn load(
        &self,
        loader: &Rc<AssetLoader>,
        input: Rc<RefCell<dyn InputEngine>>,
    ) -> anyhow::Result<ComRc<IScene>> {
        Ok(take_scene(Pal4Scene::load(
            loader, input, self.scene, self.block, "", None,
        )?))
    }

    pub fn load_read_only(
        &self,
        factory: Rc<dyn ComponentFactory>,
        vfs: Rc<MiniFs>,
    ) -> anyhow::Result<ComRc<IScene>> {
        let input: Rc<RefCell<dyn InputEngine>> = Rc::new(RefCell::new(IdleInput));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(48_000));
        let loader = AssetLoader::new_for_scene_preview(factory, audio, input.clone(), vfs);
        self.load(&loader, input)
    }

    pub fn world_root(scene: &ComRc<IScene>) -> Option<ComRc<IEntity>> {
        shared::openpal4::scene_editor_access::field_world_root(scene)
    }
}

struct IdleInput;

impl InputEngine for IdleInput {
    fn get_key_state(&self, _: Key) -> KeyState {
        KeyState::default()
    }

    fn get_axis_state(&self, _: Axis) -> AxisState {
        AxisState::default()
    }
}

#[derive(Clone)]
pub struct SceneNode {
    pub name: String,
    pub parent: Option<usize>,
    pub entity: ComRc<IEntity>,
}

pub struct NodeInspection {
    pub position: Vec3,
    pub rotation_euler_deg: Vec3,
    pub visible: bool,
    pub children: usize,
}

impl SceneNode {
    pub fn outline(scene: &ComRc<IScene>) -> Vec<Self> {
        let mut nodes = Vec::new();
        let mut pending = scene
            .root_entities()
            .into_iter()
            .rev()
            .map(|entity| (entity, None))
            .collect::<Vec<_>>();
        while let Some((entity, parent)) = pending.pop() {
            let id = nodes.len();
            pending.extend(
                entity
                    .children()
                    .into_iter()
                    .rev()
                    .map(|child| (child, Some(id))),
            );
            nodes.push(Self {
                name: entity.name(),
                parent,
                entity,
            });
        }
        nodes
    }

    pub fn inspect(&self) -> NodeInspection {
        let transform = self.entity.transform();
        let transform = transform.borrow();
        NodeInspection {
            position: transform.position(),
            rotation_euler_deg: transform.euler(),
            visible: self.entity.visible(),
            children: self.entity.children().len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::{CoreEntity, CoreScene};

    #[test]
    fn recognizes_only_field_block_roots() {
        assert_eq!(
            Pal4SceneBlock::from_path("/GameData/PALWorld/Q01/q01/Q01.BSP"),
            Some(Pal4SceneBlock {
                scene: "Q01",
                block: "q01"
            }),
        );
        for path in [
            "/gamedata/PALWorld/Q01/Q01/Q01_floor.bsp",
            "/gamedata/PALWorld/CombatWorld/M01/M01.bsp",
            "/gamedata/PALWorld/Q01/Q01/Q01.bsp/nested.bsp",
        ] {
            assert_eq!(Pal4SceneBlock::from_path(path), None, "{path}");
        }
    }

    #[test]
    fn outline_indexes_parents_in_preorder_and_inspects_current_state() {
        let scene = CoreScene::create();
        let root = CoreEntity::create("root".into(), true);
        let child = CoreEntity::create("child".into(), false);
        root.attach(child);
        scene.add_entity(root);
        let nodes = SceneNode::outline(&scene);
        assert_eq!(
            nodes
                .iter()
                .map(|n| (n.name.as_str(), n.parent))
                .collect::<Vec<_>>(),
            [("root", None), ("child", Some(0))]
        );
        assert_eq!(nodes[0].inspect().children, 1);
        assert!(!nodes[1].inspect().visible);
    }
}
