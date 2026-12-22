use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    math::Vec3,
    scene::CoreScene,
};

use super::{
    asset_manager::AssetManager,
    minigames::{SKIING_COURSE_LENGTH, SkiingSession},
};

const ROOT: &str = "SubGame/Skee/SkeeScene";
const TERRAIN: &str = "SubGame/Skee/SkeeScene/Scene/m22-6.POL";
const PACKED_TRACK: &str = "/basedata/basedata/SubGame/Skee/SkeeScene/Scene/Skee_path.ASE";
const LOOSE_TRACK: &str = "/basedata/Skee_path.ASE";
const LANE_WIDTH: f32 = 125.;

struct Track {
    points: Vec<(f32, Vec3)>,
}

impl Track {
    fn load(vfs: &mini_fs::MiniFs) -> Result<Self> {
        let bytes = vfs.read_to_end(LOOSE_TRACK).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                vfs.read_to_end(PACKED_TRACK)
            } else {
                Err(error)
            }
        })?;
        Self::parse(std::str::from_utf8(&bytes)?)
    }

    fn parse(text: &str) -> Result<Self> {
        let mut points = Vec::<(f32, Vec3)>::new();
        let mut count = None;
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            match fields.next() {
                Some("*MESH_NUMVERTEX") => {
                    ensure!(count.is_none(), "multiple meshes in the Skiing track");
                    count = Some(
                        fields
                            .next()
                            .context("missing Skiing vertex count")?
                            .parse::<usize>()?,
                    );
                }
                Some("*MESH_VERTEX") => {
                    let index = fields
                        .next()
                        .context("missing Skiing vertex index")?
                        .parse::<usize>()?;
                    ensure!(index == points.len(), "out-of-order Skiing vertex {index}");
                    let mut coordinate = || -> Result<f32> {
                        let value = fields
                            .next()
                            .context("missing Skiing coordinate")?
                            .parse::<f32>()?;
                        ensure!(value.is_finite(), "non-finite Skiing coordinate");
                        Ok(value)
                    };
                    let (x, y, z) = (coordinate()?, coordinate()?, coordinate()?);
                    // Native ASE importer 0x52daa3–0x52dad1 swaps Y/Z and negates ASE Y.
                    let point = Vec3::new(x, z, -y);
                    let distance = points.last().map_or(0., |(distance, last)| {
                        *distance + Vec3::sub(&point, last).norm()
                    });
                    ensure!(distance.is_finite(), "Skiing track length overflow");
                    points.push((distance, point));
                }
                _ => (),
            }
        }
        ensure!(count == Some(points.len()), "incomplete Skiing track");
        ensure!(
            points.last().is_some_and(|(distance, _)| *distance > 0.),
            "empty Skiing track"
        );
        points.dedup_by(|a, b| a.0 == b.0);
        Ok(Self { points })
    }

    fn sample(&self, progress: f32) -> Vec3 {
        let distance = progress * self.points.last().unwrap().0;
        let next = self
            .points
            .partition_point(|(at, _)| *at <= distance)
            .clamp(1, self.points.len() - 1);
        let (start, a) = &self.points[next - 1];
        let (end, b) = &self.points[next];
        Vec3::add(
            a,
            &Vec3::scalar_mul((distance - start) / (end - start), &Vec3::sub(b, a)),
        )
    }

    fn placement(&self, progress: f32, lane: f32, height: f32) -> (Vec3, Vec3) {
        let center = self.sample(progress);
        let ahead = self.sample(progress + 0.006);
        let right = Vec3::normalized(&Vec3::new(ahead.z - center.z, 0., center.x - ahead.x));
        let mut position = Vec3::add(&center, &Vec3::scalar_mul(lane * LANE_WIDTH, &right));
        position.y += height;
        (position, Vec3::add(&position, &Vec3::sub(&ahead, &center)))
    }
}

pub(crate) struct SkiingCourse {
    scene: ComRc<IScene>,
    track: Track,
    skier: ComRc<IEntity>,
    snowball: ComRc<IEntity>,
    obstacles: Vec<ComRc<IEntity>>,
    treasures: Vec<ComRc<IEntity>>,
}

impl SkiingCourse {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        session: &SkiingSession,
    ) -> Result<Self> {
        let track = Track::load(assets.vfs()).context("cannot read PAL3 Skiing track")?;
        let scene = CoreScene::create();
        scene.add_entity(assets.load_minigame_model(TERRAIN)?);
        let skier = assets.load_minigame_model("SubGame/Skee/Weapon/J13.POL")?;
        let rider = assets
            .load_role("101", "stand", "Skiing rider".into(), true)
            .context("cannot load PAL3 Skiing rider")?;
        rider
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 3., 0.));
        skier.attach(rider);
        scene.add_entity(skier.clone());
        let snowball = assets.load_minigame_model(&format!("{ROOT}/Ball/Ball.POL"))?;
        scene.add_entity(snowball.clone());
        let load = |name: String| -> Result<_> {
            let entity = assets
                .load_minigame_model(&name)
                .with_context(|| name.clone())?;
            scene.add_entity(entity.clone());
            Ok(entity)
        };
        let obstacles = (0..session.obstacles().len())
            .map(|index| load(format!("{ROOT}/Obstruct/obstruct{index}.POL")))
            .collect::<Result<Vec<_>>>()?;
        let treasures = (0..session.treasures().len())
            .map(|index| load(format!("{ROOT}/Treasure/Treasure{index}.POL")))
            .collect::<Result<Vec<_>>>()?;
        let course = Self {
            scene,
            track,
            skier,
            snowball,
            obstacles,
            treasures,
        };
        for (entity, obstacle) in course.obstacles.iter().zip(session.obstacles()) {
            course.place(entity, obstacle.distance, obstacle.lane, 4.);
        }
        for (entity, treasure) in course.treasures.iter().zip(session.treasures()) {
            course.place(entity, treasure.distance, treasure.lane, 20.);
        }
        course.update(session);
        scenes.push_scene(course.scene.clone());
        Ok(course)
    }

    fn place(&self, entity: &ComRc<IEntity>, distance: f32, lane: f32, height: f32) -> Vec3 {
        let (position, target) =
            self.track
                .placement(distance / SKIING_COURSE_LENGTH, lane, height);
        entity
            .transform()
            .borrow_mut()
            .set_position(&position)
            .look_at(&target);
        position
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::StoreExt;
    use std::io::BufReader;

    #[test]
    fn skiing_track_uses_native_axes_and_interpolates_by_distance() {
        let track = Track::parse(
            "\
                *MESH_NUMVERTEX 4\n\
                *MESH_VERTEX 0 0 -12 7\n\
                *MESH_VERTEX 1 1 -12 7\n\
                *MESH_VERTEX 2 1 -12 7\n\
                *MESH_VERTEX 3 10 -12 7\n",
        )
        .unwrap();
        let sample = track.sample(0.5);
        assert_eq!((sample.x, sample.y, sample.z), (5., 7., 12.));
        let (left, facing) = track.placement(0.5, -1., 3.);
        assert!(left.z > sample.z && facing.x > left.x);
        assert_eq!(left.y, 10.);
        assert!(Track::parse("*MESH_NUMVERTEX 2\n*MESH_VERTEX 0 0 0 0").is_err());
        assert!(Track::parse("*MESH_NUMVERTEX 2\n*MESH_VERTEX 1 1 2 3").is_err());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_track_fits_terrain_and_has_course_models() {
        use radiance::scene::DefaultSceneManager;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let track = Track::load(&vfs).unwrap();
        let packed = vfs.read_to_end(PACKED_TRACK).unwrap();
        let packed = Track::parse(std::str::from_utf8(&packed).unwrap()).unwrap();
        assert_eq!(track.points.len(), 4950);
        for (a, b) in track.points.iter().zip(&packed.points) {
            assert_eq!(a.0, b.0);
            assert_eq!((a.1.x, a.1.y, a.1.z), (b.1.x, b.1.y, b.1.z));
        }
        let read_model = |name: &str| {
            let path = format!("/basedata/basedata/{name}");
            fileformats::pol::read_pol(&mut BufReader::new(vfs.open(&path).unwrap())).unwrap()
        };
        let terrain = read_model(TERRAIN);
        // All sampled points must be near some local terrain mesh, not merely
        // inside the AABB of the whole level.
        for (_, point) in track.points.iter().step_by(250) {
            assert!(
                terrain.meshes.iter().any(|mesh| {
                    (mesh.aabb_min.x - 100. ..=mesh.aabb_max.x + 100.).contains(&point.x)
                        && (mesh.aabb_min.y - 100. ..=mesh.aabb_max.y + 100.).contains(&point.y)
                        && (mesh.aabb_min.z - 100. ..=mesh.aabb_max.z + 100.).contains(&point.z)
                }),
                "track not near the terrain at {point:?}"
            );
        }
        for name in [
            "SubGame/Skee/Weapon/J13.POL",
            "SubGame/Skee/SkeeScene/Ball/Ball.POL",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain((0..6).map(|i| format!("{ROOT}/Obstruct/obstruct{i}.POL")))
        .chain((0..3).map(|i| format!("{ROOT}/Treasure/Treasure{i}.POL")))
        {
            let model = read_model(&name);
            assert!(
                model.meshes.iter().any(|mesh| !mesh.vertices.is_empty()),
                "{name}"
            );
        }

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let mut session = SkiingSession::new(false, Some(99), Default::default(), [false; 3]);
        let course = SkiingCourse::enter(&assets, &scenes, &session).unwrap();
        assert!(course.owns_current_scene(&scenes));
        let old_eye = course.scene.camera().transform().position();
        session.tick(0.25, super::super::minigames::SkiingInput::default());
        course.update(&session);
        let eye = course.scene.camera().transform().position();
        assert!(Vec3::sub(&eye, &old_eye).norm() > 5.);
        course.leave(&scenes);
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
    }
}

impl SkiingCourse {
    pub(crate) fn update(&self, session: &SkiingSession) {
        self.place(
            &self.skier,
            session.player_distance(),
            session.player_lane(),
            4. + session.jump_height() * 50.,
        );
        self.place(
            &self.snowball,
            session.player_distance() - session.snowball_gap(),
            0.,
            66.,
        );
        for (entity, obstacle) in self.obstacles.iter().zip(session.obstacles()) {
            entity.set_visible(!obstacle.hit);
        }
        for (entity, treasure) in self.treasures.iter().zip(session.treasures()) {
            entity.set_visible(!treasure.collected && !treasure.already_owned);
        }
        let (mut camera, _) = self.track.placement(
            session.progress() - 0.014,
            session.player_lane() * 0.4,
            195.,
        );
        let (target, _) = self.track.placement(
            session.progress() + 0.013,
            session.player_lane() * 0.35,
            40.,
        );
        // Keep the chase camera above the rider even on downhill sections.
        camera.y = camera
            .y
            .max(self.skier.transform().borrow().position().y + 90.);
        self.scene
            .camera_mut()
            .transform_mut()
            .set_position(&camera)
            .look_at(&target);
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ISceneManager) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(self, scenes: &ISceneManager) {
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
    }
}
