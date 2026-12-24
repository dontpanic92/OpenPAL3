use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    components::collision::entity_world_xz_aabb,
    math::Vec3,
};

use super::{
    asset_manager::AssetManager,
    comdef::IScnSceneComponent,
    encampment::language_entry,
    loaders::nav_loader::NavMap,
    scene::{EncounterRoleOwner, RoleController, ScnScene},
};

const ROW_INTRO_FALLBACK: &str = "左、右键控制船的方向，躲避暗礁与怪物，安全通过峡谷。";
const ROW_RETRY_FALLBACK: &str = "       船身受损严重\n       请重新开始";

pub(crate) struct RowArena {
    scene: ComRc<IScene>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    ship: ComRc<IEntity>,
    motion: RowMotion,
    grid: NavMap,
    stage: i32,
    half_size: (f32, f32),
    collision: f32,
    health: RowHealth,
    entry_stage: i32,
    contacted: Option<usize>,
    intro_open: bool,
    intro_text: String,
    retry_text: String,
}

#[derive(Debug)]
struct RowHealth {
    hp: i32,
    cooldown: f32,
}

impl Default for RowHealth {
    fn default() -> Self {
        Self {
            hp: 1000,
            cooldown: 0.,
        }
    }
}

impl RowHealth {
    fn update(&mut self, dt: f32, collision: bool, random: u32) {
        if dt <= 0. {
            return;
        }
        self.cooldown = (self.cooldown - dt).max(0.);
        if collision && self.hp > 0 && self.cooldown == 0. {
            self.hp = (self.hp - (83 + (random % 34) as i32)).max(0);
            self.cooldown = 2.;
        }
    }
}

#[derive(Debug)]
struct RowMotion {
    position: Vec3,
    speed: f32,
    lateral: f32,
    vertical: f32,
}

impl Default for RowMotion {
    fn default() -> Self {
        Self {
            position: Vec3::new(156., 0., 528.),
            speed: f32::from_bits(0x4010a3d7),
            lateral: 0.,
            vertical: 0.,
        }
    }
}

impl RowMotion {
    fn reset(&mut self) {
        *self = Self {
            position: Vec3::new(80., 0., 528.),
            ..Self::default()
        };
    }

    fn ground(&mut self, height: f32, dt: f32) {
        let target = height + 58.;
        if dt <= 0. {
            self.position.y = target;
            return;
        }
        let delta = target - self.position.y;
        let desired = if delta > 3.2 {
            delta - 3.2
        } else if delta < -3.2 {
            delta + 3.2
        } else {
            0.
        };
        let acceleration = dt * f32::from_bits(0x3cd4fdf4);
        if self.vertical < desired {
            self.vertical = (self.vertical + acceleration).min(desired);
        } else if self.vertical > desired {
            self.vertical = (self.vertical - acceleration).max(desired);
        }
        self.position.y += dt * self.vertical;
        if (target - self.position.y).abs() < 0.001 {
            self.position.y = target;
        }
    }

    fn step(&mut self, dt: f32, left: bool, right: bool) {
        if dt <= 0. {
            return;
        }
        let steering = if left {
            f32::from_bits(0x3d6d9168)
        } else if right {
            -f32::from_bits(0x3d6d9168)
        } else {
            0.
        };
        let target = f32::from_bits(0x3f2e147b);
        let acceleration = f32::from_bits(0x3c9374bc);
        self.speed = if self.speed > target {
            (self.speed - acceleration).max(target)
        } else {
            (self.speed + acceleration).min(target)
        };
        self.lateral += dt * steering * f32::from_bits(0x3ffae148);
        let limit = dt * self.speed;
        self.lateral = self.lateral.clamp(-limit, limit);
        self.position.x += self.lateral;
        self.position.z += limit;
    }
}

fn stage_assets(stage: i32) -> (&'static str, &'static str) {
    match stage {
        1 => ("M04", "1"),
        2 => ("M04", "2"),
        3 => ("M05", "1"),
        4 => ("M05", "2"),
        _ => ("M05", "3"),
    }
}

fn next_stage(stage: i32) -> i32 {
    if (1..5).contains(&stage) {
        stage + 1
    } else {
        0
    }
}

fn grid_flag(grid: &NavMap, position: &Vec3) -> Option<u8> {
    grid_point(grid, position).map(|point| (point.distance_to_border >> 8) as u8)
}

fn grid_point(grid: &NavMap, position: &Vec3) -> Option<super::loaders::nav_loader::NavMapPoint> {
    let x = ((position.x - grid.min_coord.x) / 12.).trunc() as i32;
    let z = ((position.z - grid.min_coord.z) / 12.).trunc() as i32;
    if x < 0 || z < 0 || x as u32 >= grid.width || z as u32 >= grid.height {
        return None;
    }
    Some(grid.map[z as usize][x as usize])
}

fn blocked_corner(grid: &NavMap, position: &Vec3, half_size: (f32, f32)) -> Option<bool> {
    for (index, (x, z)) in [(-1., -1.), (1., -1.), (-1., 1.), (1., 1.)]
        .into_iter()
        .enumerate()
    {
        let corner = Vec3::new(
            position.x + x * half_size.0,
            position.y,
            position.z + z * half_size.1,
        );
        if grid_point(grid, &corner).is_none_or(|point| point.distance_to_border as u8 <= 1) {
            return Some(index == 1 || index == 2);
        }
    }
    None
}

fn recover_collision(collision: &mut f32, position: &mut Vec3, dt: f32) {
    if *collision > 0. {
        position.x += dt * f32::from_bits(0x3fca3d71);
        *collision = (*collision - dt * f32::from_bits(0x3f2e147b)).max(0.);
    } else if *collision < 0. {
        position.x -= dt * f32::from_bits(0x3fca3d71);
        *collision = (*collision + dt * f32::from_bits(0x3f2e147b)).min(0.);
    }
}

fn row_role_contact(ship: &Vec3, half_z: f32, role: &Vec3, radius: f32) -> bool {
    ((ship.x - role.x).hypot(ship.z - role.z) - half_z).abs() < radius
}

fn load_row_dialog_copy(assets: &Rc<AssetManager>) -> (String, String) {
    let Ok(language) = assets
        .vfs()
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
    else {
        return (
            ROW_INTRO_FALLBACK.to_string(),
            ROW_RETRY_FALLBACK.to_string(),
        );
    };
    // Native Row_UI::Create / SetDamage (0x536437..0x536881):
    // intro dialog uses Lang378; ship-sunk retry dialog formats "       %s\n       %s"
    // from Lang342 and Lang344.
    let intro = language_entry(&language, "Lang378")
        .filter(|text| !text.is_empty())
        .unwrap_or(ROW_INTRO_FALLBACK)
        .to_string();
    let retry = match (
        language_entry(&language, "Lang342").filter(|text| !text.is_empty()),
        language_entry(&language, "Lang344").filter(|text| !text.is_empty()),
    ) {
        (Some(first), Some(second)) => format!("       {first}\n       {second}"),
        _ => ROW_RETRY_FALLBACK.to_string(),
    };
    (intro, retry)
}

fn load_stage(assets: &Rc<AssetManager>, stage: i32) -> anyhow::Result<(ComRc<IScene>, NavMap)> {
    let (cpk, name) = stage_assets(stage);
    let grid = assets
        .load_nav(cpk, name)
        .maps
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Row {cpk}/{name} has no navigation grid"))?;
    let scene = assets.load_scn(cpk, name);
    Ok((scene, grid))
}

impl RowArena {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        id: i32,
    ) -> anyhow::Result<Self> {
        if assets.game() != crate::GameType::PAL3 {
            anyhow::bail!("Row is PAL3-only");
        }
        let stage = if id == 1 { 3 } else { 1 };
        let adventure = scenes
            .scene()
            .ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let (scene, grid) = load_stage(assets, stage)?;
        let model = assets.load_minigame_model("SubGame/Row/Q17/Q17/Q17.POL")?;
        let mut motion = RowMotion::default();
        if let Some(point) = grid_point(&grid, &motion.position) {
            motion.ground(point.height, 0.);
        }
        model
            .transform()
            .borrow_mut()
            .clear_rotation()
            .rotate_axis_angle(&Vec3::UP, std::f32::consts::PI)
            .set_position(&motion.position);
        scene.add_entity(model.clone());
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(
                motion.position.x,
                motion.position.y + 260.,
                motion.position.z - 168.,
            ))
            .look_at(&motion.position);
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scenes.push_scene(scene.clone());
        let half_size = entity_world_xz_aabb(&model)
            .map(|(min_x, max_x, min_z, max_z)| ((max_x - min_x) * 0.5, (max_z - min_z) * 0.5))
            .unwrap_or_else(|| {
                log::warn!("PAL3 Row ship has no mesh bounds; using center-cell collision");
                (0., 0.)
            });
        let (intro_text, retry_text) = load_row_dialog_copy(assets);
        log::debug!("PAL3 Row stage {stage}");
        Ok(Self {
            scene,
            adventure,
            adventure_active,
            ship: model,
            motion,
            grid,
            stage,
            half_size,
            collision: 0.,
            health: RowHealth::default(),
            entry_stage: stage,
            contacted: None,
            intro_open: true,
            intro_text,
            retry_text,
        })
    }

    pub(crate) fn hp(&self) -> i32 {
        self.health.hp
    }

    pub(crate) fn intro_open(&self) -> bool {
        self.intro_open
    }

    pub(crate) fn dismiss_intro(&mut self) {
        self.intro_open = false;
    }

    pub(crate) fn intro_text(&self) -> &str {
        &self.intro_text
    }

    pub(crate) fn retry_text(&self) -> &str {
        &self.retry_text
    }

    pub(crate) fn poll_encounter(&mut self) -> Option<(u8, [u32; 3], EncounterRoleOwner)> {
        if self.health.hp == 0 {
            return None;
        }
        let component = self
            .scene
            .get_component(IScnSceneComponent::uuid())?
            .query_interface::<IScnSceneComponent>()?;
        let scn = component.inner::<ScnScene>();
        for (ordinal, role) in scn.scn_roles().iter().enumerate() {
            if role.b1 != 2 {
                continue;
            }
            let count = (role.path_mode & 0xff) as u8;
            let palette = [role.dw74, role.dw78, role.dw7c];
            if count == 0 || palette == [0; 3] {
                continue;
            }
            let Some(entity) = scn.get_role_entity(i32::from(role.index)) else {
                continue;
            };
            let Some(controller) = RoleController::get_role_controller(entity.clone()) else {
                continue;
            };
            let controller = controller.inner::<RoleController>();
            if !controller.is_active() {
                continue;
            }
            let position = entity.transform().borrow().position();
            if !row_role_contact(
                &self.motion.position,
                self.half_size.1,
                &position,
                controller.encounter_radius(),
            ) {
                continue;
            }
            if self.contacted == Some(ordinal) {
                return None;
            }
            let owner = scn.capture_encounter_owner(ordinal)?;
            controller.idle();
            self.contacted = Some(ordinal);
            return Some((count, palette, owner));
        }
        self.contacted = None;
        None
    }

    pub(crate) fn retry(
        &mut self,
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
    ) -> anyhow::Result<()> {
        let (scene, grid) = load_stage(assets, self.entry_stage)?;
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
        scene.add_entity(self.ship.clone());
        scenes.push_scene(scene.clone());
        self.scene = scene;
        self.grid = grid;
        self.stage = self.entry_stage;
        self.motion.reset();
        if let Some(point) = grid_point(&self.grid, &self.motion.position) {
            self.motion.ground(point.height, 0.);
        }
        self.ship
            .transform()
            .borrow_mut()
            .set_position(&self.motion.position);
        self.scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(
                self.motion.position.x,
                self.motion.position.y + 260.,
                self.motion.position.z - 168.,
            ))
            .look_at(&self.motion.position);
        self.collision = 0.;
        self.health = RowHealth::default();
        self.contacted = None;
        Ok(())
    }

    pub(crate) fn update(
        &mut self,
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        dt: f32,
        left: bool,
        right: bool,
    ) -> anyhow::Result<bool> {
        if self.health.hp == 0 {
            return Ok(false);
        }
        let previous = self.motion.position;
        self.motion.step(dt, left, right);
        let mut blocked = false;
        if dt > 0. {
            if let Some(direction) =
                blocked_corner(&self.grid, &self.motion.position, self.half_size)
            {
                blocked = true;
                self.motion.position = previous;
                if direction {
                    self.collision -= dt * f32::from_bits(0x3f147ae1);
                } else {
                    self.collision += dt * f32::from_bits(0x3f147ae1);
                }
                recover_collision(&mut self.collision, &mut self.motion.position, dt);
            } else {
                self.collision = 0.;
                self.contacted = None;
            }
        }
        self.health.update(
            dt,
            blocked,
            rand::Rng::gen_range(&mut rand::thread_rng(), 0..34),
        );
        if let Some(point) = grid_point(&self.grid, &self.motion.position) {
            self.motion.ground(point.height, dt);
        }
        self.ship
            .transform()
            .borrow_mut()
            .set_position(&self.motion.position);
        self.scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(
                self.motion.position.x,
                self.motion.position.y + 260.,
                self.motion.position.z - 168.,
            ))
            .look_at(&self.motion.position);
        match grid_flag(&self.grid, &self.motion.position) {
            Some(5) => return Ok(true),
            Some(3) => {
                let next = next_stage(self.stage);
                if next == 0 {
                    return Ok(true);
                }
                let (scene, grid) = load_stage(assets, next)?;
                if self.owns_current_scene(scenes) {
                    scenes.pop_scene();
                }
                self.ship
                    .transform()
                    .borrow_mut()
                    .set_position(&self.motion.position);
                scene.add_entity(self.ship.clone());
                scenes.push_scene(scene.clone());
                self.scene = scene;
                self.grid = grid;
                self.stage = next;
                self.motion.reset();
                self.collision = 0.;
                if let Some(point) = grid_point(&self.grid, &self.motion.position) {
                    self.motion.ground(point.height, 0.);
                }
                self.ship
                    .transform()
                    .borrow_mut()
                    .set_position(&self.motion.position);
                self.scene
                    .camera_mut()
                    .transform_mut()
                    .set_position(&Vec3::new(
                        self.motion.position.x,
                        self.motion.position.y + 260.,
                        self.motion.position.z - 168.,
                    ))
                    .look_at(&self.motion.position);
                log::debug!("PAL3 Row stage {next}");
            }
            _ => {}
        }
        Ok(false)
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ComRc<ISceneManager>) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(self, scenes: &ComRc<ISceneManager>) {
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
        self.adventure.set_active(self.adventure_active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::{CoreScene, DefaultSceneManager};

    fn position_for_flag(grid: &NavMap, flag: u8) -> Vec3 {
        for (z, row) in grid.map.iter().enumerate() {
            for (x, point) in row.iter().enumerate() {
                if (point.distance_to_border >> 8) as u8 == flag {
                    return Vec3::new(
                        grid.min_coord.x + (x as f32 + 0.5) * 12.,
                        0.,
                        grid.min_coord.z + (z as f32 + 0.5) * 12.,
                    );
                }
            }
        }
        panic!("missing Row grid flag {flag}");
    }

    #[test]
    fn native_row_motion_steers_clamps_and_advances_forward() {
        let mut motion = RowMotion::default();
        assert_eq!(
            (motion.position.x, motion.position.y, motion.position.z),
            (156., 0., 528.)
        );
        motion.step(1., true, false);
        assert!(motion.lateral > 0.);
        assert!(motion.position.x > 156.);
        assert!(motion.position.z > 528.);
        let speed = motion.speed;
        let lateral = motion.lateral;
        motion.step(1., false, true);
        assert!(motion.lateral < lateral);
        motion.step(1., false, true);
        assert!(motion.lateral < 0.);
        assert!(motion.speed < speed);
        for _ in 0..500 {
            motion.step(1., false, true);
        }
        assert!(motion.speed >= 0.68);
        assert!(motion.lateral >= -motion.speed);
        motion.ground(100., 0.);
        assert_eq!(motion.position.y, 158.);
        motion.ground(200., 1.);
        assert!(motion.position.y > 158.);
    }

    #[test]
    fn native_row_stage_progression() {
        assert_eq!(
            (
                next_stage(1),
                next_stage(2),
                next_stage(3),
                next_stage(4),
                next_stage(5)
            ),
            (2, 3, 4, 5, 0)
        );
        let mut motion = RowMotion::default();
        motion.position.x = 200.;
        motion.reset();
        assert_eq!((motion.position.x, motion.position.z), (80., 528.));
    }

    #[test]
    fn native_row_collision_recovery() {
        let mut collision = 0.58;
        let mut position = Vec3::new(100., 0., 500.);
        recover_collision(&mut collision, &mut position, 1.);
        assert_eq!(collision, 0.);
        assert!(position.x > 100.);
        collision = -0.58;
        recover_collision(&mut collision, &mut position, 1.);
        assert_eq!(collision, 0.);
        assert!((position.x - 100.).abs() < 0.001);
    }

    #[test]
    fn native_row_health_damage_and_cooldown() {
        let mut health = RowHealth::default();
        assert_eq!(health.hp, 1000);
        health.update(0.1, true, 0);
        assert_eq!(health.hp, 917);
        health.update(1.9, true, 33);
        assert_eq!(health.hp, 917);
        health.update(0.2, true, 33);
        assert_eq!(health.hp, 801);
        for _ in 0..20 {
            health.update(2.1, true, 33);
        }
        assert_eq!(health.hp, 0);
    }

    #[test]
    fn native_row_role_contact_uses_ship_half_extent() {
        let ship = Vec3::new(100., 0., 200.);
        assert!(row_role_contact(
            &ship,
            20.,
            &Vec3::new(100., 0., 220.),
            12.
        ));
        assert!(!row_role_contact(
            &ship,
            20.,
            &Vec3::new(100., 0., 232.),
            12.
        ));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_row_enters_and_restores_adventure() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let mut arena = RowArena::enter(&assets, &scenes, 0).unwrap();
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        assert!(
            arena
                .grid
                .map
                .iter()
                .flatten()
                .any(|p| (p.distance_to_border >> 8) as u8 == 3)
        );
        assert!(
            arena
                .grid
                .map
                .iter()
                .flatten()
                .any(|p| (p.distance_to_border >> 8) as u8 == 4)
        );
        assert!(grid_flag(&arena.grid, &Vec3::new(-10000., 0., -10000.)).is_none());
        assert_eq!(
            blocked_corner(&arena.grid, &Vec3::new(-10000., 0., -10000.), (0., 0.)),
            Some(false)
        );
        assert!(arena.half_size.0 > 0. && arena.half_size.1 > 0.);
        assert!(arena.poll_encounter().is_none());
        let component = arena
            .scene
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scn = component.inner::<ScnScene>();
        let role = &scn.scn_roles()[0];
        arena.motion.position = Vec3::new(role.position_x, 0., role.position_z + arena.half_size.1);
        let trigger = arena.poll_encounter().unwrap();
        assert_eq!(trigger.0, 5);
        assert_eq!(trigger.1, [7314, 7315, 0]);
        assert!(arena.poll_encounter().is_none());
        arena.motion.position = position_for_flag(&arena.grid, 3);
        assert!(!arena.update(&assets, &scenes, 0., false, false).unwrap());
        assert_eq!(arena.stage, 2);
        assert!(arena.owns_current_scene(&scenes));
        assert!(
            arena
                .scene
                .entities()
                .iter()
                .any(|entity| std::ptr::eq(&**entity, &*arena.ship))
        );
        arena.motion.position = position_for_flag(&arena.grid, 5);
        assert!(arena.update(&assets, &scenes, 0., false, false).unwrap());
        arena.health.hp = 0;
        arena.retry(&assets, &scenes).unwrap();
        assert_eq!(arena.stage, 1);
        assert_eq!(arena.hp(), 1000);
        arena.leave(&scenes);
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
        let mut arena = RowArena::enter(&assets, &scenes, 1).unwrap();
        assert_eq!(arena.stage, 3);
        assert!(
            arena
                .grid
                .map
                .iter()
                .flatten()
                .any(|p| (p.distance_to_border >> 8) as u8 == 3)
        );
        arena.motion.position = position_for_flag(&arena.grid, 3);
        assert!(!arena.update(&assets, &scenes, 0., false, false).unwrap());
        assert_eq!(arena.stage, 4);
        arena.motion.position = position_for_flag(&arena.grid, 3);
        assert!(!arena.update(&assets, &scenes, 0., false, false).unwrap());
        assert_eq!(arena.stage, 5);
        arena.motion.position = position_for_flag(&arena.grid, 5);
        assert!(arena.update(&assets, &scenes, 0., false, false).unwrap());
        arena.leave(&scenes);
    }
}
