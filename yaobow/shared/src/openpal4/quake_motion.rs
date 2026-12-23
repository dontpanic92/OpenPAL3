use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::{
    camera_quake::{Action, QuakeParameters},
    mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct QuakeMotionProgress {
    tasks: Option<Vec<MotionTaskClock>>,
    start: Option<Vec3>,
    pose: Mat44,
}

impl QuakeMotionProgress {
    pub fn elapsed(&self) -> Option<f32> {
        self.tasks.as_ref().and_then(|tasks| {
            let move_index = if tasks.len() == 5 { 1 } else { 2 };
            tasks.get(move_index).map(|task| task.elapsed)
        })
    }
}

#[derive(Clone, Debug)]
enum QuakeMotionKind {
    /// `[16, 20, 0, 21]` (M19): pose -> start quake -> linear move -> stop quake.
    StopQuake { waits: [f32; 4] },
    /// `[16, 0, 20, 15, 15]` (M07/4 MO004/MO005): pose -> linear move -> finite quake -> activate two effects.
    ActivateEffects {
        waits: [f32; 5],
        targets: [String; 2],
    },
}

impl QuakeMotionKind {
    fn move_index(&self) -> usize {
        match self {
            Self::StopQuake { .. } => 2,
            Self::ActivateEffects { .. } => 1,
        }
    }

    fn waits(&self) -> &[f32] {
        match self {
            Self::StopQuake { waits } => waits,
            Self::ActivateEffects { waits, .. } => waits,
        }
    }

    fn targets(&self) -> &[String] {
        match self {
            Self::StopQuake { .. } => &[],
            Self::ActivateEffects { targets, .. } => targets,
        }
    }
}

pub(super) struct QuakeMotion {
    pub initial_transform: Mat44,
    pub target: Vec3,
    pub duration: f32,
    pub sound: Option<String>,
    parameters: QuakeParameters,
    kind: QuakeMotionKind,
    tasks: Option<Vec<MotionTaskClock>>,
    start: Option<Vec3>,
    pending: Option<Action>,
    pending_activations: Vec<String>,
}

impl QuakeMotion {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<Self> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::MACHINE
            || entry.flags != [1, 1, 0]
            || !entry.research_function.to_string().ok()?.is_empty()
            || integer(Fixed::STORE, 0) != 1
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::CAMERA_COLLIDE, 0) != 1
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Fixed::HIDE, 0) != 0
            || integer(Fixed::VALIDFOR, -1) != -1
            || integer(Fixed::MARKER, 0) != 0
            || entry
                .parameters
                .iter()
                .any(|property| property.name().starts_with("PAL4_GAMEOBJECT_float"))
        {
            return None;
        }
        let research_num = integer(Fixed::RESEARCH_NUM, -1);
        let mut tasks = Vec::new();
        for property in &entry.parameters {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                if property.name() == Machine::CONDITION {
                    if array.0.iter().any(|condition| {
                        condition
                            .get_property(Machine::PROPID)
                            .and_then(GobProperty::value_i32)
                            .is_some_and(|id| id >= 0)
                    }) {
                        return None;
                    }
                } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                    tasks.extend(&array.0);
                }
            }
        }
        let scalar = |task: &fileformats::pal4::gob::GobObject, name| {
            task.get_property(name)?
                .value_f32()
                .filter(|value| value.is_finite())
        };
        let (pose, movement, quake, motion_kind) = match tasks.as_slice() {
            [pose, quake, movement, stop] if research_num == -1 => {
                let mut waits = [0.; 4];
                for (index, (task, expected)) in tasks.iter().zip([16, 20, 0, 21]).enumerate() {
                    if task.get_property(Task::TYPE)?.value_i32()? != expected
                        || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
                    {
                        return None;
                    }
                    waits[index] = scalar(task, Task::WAIT_TIME)?;
                    if waits[index] < 0. || (index != 2 && scalar(task, Task::EXPT_TIME)? != 0.) {
                        return None;
                    }
                }
                if scalar(stop, Task::EXPT_TIME)? != 0. {
                    return None;
                }
                (
                    *pose,
                    *movement,
                    *quake,
                    QuakeMotionKind::StopQuake { waits },
                )
            }
            [pose, movement, quake, act0, act1] if research_num == 1 => {
                let mut waits = [0.; 5];
                for (index, (task, expected)) in tasks.iter().zip([16, 0, 20, 15, 15]).enumerate() {
                    if task.get_property(Task::TYPE)?.value_i32()? != expected
                        || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
                    {
                        return None;
                    }
                    waits[index] = scalar(task, Task::WAIT_TIME)?;
                    if waits[index] < 0. || (index != 1 && scalar(task, Task::EXPT_TIME)? != 0.) {
                        return None;
                    }
                }
                let mut targets = Vec::with_capacity(2);
                for task in [act0, act1] {
                    if task.get_property(Task::ACTIVE_OBJECT_CTRL)?.value_i32()? != 1 {
                        return None;
                    }
                    let name = task
                        .get_property(Task::ACTIVE_OBJECT_NAME)?
                        .value_string()?;
                    if name.is_empty() {
                        return None;
                    }
                    targets.push(name.to_owned());
                }
                (
                    *pose,
                    *movement,
                    *quake,
                    QuakeMotionKind::ActivateEffects {
                        waits,
                        targets: targets.try_into().ok()?,
                    },
                )
            }
            _ => return None,
        };
        let duration = scalar(movement, Task::EXPT_TIME)?;
        if duration <= 0.
            || scalar(quake, Task::EXPT_TIME)? != 0.
            || movement
                .get_property(Task::MOVE_EFFECT_NAME)?
                .value_string()?
                != ""
        {
            return None;
        }
        let sound = movement
            .get_property(Task::MOVE_SOUND_NAME)?
            .value_string()?;
        if !sound.is_empty() && movement.get_property(Task::MOVE_SOUND_TIME)?.value_i32()? != -1 {
            return None;
        }
        let position = Vec3::new(
            scalar(pose, Task::START_POS_X)?,
            scalar(pose, Task::START_POS_Y)?,
            scalar(pose, Task::START_POS_Z)?,
        );
        let rotation = Vec3::new(
            scalar(pose, Task::START_ROT_X)?,
            scalar(pose, Task::START_ROT_Y)?,
            scalar(pose, Task::START_ROT_Z)?,
        );
        let scale = entry.get_property(Fixed::SCALE)?.value_f32()?;
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let mut transform = Transform::new();
        transform
            .scale_local(&Vec3::new(scale, scale, scale))
            .rotate_axis_angle_local(&Vec3::BACK, rotation.z.to_radians())
            .rotate_axis_angle_local(&Vec3::UP, rotation.y.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, rotation.x.to_radians())
            .set_position(&position);
        Some(Self {
            initial_transform: *transform.matrix(),
            target: Vec3::new(
                scalar(movement, Task::MOVE_TARGET_X)?,
                scalar(movement, Task::MOVE_TARGET_Y)?,
                scalar(movement, Task::MOVE_TARGET_Z)?,
            ),
            duration,
            sound: (!sound.is_empty()).then(|| sound.to_owned()),
            parameters: QuakeParameters::from_task(quake)?,
            kind: motion_kind,
            tasks: None,
            start: None,
            pending: None,
            pending_activations: Vec::new(),
        })
    }

    pub fn targets(&self) -> &[String] {
        self.kind.targets()
    }

    pub fn start(&mut self) {
        self.tasks = Some(vec![MotionTaskClock::new(); self.kind.waits().len()]);
        self.start = None;
        self.pending = None;
        self.pending_activations.clear();
    }

    pub fn cancel(&mut self) {
        self.tasks = None;
        self.start = None;
        self.pending = None;
        self.pending_activations.clear();
    }

    pub fn running(&self) -> bool {
        self.tasks.is_some()
    }

    pub fn sound_ready(&self) -> bool {
        let move_index = self.kind.move_index();
        self.tasks
            .as_ref()
            .is_some_and(|tasks| tasks[move_index].phase == TaskPhase::Running)
    }

    pub fn elapsed(&self) -> Option<f32> {
        let move_index = self.kind.move_index();
        self.tasks.as_ref().map(|tasks| tasks[move_index].elapsed)
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.pending.take()
    }

    pub fn take_activations(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_activations)
    }

    pub fn advance(&mut self, entity: &ComRc<IEntity>, delta: f32) {
        if !delta.is_finite() || delta <= 0. {
            return;
        }
        let Some(mut tasks) = self.tasks.take() else {
            return;
        };
        if tasks.iter().all(|task| task.phase == TaskPhase::Finished) {
            return;
        }
        let move_index = self.kind.move_index();
        let waits = self.kind.waits();
        for index in 0..tasks.len() {
            if tasks[index].phase == TaskPhase::Finished {
                continue;
            }
            let duration = (index == move_index).then_some(self.duration);
            let event = if index == 0 {
                tasks[index].advance_group_relative(index, delta, waits[index], duration)
            } else {
                let previous = tasks[index - 1];
                tasks[index].advance(index, Some(previous), delta, waits[index], duration)
            };
            match event {
                Some(MotionTaskEvent::Started(0)) => {
                    let transform = entity.transform();
                    let mut transform = transform.borrow_mut();
                    let mut pose = self.initial_transform;
                    for column in 0..3 {
                        let norm = |m: &Mat44| {
                            (0..3)
                                .map(|row| f64::from(m[row][column]).powi(2))
                                .sum::<f64>()
                                .sqrt()
                        };
                        let ratio = norm(transform.matrix()) / norm(&pose);
                        for row in 0..3 {
                            pose[row][column] = (f64::from(pose[row][column]) * ratio) as f32;
                        }
                    }
                    transform.set_matrix(pose);
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                Some(MotionTaskEvent::Started(started)) if started == move_index => {
                    self.start = Some(entity.transform().borrow().position())
                }
                Some(MotionTaskEvent::Moved(elapsed)) => {
                    entity.transform().borrow_mut().set_position(&Vec3::lerp(
                        &self.start.unwrap(),
                        &self.target,
                        elapsed / self.duration,
                    ));
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                Some(MotionTaskEvent::Started(started)) => match &self.kind {
                    QuakeMotionKind::StopQuake { .. } if started == 1 => {
                        self.pending = Some(Action::Start(self.parameters));
                    }
                    QuakeMotionKind::StopQuake { .. } if started == 3 => {
                        self.pending = Some(Action::Stop);
                    }
                    QuakeMotionKind::ActivateEffects { .. } if started == 2 => {
                        self.pending = Some(Action::Start(self.parameters));
                    }
                    QuakeMotionKind::ActivateEffects { targets, .. }
                        if started == 3 || started == 4 =>
                    {
                        self.pending_activations.push(targets[started - 3].clone());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        self.tasks = Some(tasks);
    }

    pub fn snapshot(&self, entity: &ComRc<IEntity>) -> QuakeMotionProgress {
        QuakeMotionProgress {
            tasks: self.tasks.clone(),
            start: self.start,
            pose: *entity.transform().borrow().matrix(),
        }
    }

    pub fn restore(&mut self, entity: &ComRc<IEntity>, saved: QuakeMotionProgress) -> bool {
        if !saved
            .pose
            .floats()
            .iter()
            .flatten()
            .all(|value| value.is_finite())
            || saved.pose[3] != [0., 0., 0., 1.]
            || saved
                .start
                .is_some_and(|start| ![start.x, start.y, start.z].into_iter().all(f32::is_finite))
        {
            return false;
        }
        let move_index = self.kind.move_index();
        let waits = self.kind.waits();
        if let Some(tasks) = &saved.tasks {
            if tasks.len() != waits.len() {
                return false;
            }
            for (index, task) in tasks.iter().enumerate() {
                let duration = if index == move_index {
                    self.duration
                } else {
                    0.
                };
                if ![task.clock, task.elapsed, task.finished_at]
                    .into_iter()
                    .all(|value| value.is_finite() && value >= 0.)
                    || task.elapsed > duration
                    || task.finished_at > task.clock
                    || task.phase == TaskPhase::Waiting
                        && (task.elapsed != 0. || task.finished_at != 0.)
                    || task.phase == TaskPhase::Running && task.finished_at != 0.
                    || task.phase == TaskPhase::Finished && task.elapsed != duration
                    || task.phase == TaskPhase::Finished && task.finished_at != task.clock
                    || task.phase != TaskPhase::Waiting
                        && !task
                            .ready_mode_one(index.checked_sub(1).map(|p| tasks[p]), waits[index])
                    || index == move_index
                        && (task.phase != TaskPhase::Waiting) != saved.start.is_some()
                {
                    return false;
                }
            }
        }
        self.tasks = saved.tasks;
        self.start = saved.start;
        self.pending = None;
        self.pending_activations.clear();
        entity.transform().borrow_mut().set_matrix(saved.pose);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::CoreEntity;

    fn program() -> QuakeMotion {
        QuakeMotion {
            initial_transform: Mat44::new_identity(),
            target: Vec3::new(0., 10., 0.),
            duration: 1.,
            sound: Some("wc001".into()),
            parameters: serde_json::from_value(
                serde_json::json!({"duration":22.,"amplitude":15.,"frequency":55.}),
            )
            .unwrap(),
            kind: QuakeMotionKind::StopQuake {
                waits: [0., 0., 0., 0.25],
            },
            tasks: None,
            start: None,
            pending: None,
            pending_activations: Vec::new(),
        }
    }

    fn dust_program() -> QuakeMotion {
        QuakeMotion {
            initial_transform: Mat44::new_identity(),
            target: Vec3::new(0., -10., 0.),
            duration: 1.,
            sound: Some("wc001".into()),
            parameters: serde_json::from_value(
                serde_json::json!({"duration":1.5,"amplitude":20.,"frequency":55.}),
            )
            .unwrap(),
            kind: QuakeMotionKind::ActivateEffects {
                waits: [0., 0., 0., 0., 0.],
                targets: ["dust01".into(), "dust02".into()],
            },
            tasks: None,
            start: None,
            pending: None,
            pending_activations: Vec::new(),
        }
    }

    #[test]
    fn quake_and_movement_have_separate_start_finish_clocks_and_owned_sound_windows() {
        let entity = CoreEntity::create("lift".into(), true);
        let mut motion = program();
        motion.start();
        let mut starts = Vec::new();
        let mut sounds = Vec::new();
        for tick in 1..=13 {
            motion.advance(&entity, 0.25);
            if let Some(action) = motion.take_action() {
                starts.push((tick, matches!(action, Action::Start(_))));
            }
            if motion.sound_ready() {
                sounds.push(tick);
            }
            if tick == 10 {
                assert!(
                    starts.iter().all(|(_, start)| *start),
                    "stop delay is strict at equality"
                );
            }
        }
        assert_eq!(starts, [(3, true), (11, false)]);
        assert_eq!(sounds, [5, 6, 7, 8]);
        assert!(!motion.running());
        assert_eq!(entity.transform().borrow().position().y, 10.);
    }

    #[test]
    fn authored_pose_preserves_small_and_large_current_scales_without_nonfinite_components() {
        for (authored_scale, current_scale) in [(1e-20, 1e20), (1e20, 1e-20)] {
            let entity = CoreEntity::create("lift".into(), true);
            let mut motion = program();
            for axis in 0..3 {
                motion.initial_transform[axis][axis] = authored_scale;
            }
            entity.transform().borrow_mut().scale_local(&Vec3::new(
                current_scale,
                current_scale,
                current_scale,
            ));
            motion.start();
            motion.advance(&entity, 0.25);
            let transform = entity.transform();
            let transform = transform.borrow();
            assert!(
                transform
                    .matrix()
                    .floats()
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite())
            );
            for axis in 0..3 {
                assert!((transform.matrix()[axis][axis] / current_scale - 1.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn invalid_quake_cursors_are_rejected_atomically_and_cancel_does_not_emit_stop() {
        let entity = CoreEntity::create("lift".into(), true);
        let mut motion = program();
        motion.start();
        for _ in 0..6 {
            motion.advance(&entity, 0.25);
            motion.take_action();
        }
        let saved = motion.snapshot(&entity);
        for case in 0..7 {
            let mut invalid = saved.clone();
            match case {
                0 => invalid.tasks.as_mut().unwrap()[2].elapsed = f32::NAN,
                1 => invalid.tasks.as_mut().unwrap()[1].phase = TaskPhase::Waiting,
                2 => invalid.start = None,
                3 => invalid.pose[0][0] = f32::INFINITY,
                4 => invalid.pose[3][0] = 1.,
                5 => invalid.tasks.as_mut().unwrap()[2].elapsed = 2.,
                _ => invalid.tasks.as_mut().unwrap()[3].phase = TaskPhase::Running,
            }
            assert!(!motion.restore(&entity, invalid));
            assert_eq!(
                serde_json::to_value(motion.snapshot(&entity)).unwrap(),
                serde_json::to_value(&saved).unwrap()
            );
        }
        motion.cancel();
        let pose = *entity.transform().borrow().matrix();
        motion.advance(&entity, 100.);
        assert!(motion.take_action().is_none());
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
    }

    #[test]
    fn dust_controller_runs_move_then_finite_quake_then_activates_both_effects_and_restores() {
        let entity = CoreEntity::create("MO004".into(), true);
        let mut motion = dust_program();
        motion.start();
        let mut actions = Vec::new();
        let mut activations = Vec::new();
        let mut sounds = Vec::new();
        for tick in 1..=14 {
            motion.advance(&entity, 0.25);
            if let Some(action) = motion.take_action() {
                actions.push((tick, matches!(action, Action::Start(_))));
            }
            for target in motion.take_activations() {
                activations.push((tick, target));
            }
            if motion.sound_ready() {
                sounds.push(tick);
            }
        }
        assert_eq!(sounds, [3, 4, 5, 6]);
        assert_eq!(actions, [(8, true)]);
        assert_eq!(
            activations,
            [(10, "dust01".to_string()), (12, "dust02".to_string())]
        );
        assert!(!motion.running());
        assert_eq!(entity.transform().borrow().position().y, -10.);

        // Mid-motion snapshot/restore round-trip and length mismatch rejection.
        let entity = CoreEntity::create("MO004".into(), true);
        let mut original = dust_program();
        original.start();
        for _ in 0..4 {
            original.advance(&entity, 0.25);
        }
        let saved = original.snapshot(&entity);
        assert_eq!(saved.elapsed(), Some(0.25));
        let mut invalid = saved.clone();
        invalid.tasks.as_mut().unwrap().pop();
        assert!(!original.restore(&entity, invalid));

        let reloaded = CoreEntity::create("MO004".into(), true);
        let mut restored = dust_program();
        assert!(restored.restore(&reloaded, saved));
        for _ in 0..10 {
            original.advance(&entity, 0.25);
            restored.advance(&reloaded, 0.25);
            assert_eq!(
                original.take_activations(),
                restored.take_activations(),
                "restored controller should emit identical Task 15 activations"
            );
        }
        assert!(!restored.running());
        assert_eq!(reloaded.transform().borrow().position().y, -10.);
    }

    #[test]
    #[ignore = "requires local original PAL4 assets (PAL4_ASSET_ROOT)"]
    fn original_m07_4_mo004_and_mo005_admit_cleanly() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap_or_else(|_| r"F:\PAL4".into());
        let vfs = packfs::init_virtual_fs(&root, None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M07/4/GameObjs.gob")
                .expect("M07/4 GOB"),
        ))
        .expect("parse M07/4 GOB");
        for (name, expected_targets) in [
            ("MO004", ["dust01", "dust02"]),
            ("MO005", ["dust03", "dust04"]),
        ] {
            let entry = gob
                .entries
                .iter()
                .find(|entry| entry.name.to_string().ok().as_deref() == Some(name))
                .expect("M07/4 dust controller entry");
            let motion = QuakeMotion::from_entry(entry, GobObjectType::MACHINE)
                .unwrap_or_else(|| panic!("{name} should admit as ActivateEffects QuakeMotion"));
            assert_eq!(motion.targets(), expected_targets);
            assert_eq!(motion.sound.as_deref(), Some("wc001"));
            assert!((motion.duration - 1.5).abs() < 1e-5);
        }
    }
}
