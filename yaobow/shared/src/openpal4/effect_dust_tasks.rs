//! Bounded H_077 task playback. Particle/cylinder rendering and GOB admission
//! are separate prerequisites; compiling this plan does not admit an effect.

use fileformats::utils::Pal4Node;

use super::effect_tasks::{child, integer, number, property, text};

#[derive(Clone, Debug)]
pub struct DustObjectBinding {
    pub label: String,
    pub definition_index: usize,
}

#[derive(Clone, Debug)]
pub struct DustTaskPlan {
    pub objects: [DustObjectBinding; 3],
    tasks: [Task; 10],
}

#[derive(Clone, Debug)]
struct Task {
    object: usize,
    wait_mode: i32,
    wait: f32,
    duration: f32,
    action: Action,
}

#[derive(Clone, Debug)]
enum Action {
    Show,
    Hide,
    Decrease { time: f32 },
    Scale { velocity: [f32; 3] },
    Alpha { target: u8 },
}

impl DustTaskPlan {
    pub fn from_root(root: &Pal4Node) -> Option<Self> {
        if root.name != "Effect" || root.children.len() != 5 {
            return None;
        }
        let references = child(root, "ObjectList")?;
        let bindings = child(root, "TaskList")?;
        let parameters = child(root, "TaskParamList")?;
        let definitions = child(root, "OxnList")?;
        let targets = child(root, "TargetList")?;
        if [references, bindings, parameters, definitions, targets]
            .iter()
            .any(|node| !node.properties.is_empty())
            || references.children.len() != 3
            || bindings.children.len() != 10
            || parameters.children.len() != 10
        {
            return None;
        }
        let mut objects: Vec<DustObjectBinding> = Vec::new();
        for (reference, class) in references.children.iter().zip([
            "RtkPrtStdAtomicObject",
            "RtkPrtStdAtomicObject",
            "CylinderObject",
        ]) {
            if reference.name != "Object" || !fields(reference, &["ObjectId"]) {
                return None;
            }
            let label = text(reference, "ObjectId")?;
            if label.is_empty() || objects.iter().any(|binding| binding.label == label) {
                return None;
            }
            let mut matching = definitions
                .children
                .iter()
                .enumerate()
                .filter(|(_, node)| text(node, "Attr_Label") == Some(label));
            let (definition_index, definition) = matching.next()?;
            if matching.next().is_some()
                || definition.name != class
                || text(definition, "Attr_Class_Name")? != class
            {
                return None;
            }
            objects.push(DustObjectBinding {
                label: label.into(),
                definition_index,
            });
        }
        if definitions.children.iter().any(|definition| {
            definition
                .properties
                .iter()
                .filter(|p| *p.name() == "Attr_Label")
                .count()
                > 1
        }) {
            return None;
        }
        let classes = [
            "ShowobjTask",
            "DecressTask",
            "HideobjTask",
            "ShowobjTask",
            "DecressTask",
            "HideobjTask",
            "ShowobjTask",
            "ScaleTask",
            "ChangeColorTask",
            "HideobjTask",
        ];
        let mut tasks = Vec::new();
        for (((binding, node), object), class) in bindings
            .children
            .iter()
            .zip(&parameters.children)
            .zip([0, 0, 0, 1, 1, 1, 2, 2, 2, 2])
            .zip(classes)
        {
            if binding.name != "TASK"
                || !fields(binding, &["TaskId"])
                || integer(binding, "TaskId")? != object as i32
                || node.name != class
                || text(node, "Attr_Class_Name")? != class
            {
                return None;
            }
            let mut names = vec![
                "Attr_Class_Name",
                "Attr_Task_Expect_Time",
                "Attr_Task_Wait_Mode",
                "Attr_Task_Wait_Time",
            ];
            let action = match class {
                "ShowobjTask" => Action::Show,
                "HideobjTask" => Action::Hide,
                "DecressTask" => {
                    names.extend([
                        "Attr_Inherit_Pre_Task",
                        "Attr_Task_Decress_Decress",
                        "Attr_Task_Decress_Incress",
                        "Attr_Task_Decress_Time",
                    ]);
                    let time = number(node, "Attr_Task_Decress_Time")?;
                    if integer(node, "Attr_Inherit_Pre_Task")? != 0
                        || integer(node, "Attr_Task_Decress_Decress")? != 1
                        || integer(node, "Attr_Task_Decress_Incress")? != 0
                        || time <= 0.
                    {
                        return None;
                    }
                    Action::Decrease { time }
                }
                "ScaleTask" => {
                    names.extend([
                        "Attr_Inherit_Pre_Task",
                        "Attr_Task_Scale_Result",
                        "Attr_Task_Scale_x",
                        "Attr_Task_Scale_y",
                        "Attr_Task_Scale_z",
                    ]);
                    if integer(node, "Attr_Inherit_Pre_Task")? != 0
                        || integer(node, "Attr_Task_Scale_Result")? != 0
                    {
                        return None;
                    }
                    Action::Scale {
                        velocity: [
                            number(node, "Attr_Task_Scale_x")?,
                            number(node, "Attr_Task_Scale_y")?,
                            number(node, "Attr_Task_Scale_z")?,
                        ],
                    }
                }
                "ChangeColorTask" => {
                    names.extend([
                        "Attr_Inherit_Pre_Task",
                        "Attr_Task_ChangeColor_Alpha",
                        "Attr_Task_ChangeColor_End_Alpha",
                        "Attr_Task_ChangeColor_End_Blue",
                        "Attr_Task_ChangeColor_End_Green",
                        "Attr_Task_ChangeColor_End_Red",
                    ]);
                    if integer(node, "Attr_Inherit_Pre_Task")? != 0
                        || integer(node, "Attr_Task_ChangeColor_Alpha")? != 1
                    {
                        return None;
                    }
                    for channel in ["Red", "Green", "Blue"] {
                        u8::try_from(integer(
                            node,
                            &format!("Attr_Task_ChangeColor_End_{channel}"),
                        )?)
                        .ok()?;
                    }
                    Action::Alpha {
                        target: u8::try_from(integer(node, "Attr_Task_ChangeColor_End_Alpha")?)
                            .ok()?,
                    }
                }
                _ => return None,
            };
            let duration = number(node, "Attr_Task_Expect_Time")?;
            let wait = number(node, "Attr_Task_Wait_Time")?;
            let wait_mode = integer(node, "Attr_Task_Wait_Mode")?;
            if !fields(node, &names)
                || duration < 0.
                || wait < 0.
                || wait_mode != if matches!(action, Action::Hide) { 1 } else { 2 }
                || (matches!(action, Action::Alpha { .. })
                    && (duration <= 0. || !(255. / duration).is_finite()))
            {
                return None;
            }
            tasks.push(Task {
                object,
                wait_mode,
                wait,
                duration,
                action,
            });
        }
        Some(Self {
            objects: objects.try_into().ok()?,
            tasks: tasks.try_into().ok()?,
        })
    }
}

fn fields(node: &Pal4Node, names: &[&str]) -> bool {
    node.children.is_empty()
        && node.properties.len() == names.len()
        && names.iter().all(|name| property(node, name).is_some())
}

pub trait DustTaskObjects {
    fn show(&mut self, object: usize);
    fn hide(&mut self, object: usize);
    /// Begin the native decrease operation; the particle object owns its update.
    fn decrease(&mut self, object: usize, time: f32);
    fn scale(&self, object: usize) -> [f32; 3];
    fn set_scale(&mut self, object: usize, scale: [f32; 3]);
    fn color(&self, object: usize) -> [u8; 4];
    fn set_color(&mut self, object: usize, color: [u8; 4]);
}

#[derive(Clone, Debug, Default)]
struct Clock {
    age: f32,
    elapsed: Option<f32>,
    finished_at: Option<f32>,
    color: [u8; 4],
    alpha: f32,
    alpha_velocity: f32,
}

pub struct DustTaskRuntime {
    plan: DustTaskPlan,
    clocks: [Clock; 10],
    stopped: bool,
    finished: bool,
}

impl DustTaskRuntime {
    pub fn new(plan: DustTaskPlan) -> Self {
        Self {
            plan,
            clocks: std::array::from_fn(|_| Clock::default()),
            stopped: false,
            finished: false,
        }
    }

    pub fn advance(&mut self, delta: f32, objects: &mut impl DustTaskObjects) -> bool {
        if self.stopped
            || self.finished
            || !delta.is_finite()
            || delta < 0.
            || self.clocks.iter().any(|clock| {
                !(clock.age + delta).is_finite()
                    || clock
                        .elapsed
                        .is_some_and(|elapsed| !(elapsed + delta).is_finite())
            })
        {
            return false;
        }
        for task in &self.plan.tasks {
            if let Action::Scale { velocity } = task.action {
                if objects
                    .scale(task.object)
                    .iter()
                    .zip(velocity)
                    .any(|(scale, rate)| {
                        !(*scale as f64 + rate as f64 * delta as f64).is_finite()
                            || !((*scale as f64 + rate as f64 * delta as f64) as f32).is_finite()
                    })
                {
                    return false;
                }
            }
        }
        if self.clocks.iter().all(|clock| clock.finished_at.is_some()) {
            self.finished = true;
            return true;
        }
        for (index, task) in self.plan.tasks.iter().enumerate() {
            let previous = index
                .checked_sub(1)
                .and_then(|i| self.clocks[i].finished_at);
            let clock = &mut self.clocks[index];
            if clock.finished_at.is_some() {
                continue;
            }
            clock.age += delta;
            let Some(elapsed) = clock.elapsed else {
                let ready = if task.wait_mode == 1 && index > 0 {
                    previous.is_some_and(|finished| {
                        clock.age as f64 - finished as f64 > task.wait as f64
                    })
                } else {
                    clock.age >= task.wait
                };
                if ready {
                    clock.elapsed = Some(0.);
                    match task.action {
                        Action::Show => objects.show(task.object),
                        Action::Hide => objects.hide(task.object),
                        Action::Decrease { time } => objects.decrease(task.object, time),
                        Action::Alpha { target } => {
                            clock.color = objects.color(task.object);
                            clock.alpha = f32::from(clock.color[3]) * (1. / 255.);
                            let target = f32::from(target) * (1. / 255.);
                            clock.alpha_velocity = ((f64::from(target) - f64::from(clock.alpha))
                                / f64::from(task.duration))
                                as f32;
                        }
                        Action::Scale { .. } => {}
                    }
                }
                continue;
            };
            let next = elapsed + delta;
            match task.action {
                Action::Scale { velocity } => {
                    let mut scale = objects.scale(task.object);
                    for (scale, rate) in scale.iter_mut().zip(velocity) {
                        *scale = (*scale as f64 + rate as f64 * delta as f64) as f32;
                    }
                    objects.set_scale(task.object, scale);
                }
                Action::Alpha { target } => {
                    clock.alpha = (f64::from(clock.alpha)
                        + f64::from(clock.alpha_velocity) * f64::from(delta))
                        as f32;
                    clock.color[3] = if next >= task.duration {
                        target
                    } else {
                        (f64::from(clock.alpha) * 255. + 0.5) as f32 as u8
                    };
                    objects.set_color(task.object, clock.color);
                }
                _ => {}
            }
            clock.elapsed = Some(next);
            if next >= task.duration {
                clock.finished_at = Some(clock.age);
            }
        }
        true
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::utils::{Pal4NodeProperty, Pal4NodePropertyValue};

    fn int(name: &str, value: i32) -> Pal4NodeProperty {
        Pal4NodeProperty::Int(Pal4NodePropertyValue {
            name: name.into(),
            value,
        })
    }

    fn float(name: &str, value: f32) -> Pal4NodeProperty {
        Pal4NodeProperty::Float(Pal4NodePropertyValue {
            name: name.into(),
            value,
        })
    }

    fn string(name: &str, value: &str) -> Pal4NodeProperty {
        Pal4NodeProperty::String(Pal4NodePropertyValue {
            name: name.into(),
            value: value.into(),
        })
    }

    fn node(name: &str, properties: Vec<Pal4NodeProperty>, children: Vec<Pal4Node>) -> Pal4Node {
        Pal4Node {
            name: name.into(),
            property_count: properties.len() as u32,
            properties,
            children_count: children.len() as u32,
            children: children.into_iter().map(Box::new).collect(),
        }
    }

    fn task(
        class: &str,
        duration: f32,
        mode: i32,
        wait: f32,
        mut extra: Vec<Pal4NodeProperty>,
    ) -> Pal4Node {
        extra.extend([
            string("Attr_Class_Name", class),
            float("Attr_Task_Expect_Time", duration),
            int("Attr_Task_Wait_Mode", mode),
            float("Attr_Task_Wait_Time", wait),
        ]);
        node(class, extra, vec![])
    }

    fn fixture() -> Pal4Node {
        let decrease = |duration| {
            task(
                "DecressTask",
                duration,
                2,
                0.,
                vec![
                    int("Attr_Inherit_Pre_Task", 0),
                    int("Attr_Task_Decress_Decress", 1),
                    int("Attr_Task_Decress_Incress", 0),
                    float("Attr_Task_Decress_Time", 1.),
                ],
            )
        };
        node(
            "Effect",
            vec![],
            vec![
                node(
                    "ObjectList",
                    vec![],
                    ["P_01", "lz", "yzt3"]
                        .map(|label| node("Object", vec![string("ObjectId", label)], vec![]))
                        .into_iter()
                        .collect(),
                ),
                node(
                    "TaskList",
                    vec![],
                    [0, 0, 0, 1, 1, 1, 2, 2, 2, 2]
                        .map(|index| node("TASK", vec![int("TaskId", index)], vec![]))
                        .into_iter()
                        .collect(),
                ),
                node(
                    "TaskParamList",
                    vec![],
                    vec![
                        task("ShowobjTask", 1.8, 2, 0.5, vec![]),
                        decrease(2.),
                        task("HideobjTask", 0., 1, 0., vec![]),
                        task("ShowobjTask", 1.8, 2, 0., vec![]),
                        decrease(1.5),
                        task("HideobjTask", 0., 1, 0., vec![]),
                        task("ShowobjTask", 0., 2, 0., vec![]),
                        task(
                            "ScaleTask",
                            0.5,
                            2,
                            0.,
                            vec![
                                int("Attr_Inherit_Pre_Task", 0),
                                int("Attr_Task_Scale_Result", 0),
                                float("Attr_Task_Scale_x", 20.),
                                float("Attr_Task_Scale_y", 5.),
                                float("Attr_Task_Scale_z", 20.),
                            ],
                        ),
                        task(
                            "ChangeColorTask",
                            0.2,
                            2,
                            0.3,
                            vec![
                                int("Attr_Inherit_Pre_Task", 0),
                                int("Attr_Task_ChangeColor_Alpha", 1),
                                int("Attr_Task_ChangeColor_End_Alpha", 0),
                                int("Attr_Task_ChangeColor_End_Red", 255),
                                int("Attr_Task_ChangeColor_End_Green", 255),
                                int("Attr_Task_ChangeColor_End_Blue", 255),
                            ],
                        ),
                        task("HideobjTask", 0., 1, 0., vec![]),
                    ],
                ),
                node("TargetList", vec![], vec![]),
                node(
                    "OxnList",
                    vec![],
                    [
                        ("mx", "ClumpObject"),
                        ("P_01", "RtkPrtStdAtomicObject"),
                        ("lz", "RtkPrtStdAtomicObject"),
                        ("yzt3", "CylinderObject"),
                    ]
                    .map(|(label, class)| {
                        node(
                            class,
                            vec![
                                string("Attr_Label", label),
                                string("Attr_Class_Name", class),
                            ],
                            vec![],
                        )
                    })
                    .into_iter()
                    .collect(),
                ),
            ],
        )
    }

    #[derive(Debug, PartialEq)]
    struct Objects {
        shown: [bool; 3],
        scale: [f32; 3],
        color: [u8; 4],
        events: Vec<String>,
    }

    impl Default for Objects {
        fn default() -> Self {
            Self {
                shown: [false; 3],
                scale: [0.2; 3],
                color: [251, 238, 0, 255],
                events: vec![],
            }
        }
    }

    impl DustTaskObjects for Objects {
        fn show(&mut self, object: usize) {
            self.shown[object] = true;
            self.events.push(format!("show {object}"));
        }
        fn hide(&mut self, object: usize) {
            self.shown[object] = false;
            self.events.push(format!("hide {object}"));
        }
        fn decrease(&mut self, object: usize, time: f32) {
            self.events.push(format!("decrease {object} {time}"));
        }
        fn scale(&self, object: usize) -> [f32; 3] {
            assert_eq!(object, 2);
            self.scale
        }
        fn set_scale(&mut self, object: usize, scale: [f32; 3]) {
            assert_eq!(object, 2);
            self.scale = scale;
        }
        fn color(&self, object: usize) -> [u8; 4] {
            assert_eq!(object, 2);
            self.color
        }
        fn set_color(&mut self, object: usize, color: [u8; 4]) {
            assert_eq!(object, 2);
            self.color = color;
        }
    }

    fn runtime() -> DustTaskRuntime {
        DustTaskRuntime::new(DustTaskPlan::from_root(&fixture()).unwrap())
    }

    #[test]
    fn dust_tasks_start_independently_then_hide_after_strict_predecessor_completion() {
        let mut runtime = runtime();
        let mut objects = Objects::default();
        assert!(runtime.advance(0.25, &mut objects));
        assert_eq!(
            objects.events,
            ["decrease 0 1", "show 1", "decrease 1 1", "show 2"]
        );
        assert_eq!(objects.scale, [0.2; 3]);
        runtime.advance(0.25, &mut objects);
        assert_eq!(objects.events.last().unwrap(), "show 0");
        assert_eq!(objects.color, [251, 238, 0, 255]);
        assert_eq!(objects.scale, [5.2, 1.45, 5.2]);
        runtime.advance(0.25, &mut objects);
        assert_eq!(objects.color, [251, 238, 0, 0]);
        assert!(
            objects.shown[2],
            "same-tick completion must not start a zero-delay successor"
        );
        runtime.advance(0.25, &mut objects);
        assert_eq!(objects.events.last().unwrap(), "hide 2");
        for _ in 0..7 {
            runtime.advance(0.25, &mut objects);
        }
        assert!(
            !runtime.finished(),
            "group cleanup follows the final completion tick"
        );
        assert_eq!(objects.shown, [false; 3]);
        runtime.advance(0.25, &mut objects);
        assert!(runtime.finished());
        assert!(!runtime.advance(0.25, &mut objects));
        assert_eq!(
            objects
                .events
                .iter()
                .filter(|event| event.starts_with("decrease"))
                .count(),
            2
        );
    }

    #[test]
    fn relative_scale_is_velocity_and_keeps_native_last_tick_overshoot() {
        let mut runtime = runtime();
        let mut objects = Objects::default();
        runtime.advance(0.1, &mut objects);
        runtime.advance(0.4, &mut objects);
        runtime.advance(0.4, &mut objects);
        for (actual, expected) in objects.scale.into_iter().zip([16.2, 4.2, 16.2]) {
            assert!((actual - expected).abs() < 0.00001);
        }
        let completed_scale = objects.scale;
        runtime.advance(0.1, &mut objects);
        assert_eq!(objects.scale, completed_scale);
    }

    #[test]
    fn dust_alpha_rounds_the_halfway_byte_before_snapping_to_target() {
        let mut runtime = runtime();
        let mut objects = Objects::default();
        runtime.advance(0.25, &mut objects);
        runtime.advance(0.25, &mut objects);

        runtime.advance(0.1, &mut objects);
        assert_eq!(objects.color, [251, 238, 0, 128]);
        runtime.advance(0.25, &mut objects);
        assert_eq!(objects.color, [251, 238, 0, 0]);
    }

    #[test]
    fn alpha_captures_at_delayed_start_preserves_rgb_and_stop_does_not_finish_tasks() {
        let mut runtime = runtime();
        let mut objects = Objects::default();
        runtime.advance(0.25, &mut objects);
        objects.color = [7, 11, 13, 200];
        runtime.advance(0.25, &mut objects);
        runtime.advance(0.1, &mut objects);
        assert_eq!(objects.color, [7, 11, 13, 100]);
        runtime.stop();
        let before = format!("{objects:?}");
        assert!(!runtime.advance(10., &mut objects));
        assert_eq!(format!("{objects:?}"), before);
    }

    #[test]
    fn invalid_steps_are_atomic_and_zero_delta_can_start_due_tasks() {
        let mut runtime = runtime();
        let mut objects = Objects::default();
        for delta in [-1., f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(!runtime.advance(delta, &mut objects));
        }
        assert_eq!(objects, Objects::default());
        runtime.advance(0., &mut objects);
        assert_eq!(
            objects.events,
            ["decrease 0 1", "show 1", "decrease 1 1", "show 2"]
        );
        assert_eq!(objects.scale, [0.2; 3]);
        runtime.advance(0.25, &mut objects);
        assert!(
            !objects.shown[0],
            "invalid steps must not spend the delayed-show clock"
        );
    }

    #[test]
    fn dust_compiler_rejects_ambiguous_bindings_and_unsupported_task_variants() {
        let mut root = fixture();
        let duplicate = fixture().children[4].children.remove(1);
        root.children[4].children.push(duplicate);
        assert!(DustTaskPlan::from_root(&root).is_none());
        let mut root = fixture();
        root.children[1].children[0].properties[0] = int("TaskId", 1);
        assert!(DustTaskPlan::from_root(&root).is_none());
        for (index, replacement) in [
            (7, int("Attr_Task_Scale_Result", 1)),
            (8, int("Attr_Task_ChangeColor_Alpha", 0)),
            (1, int("Attr_Inherit_Pre_Task", 1)),
            (0, int("Attr_Task_Wait_Mode", 3)),
            (3, int("Attr_Task_Wait_Mode", 1)),
            (0, float("Attr_Task_Wait_Time", f32::NAN)),
            (8, float("Attr_Task_Expect_Time", 0.)),
        ] {
            let mut root = fixture();
            let node = &mut root.children[2].children[index];
            let name = replacement.name().to_string().unwrap();
            *node
                .properties
                .iter_mut()
                .find(|p| *p.name() == name.as_str())
                .unwrap() = replacement;
            assert!(DustTaskPlan::from_root(&root).is_none(), "{name}");
        }
        let mut root = fixture();
        root.children[2].children[8]
            .properties
            .push(int("Attr_Task_ChangeColor_Rollback", 1));
        assert!(DustTaskPlan::from_root(&root).is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h077_graph_binds_selected_definitions_and_finishes_all_ten_tasks() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let effect = fileformats::pal4::eft::EftFile::read(
            &vfs.read_to_end("/gamedata/effect/script/H_077.eft")
                .unwrap(),
        )
        .unwrap();
        let plan = DustTaskPlan::from_root(&effect.root).unwrap();
        assert_eq!(
            plan.objects.each_ref().map(|object| object.label.as_str()),
            ["P_01", "lz", "yzt3"]
        );
        assert_eq!(
            plan.objects
                .each_ref()
                .map(|object| object.definition_index),
            [0, 1, 3]
        );
        let mut runtime = DustTaskRuntime::new(plan);
        let mut objects = Objects::default();
        for _ in 0..200 {
            if runtime.finished() {
                break;
            }
            assert!(runtime.advance(1. / 60., &mut objects));
        }
        assert!(runtime.finished());
        assert_eq!(
            objects.events,
            [
                "decrease 0 1",
                "show 1",
                "decrease 1 1",
                "show 2",
                "show 0",
                "hide 2",
                "hide 1",
                "hide 0",
            ]
        );
        assert_eq!(objects.color, [251, 238, 0, 0]);
        assert_eq!(objects.shown, [false; 3]);
    }
}
