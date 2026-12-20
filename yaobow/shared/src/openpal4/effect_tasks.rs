//! Task playback for the bounded H_168 graph; world-effect admission and
//! detached retirement are handled separately by the rendering host.

use fileformats::utils::{Pal4Node, Pal4NodeProperty};
use radiance::math::Mat44;

use super::random::next_effect_rand;

#[derive(Clone, Debug)]
pub struct EffectObjectBinding {
    pub label: String,
    pub definition_index: usize,
    pub initial_color: [u8; 4],
}

#[derive(Clone, Debug)]
pub struct EffectTaskPlan {
    pub objects: [EffectObjectBinding; 2],
    rotation: [f32; 3],
    colors: [ColorParameters; 2],
    trail: TrailParameters,
}

#[derive(Clone, Copy, Debug)]
struct ColorParameters {
    duration: f32,
    alpha: u8,
}

#[derive(Clone, Copy, Debug)]
struct TrailParameters {
    interval: f32,
    life: f32,
    count: usize,
}

impl EffectTaskPlan {
    pub(super) fn planar_trail_count(&self) -> Option<usize> {
        (self.rotation[0] == 0. && self.rotation[1] == 0.).then_some(self.trail.count)
    }

    pub fn from_root(root: &Pal4Node) -> Option<Self> {
        if root.name != "Effect" {
            return None;
        }
        let references = child(root, "ObjectList")?;
        let bindings = child(root, "TaskList")?;
        let parameters = child(root, "TaskParamList")?;
        let definitions = child(root, "OxnList")?;
        let targets = child(root, "TargetList")?;
        if root.children.len() != 5
            || [references, bindings, parameters, definitions, targets]
                .iter()
                .any(|node| !node.properties.is_empty())
            || references.children.len() != 2
            || bindings.children.len() != 6
            || parameters.children.len() != 6
            || definitions.children.iter().any(|definition| {
                definition
                    .properties
                    .iter()
                    .filter(|property| *property.name() == "Attr_Label")
                    .count()
                    > 1
            })
        {
            return None;
        }
        for (binding, expected) in bindings.children.iter().zip([0, 0, 0, 0, 1, 1]) {
            if binding.name != "TASK"
                || !leaf_properties(binding, &["TaskId"])
                || integer(binding, "TaskId")? != expected
            {
                return None;
            }
        }
        let mut objects = Vec::new();
        for reference in &references.children {
            if reference.name != "Object" || !leaf_properties(reference, &["ObjectId"]) {
                return None;
            }
            let label = text(reference, "ObjectId")?;
            if label.is_empty()
                || objects
                    .iter()
                    .any(|object: &EffectObjectBinding| object.label == label)
            {
                return None;
            }
            let mut candidates = definitions
                .children
                .iter()
                .enumerate()
                .filter(|(_, definition)| text(definition, "Attr_Label") == Some(label));
            let (definition_index, definition) = candidates.next()?;
            if candidates.next().is_some()
                || definition.name != "StripObject"
                || text(definition, "Attr_Class_Name")? != "StripObject"
            {
                return None;
            }
            let mut initial_color = [0; 4];
            for (value, channel) in initial_color
                .iter_mut()
                .zip(["Red", "Green", "Blue", "Alpha"])
            {
                *value = u8::try_from(integer(
                    definition,
                    &format!("Attr_Strip_Vertex_Col_{channel}"),
                )?)
                .ok()?;
            }
            initial_color[3] = initial_color[3].min(254);
            objects.push(EffectObjectBinding {
                label: label.into(),
                definition_index,
                initial_color,
            });
        }
        let tasks = &parameters.children;
        for index in [0, 4] {
            if task(&tasks[index], "ShowobjTask", &[])? != 0. {
                return None;
            }
        }
        let rotation = &tasks[1];
        if task(
            rotation,
            "RotateTask",
            &[
                "Attr_Add_Vel",
                "Attr_Add_Vel_x",
                "Attr_Add_Vel_y",
                "Attr_Add_Vel_z",
                "Attr_Inherit_Pre_Task",
                "Attr_Task_Rotate_LockedLookAt",
                "Attr_Task_Rotate_Result",
                "Attr_Task_Rotate_Rollback",
                "Attr_Task_Rotate_Time_Bias",
                "Attr_Task_Rotate_x",
                "Attr_Task_Rotate_y",
                "Attr_Task_Rotate_z",
                "Attr_Time_Interval",
                "Attr_Time_Interval2",
            ],
        )? != -1.
            || !integers_are(
                rotation,
                &[
                    ("Attr_Add_Vel", 0),
                    ("Attr_Inherit_Pre_Task", 0),
                    ("Attr_Task_Rotate_LockedLookAt", 0),
                    ("Attr_Task_Rotate_Result", 0),
                    ("Attr_Task_Rotate_Rollback", 0),
                ],
            )
            || !zeroes(
                rotation,
                &[
                    "Attr_Add_Vel_x",
                    "Attr_Add_Vel_y",
                    "Attr_Add_Vel_z",
                    "Attr_Task_Rotate_Time_Bias",
                    "Attr_Time_Interval",
                    "Attr_Time_Interval2",
                ],
            )
        {
            return None;
        }
        let rotation = [
            number(rotation, "Attr_Task_Rotate_x")?,
            number(rotation, "Attr_Task_Rotate_y")?,
            number(rotation, "Attr_Task_Rotate_z")?,
        ];
        let colors = [color_parameters(&tasks[2])?, color_parameters(&tasks[5])?];
        let trail = &tasks[3];
        if task(
            trail,
            "RumpShahdowTask",
            &[
                "Attr_Task_RumpShadow_CheckChange",
                "Attr_Task_RumpShadow_Fps",
                "Attr_Task_RumpShadow_Life",
                "Attr_Task_RumpShadow_MaxCount",
            ],
        )? != -1.
            || integer(trail, "Attr_Task_RumpShadow_CheckChange")? != 0
        {
            return None;
        }
        let fps = number(trail, "Attr_Task_RumpShadow_Fps")?;
        let life = number(trail, "Attr_Task_RumpShadow_Life")?;
        let count = usize::try_from(integer(trail, "Attr_Task_RumpShadow_MaxCount")?).ok()?;
        let interval = 1. / fps;
        if fps <= 0.
            || !interval.is_finite()
            || interval <= 0.
            || life <= 0.
            || !(1..=16).contains(&count)
        {
            return None;
        }
        Some(Self {
            objects: objects.try_into().ok()?,
            rotation,
            colors,
            trail: TrailParameters {
                interval,
                life,
                count,
            },
        })
    }
}

fn color_parameters(node: &Pal4Node) -> Option<ColorParameters> {
    let duration = task(
        node,
        "ChangeColorTask",
        &[
            "Attr_Inherit_Pre_Task",
            "Attr_Task_ChangeColor_Alpha",
            "Attr_Task_ChangeColor_End_Alpha",
            "Attr_Task_ChangeColor_End_Blue",
            "Attr_Task_ChangeColor_End_Green",
            "Attr_Task_ChangeColor_End_Red",
            "Attr_Task_ChangeColor_Rollback",
            "Attr_Task_ChangeColor_Time_Bias",
            "Attr_Task_ChangeColor_Total",
            "Attr_Time_Interval",
            "Attr_Time_Interval2",
        ],
    )?;
    if duration < f32::MIN_POSITIVE
        || !integers_are(
            node,
            &[
                ("Attr_Inherit_Pre_Task", 0),
                ("Attr_Task_ChangeColor_Alpha", 1),
                ("Attr_Task_ChangeColor_Rollback", 1),
                ("Attr_Task_ChangeColor_Total", 0),
            ],
        )
        || !zeroes(
            node,
            &[
                "Attr_Task_ChangeColor_Time_Bias",
                "Attr_Time_Interval",
                "Attr_Time_Interval2",
            ],
        )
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
    Some(ColorParameters {
        duration,
        alpha: u8::try_from(integer(node, "Attr_Task_ChangeColor_End_Alpha")?).ok()?,
    })
}

pub(super) fn property<'a>(node: &'a Pal4Node, name: &str) -> Option<&'a Pal4NodeProperty> {
    let mut matching = node
        .properties
        .iter()
        .filter(|property| *property.name() == name);
    let value = matching.next()?;
    matching.next().is_none().then_some(value)
}

pub(super) fn text<'a>(node: &'a Pal4Node, name: &str) -> Option<&'a str> {
    let Pal4NodeProperty::String(value) = property(node, name)? else {
        return None;
    };
    let text = std::str::from_utf8(value.value.data()).ok()?;
    (!text.contains('\0')).then_some(text)
}

pub(super) fn integer(node: &Pal4Node, name: &str) -> Option<i32> {
    property(node, name)?.i32()
}

pub(super) fn number(node: &Pal4Node, name: &str) -> Option<f32> {
    property(node, name)?
        .f32()
        .filter(|value| value.is_finite())
}

pub(super) fn advance_change_color_alpha(alpha: f32, velocity: f32, delta: f32) -> f32 {
    // ChangeColor spills RGB deltas to float but retains the alpha product (0x61c5f8).
    (f64::from(alpha) + f64::from(velocity) * f64::from(delta)) as f32
}

pub(super) fn child<'a>(node: &'a Pal4Node, name: &str) -> Option<&'a Pal4Node> {
    let mut matching = node.children.iter().filter(|child| child.name == name);
    let value = matching.next()?;
    matching.next().is_none().then_some(value)
}

fn leaf_properties(node: &Pal4Node, names: &[&str]) -> bool {
    node.children.is_empty()
        && node.properties.len() == names.len()
        && names.iter().all(|name| property(node, name).is_some())
}

fn task(node: &Pal4Node, class: &str, extra: &[&str]) -> Option<f32> {
    let mut names = vec![
        "Attr_Class_Name",
        "Attr_Task_Expect_Time",
        "Attr_Task_Wait_Mode",
        "Attr_Task_Wait_Time",
    ];
    names.extend_from_slice(extra);
    if node.name != class
        || !leaf_properties(node, &names)
        || text(node, "Attr_Class_Name")? != class
        || integer(node, "Attr_Task_Wait_Mode")? != 2
        || number(node, "Attr_Task_Wait_Time")? != 0.
    {
        return None;
    }
    number(node, "Attr_Task_Expect_Time")
}

fn zeroes(node: &Pal4Node, names: &[&str]) -> bool {
    names.iter().all(|name| number(node, name) == Some(0.))
}

fn integers_are(node: &Pal4Node, values: &[(&str, i32)]) -> bool {
    values
        .iter()
        .all(|(name, value)| integer(node, name) == Some(*value))
}

pub trait EffectTaskObjects {
    fn show(&mut self, object: usize);
    /// Apply native incremental rotation before subsequent task callbacks.
    fn rotate(&mut self, object: usize, delta: [f32; 3]);
    fn color(&self, object: usize) -> [u8; 4];
    fn set_color(&mut self, object: usize, color: [u8; 4]);
    fn world_frame(&self, object: usize) -> Mat44;
}

#[derive(Clone, Debug)]
pub struct EffectTrailSample {
    pub frame: Mat44,
    pub color: [u8; 4],
    pub(super) slot: usize,
    age: f32,
    alpha: u8,
}

#[derive(Clone, Debug)]
struct ColorPulse {
    color: [u8; 4],
    initial: f32,
    target: f32,
    value: f32,
    elapsed: f32,
    returning: bool,
}

impl ColorPulse {
    fn new(color: [u8; 4], alpha: u8, seed: &mut u32) -> Self {
        // The native rollback draws a duration even with the required zero bias.
        next_effect_rand(seed);
        let initial = color[3] as f32 * (1. / 255.);
        Self {
            color,
            initial,
            target: alpha as f32 * (1. / 255.),
            value: initial,
            elapsed: 0.,
            returning: false,
        }
    }

    fn advance(&mut self, delta: f32, duration: f32, seed: &mut u32) -> [u8; 4] {
        let step = delta.min(duration - self.elapsed);
        let (start, end) = if self.returning {
            (self.target, self.initial)
        } else {
            (self.initial, self.target)
        };
        let velocity = ((end as f64 - start as f64) / duration as f64) as f32;
        // The native alpha path stores after the multiply/add, not between them.
        self.value = (self.value as f64 + velocity as f64 * step as f64) as f32;
        self.elapsed += step;
        if self.elapsed >= duration {
            self.value = end;
            self.elapsed = 0.;
            if self.returning {
                next_effect_rand(seed);
            }
            self.returning = !self.returning;
        }
        self.color[3] = (self.value as f64 * 255. + 0.5) as f32 as u8;
        self.color
    }
}

#[derive(Clone, Debug)]
pub struct EffectTaskRuntime {
    plan: EffectTaskPlan,
    colors: Option<[ColorPulse; 2]>,
    trails: Vec<EffectTrailSample>,
    sample_clock: f32,
    stopped: bool,
}

impl EffectTaskRuntime {
    pub fn new(plan: EffectTaskPlan) -> Self {
        let trails = Vec::with_capacity(plan.trail.count);
        Self {
            plan,
            colors: None,
            trails,
            sample_clock: 0.,
            stopped: false,
        }
    }

    pub fn advance(
        &mut self,
        delta: f32,
        objects: &mut impl EffectTaskObjects,
        seed: &mut u32,
    ) -> bool {
        let rotation = self.plan.rotation.map(|velocity| velocity * delta);
        if self.stopped
            || !delta.is_finite()
            || delta < 0.
            || rotation.iter().any(|value| !value.is_finite())
        {
            return false;
        }
        let Some(colors) = &mut self.colors else {
            objects.show(0);
            objects.show(1);
            self.colors = Some(std::array::from_fn(|index| {
                ColorPulse::new(objects.color(index), self.plan.colors[index].alpha, seed)
            }));
            return true;
        };
        objects.rotate(0, rotation);
        objects.set_color(
            0,
            colors[0].advance(delta, self.plan.colors[0].duration, seed),
        );
        // Native samples once at strict interval expiry and discards overshoot.
        let clock = self.sample_clock as f64 + delta as f64;
        self.sample_clock = clock as f32;
        if clock > self.plan.trail.interval as f64 {
            self.sample_clock = 0.;
            let color = objects.color(0);
            let slot = if self.trails.len() == self.plan.trail.count {
                self.trails.pop().unwrap().slot
            } else {
                self.plan.trail.count - 1 - self.trails.len()
            };
            self.trails.insert(
                0,
                EffectTrailSample {
                    frame: objects.world_frame(0),
                    color,
                    slot,
                    age: 0.,
                    alpha: color[3],
                },
            );
        }
        for (index, sample) in self.trails.iter_mut().enumerate() {
            sample.age = (sample.age as f64 + delta as f64).min(self.plan.trail.life as f64) as f32;
            sample.color[3] = ((1. - index as f64 / self.plan.trail.count as f64)
                * (1. - sample.age as f64 / self.plan.trail.life as f64)
                * sample.alpha as f64) as u8;
        }
        objects.set_color(
            1,
            colors[1].advance(delta, self.plan.colors[1].duration, seed),
        );
        true
    }

    pub fn trails(&self) -> &[EffectTrailSample] {
        &self.trails
    }

    pub(super) fn started(&self) -> bool {
        self.colors.is_some()
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.trails.clear();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use fileformats::utils::Pal4NodePropertyValue;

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

    fn task_node(class: &str, duration: f32, mut extra: Vec<Pal4NodeProperty>) -> Pal4Node {
        extra.extend([
            string("Attr_Class_Name", class),
            float("Attr_Task_Expect_Time", duration),
            int("Attr_Task_Wait_Mode", 2),
            float("Attr_Task_Wait_Time", 0.),
        ]);
        node(class, extra, vec![])
    }

    fn color_task() -> Pal4Node {
        task_node(
            "ChangeColorTask",
            1.,
            vec![
                int("Attr_Inherit_Pre_Task", 0),
                int("Attr_Task_ChangeColor_Alpha", 1),
                int("Attr_Task_ChangeColor_End_Alpha", 50),
                int("Attr_Task_ChangeColor_End_Blue", 255),
                int("Attr_Task_ChangeColor_End_Green", 255),
                int("Attr_Task_ChangeColor_End_Red", 255),
                int("Attr_Task_ChangeColor_Rollback", 1),
                float("Attr_Task_ChangeColor_Time_Bias", 0.),
                int("Attr_Task_ChangeColor_Total", 0),
                float("Attr_Time_Interval", 0.),
                float("Attr_Time_Interval2", 0.),
            ],
        )
    }

    pub(crate) fn fixture() -> Pal4Node {
        let rotation = task_node(
            "RotateTask",
            -1.,
            vec![
                int("Attr_Add_Vel", 0),
                float("Attr_Add_Vel_x", 0.),
                float("Attr_Add_Vel_y", 0.),
                float("Attr_Add_Vel_z", 0.),
                int("Attr_Inherit_Pre_Task", 0),
                int("Attr_Task_Rotate_LockedLookAt", 0),
                int("Attr_Task_Rotate_Result", 0),
                int("Attr_Task_Rotate_Rollback", 0),
                float("Attr_Task_Rotate_Time_Bias", 0.),
                float("Attr_Task_Rotate_x", 0.),
                float("Attr_Task_Rotate_y", 0.),
                float("Attr_Task_Rotate_z", 200.),
                float("Attr_Time_Interval", 0.),
                float("Attr_Time_Interval2", 0.),
            ],
        );
        let trail = task_node(
            "RumpShahdowTask",
            -1.,
            vec![
                int("Attr_Task_RumpShadow_CheckChange", 0),
                float("Attr_Task_RumpShadow_Fps", 14.),
                float("Attr_Task_RumpShadow_Life", 0.5),
                int("Attr_Task_RumpShadow_MaxCount", 4),
            ],
        );
        let definitions = ["front", "back"].map(|label| {
            node(
                "StripObject",
                vec![
                    string("Attr_Label", label),
                    string("Attr_Class_Name", "StripObject"),
                    int("Attr_Strip_Vertex_Col_Red", 32),
                    int("Attr_Strip_Vertex_Col_Green", 64),
                    int("Attr_Strip_Vertex_Col_Blue", 96),
                    int("Attr_Strip_Vertex_Col_Alpha", 100),
                ],
                vec![],
            )
        });
        node(
            "Effect",
            vec![],
            vec![
                node(
                    "ObjectList",
                    vec![],
                    ["front", "back"]
                        .map(|label| node("Object", vec![string("ObjectId", label)], vec![]))
                        .into(),
                ),
                node(
                    "TaskList",
                    vec![],
                    [0, 0, 0, 0, 1, 1]
                        .map(|index| node("TASK", vec![int("TaskId", index)], vec![]))
                        .into(),
                ),
                node(
                    "TaskParamList",
                    vec![],
                    vec![
                        task_node("ShowobjTask", 0., vec![]),
                        rotation,
                        color_task(),
                        trail,
                        task_node("ShowobjTask", 0., vec![]),
                        color_task(),
                    ],
                ),
                node(
                    "OxnList",
                    vec![],
                    std::iter::once(node(
                        "ClumpObject",
                        vec![string("Attr_Label", "unused")],
                        vec![],
                    ))
                    .chain(definitions)
                    .collect(),
                ),
                node("TargetList", vec![], vec![]),
            ],
        )
    }

    fn set_property(node: &mut Pal4Node, replacement: Pal4NodeProperty) {
        let property = node
            .properties
            .iter_mut()
            .find(|property| property.name().data() == replacement.name().data())
            .unwrap();
        *property = replacement;
    }

    struct Objects {
        colors: [[u8; 4]; 2],
        shown: [bool; 2],
        rotation: [f32; 3],
        frame: Mat44,
        events: Vec<&'static str>,
    }

    impl Objects {
        fn new(plan: &EffectTaskPlan) -> Self {
            Self {
                colors: std::array::from_fn(|index| plan.objects[index].initial_color),
                shown: [false; 2],
                rotation: [0.; 3],
                frame: Mat44::new_identity(),
                events: Vec::new(),
            }
        }
    }

    impl EffectTaskObjects for Objects {
        fn show(&mut self, object: usize) {
            self.shown[object] = true;
        }

        fn rotate(&mut self, object: usize, delta: [f32; 3]) {
            assert_eq!(object, 0);
            self.events.push("rotate");
            for (value, delta) in self.rotation.iter_mut().zip(delta) {
                *value += delta;
            }
        }

        fn color(&self, object: usize) -> [u8; 4] {
            self.colors[object]
        }

        fn set_color(&mut self, object: usize, color: [u8; 4]) {
            self.events
                .push(if object == 0 { "color0" } else { "color1" });
            self.colors[object] = color;
        }

        fn world_frame(&self, object: usize) -> Mat44 {
            assert_eq!(object, 0);
            assert_eq!(self.events.last(), Some(&"color0"));
            self.frame
        }
    }

    #[test]
    fn selected_labels_and_parallel_task_bindings_are_not_definition_indices() {
        let mut root = fixture();
        root.children[3].children.swap(1, 2);
        let plan = EffectTaskPlan::from_root(&root).unwrap();
        assert_eq!(plan.objects[0].label, "front");
        assert_eq!(plan.objects[0].definition_index, 2);
        assert_eq!(plan.objects[1].label, "back");
        assert_eq!(plan.objects[1].definition_index, 1);
        let mut objects = Objects::new(&plan);
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        assert!(runtime.advance(0.25, &mut objects, &mut seed));
        assert_eq!(objects.shown, [true; 2]);
        assert_eq!(objects.rotation, [0.; 3]);
        assert_eq!(objects.colors[0], [32, 64, 96, 100]);
        assert!(runtime.trails().is_empty());
        assert!(runtime.advance(0.25, &mut objects, &mut seed));
        assert_eq!(objects.events, ["rotate", "color0", "color1"]);
        assert_eq!(objects.rotation, [0., 0., 50.]);
        assert_eq!(objects.colors, [[32, 64, 96, 88]; 2]);
        assert_eq!(runtime.trails()[0].color, [32, 64, 96, 44]);
    }

    #[test]
    fn alpha_pulses_capture_current_color_keep_rgb_and_discard_leg_overshoot() {
        let mut plan = EffectTaskPlan::from_root(&fixture()).unwrap();
        plan.colors[1].duration = 2.;
        let mut objects = Objects::new(&plan);
        objects.colors[0] = [12, 34, 56, 150];
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        runtime.advance(0., &mut objects, &mut seed);
        for expected in [125, 100, 75, 50, 75, 100, 125, 150] {
            runtime.advance(0.25, &mut objects, &mut seed);
            assert_eq!(objects.colors[0], [12, 34, 56, expected]);
        }
        assert_eq!(objects.colors[1], [32, 64, 96, 50]);
        runtime.advance(1.75, &mut objects, &mut seed);
        assert_eq!(objects.colors[0], [12, 34, 56, 50]);
        runtime.advance(0.25, &mut objects, &mut seed);
        assert_eq!(objects.colors[0], [12, 34, 56, 75]);
        assert!(runtime.trails().iter().all(|sample| sample.color[3] <= 150));
    }

    #[test]
    fn alpha_multiply_add_is_not_rounded_before_the_native_float_store() {
        let mut plan = EffectTaskPlan::from_root(&fixture()).unwrap();
        plan.colors[0].alpha = 115;
        let mut objects = Objects::new(&plan);
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        runtime.advance(0., &mut objects, &mut seed);
        for _ in 0..6 {
            runtime.advance(1. / 60., &mut objects, &mut seed);
        }
        assert_eq!(objects.colors[0], [32, 64, 96, 102]);
    }

    #[test]
    fn trail_sampling_is_strict_bounded_world_space_and_ages_the_new_sample() {
        let plan = EffectTaskPlan::from_root(&fixture()).unwrap();
        let interval = plan.trail.interval;
        let mut objects = Objects::new(&plan);
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        runtime.advance(0., &mut objects, &mut seed);
        runtime.advance(interval, &mut objects, &mut seed);
        assert!(runtime.trails().is_empty(), "equality does not sample");
        objects.frame[0][3] = 123.;
        runtime.advance(0.001, &mut objects, &mut seed);
        assert_eq!(runtime.trails().len(), 1);
        assert_eq!(runtime.trails()[0].frame[0][3], 123.);
        assert!(runtime.trails()[0].color[3] < objects.colors[0][3]);
        objects.frame[0][3] = 456.;
        runtime.advance(interval, &mut objects, &mut seed);
        assert_eq!(runtime.trails().len(), 1, "sampling drops remainder");
        assert_eq!(runtime.trails()[0].frame[0][3], 123.);
        for _ in 0..7 {
            runtime.advance(0.1, &mut objects, &mut seed);
        }
        assert_eq!(runtime.trails().len(), 4);
        assert_eq!(runtime.trails()[0].frame[0][3], 456.);
        let newest = &runtime.trails()[0];
        let oldest = &runtime.trails()[3];
        assert_eq!(newest.color[3], (0.8 * newest.alpha as f64) as u8);
        let expected =
            ((1. - 3. / 4.) * (1. - oldest.age as f64 / 0.5) * oldest.alpha as f64) as u8;
        assert_eq!(oldest.color[3], expected);
        runtime.advance(10., &mut objects, &mut seed);
        assert_eq!(
            runtime.trails().len(),
            4,
            "one sample, not catch-up emissions"
        );
        assert!(runtime.trails().iter().all(|sample| sample.color[3] == 0));
    }

    #[test]
    fn invalid_steps_are_atomic_and_task_stop_clears_trails_without_hiding_sources() {
        let plan = EffectTaskPlan::from_root(&fixture()).unwrap();
        let mut objects = Objects::new(&plan);
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        runtime.advance(0., &mut objects, &mut seed);
        runtime.advance(0.25, &mut objects, &mut seed);
        let state = format!("{runtime:?}");
        let colors = objects.colors;
        let rotation = objects.rotation;
        let events = objects.events.clone();
        for delta in [-1., f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(!runtime.advance(delta, &mut objects, &mut seed));
            assert_eq!(format!("{runtime:?}"), state);
            assert_eq!(objects.colors, colors);
            assert_eq!(objects.rotation, rotation);
            assert_eq!(objects.events, events);
        }
        runtime.stop();
        runtime.stop();
        assert!(runtime.trails().is_empty());
        assert!(!runtime.advance(1., &mut objects, &mut seed));
        assert_eq!(objects.shown, [true; 2]);
        assert_eq!(objects.colors, colors);
        assert_eq!(objects.rotation, rotation);
    }

    #[test]
    fn unsupported_or_ambiguous_task_graphs_are_rejected_instead_of_projected() {
        for case in 0..12 {
            let mut root = fixture();
            match case {
                0 => set_property(&mut root.children[1].children[1], int("TaskId", 1)),
                1 => set_property(
                    &mut root.children[0].children[1],
                    string("ObjectId", "front"),
                ),
                2 => set_property(
                    &mut root.children[3].children[0],
                    string("Attr_Label", "front"),
                ),
                3 => root.children[2].children[2]
                    .properties
                    .push(int("Attr_Task_ChangeColor_Rollback", 1)),
                4 => set_property(
                    &mut root.children[2].children[2],
                    float("Attr_Task_Expect_Time", f32::NAN),
                ),
                5 => set_property(
                    &mut root.children[2].children[2],
                    int("Attr_Task_ChangeColor_Alpha", 0),
                ),
                6 => set_property(&mut root.children[2].children[1], int("Attr_Add_Vel", 1)),
                7 => set_property(
                    &mut root.children[2].children[3],
                    float("Attr_Task_RumpShadow_Fps", 0.),
                ),
                8 => set_property(
                    &mut root.children[2].children[3],
                    int("Attr_Task_RumpShadow_CheckChange", 1),
                ),
                9 => set_property(
                    &mut root.children[2].children[0],
                    float("Attr_Task_Wait_Time", 0.1),
                ),
                10 => root.children[2].children[1]
                    .properties
                    .push(int("unknown", 1)),
                _ => root.children[3].children[0]
                    .properties
                    .push(string("Attr_Label", "front")),
            }
            assert!(EffectTaskPlan::from_root(&root).is_none(), "case {case}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets through PAL4_ASSET_ROOT"]
    fn original_h168_tasks_bind_selected_strips_and_execute_the_complete_task_subset() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let bytes = std::fs::read(
            root.join("gamedata")
                .join("effect")
                .join("Effect")
                .join("script")
                .join("H_168.eft"),
        )
        .unwrap();
        let effect = fileformats::pal4::eft::EftFile::read(&bytes).unwrap();
        let plan = EffectTaskPlan::from_root(&effect.root).unwrap();
        assert_eq!(plan.objects[0].label, "tdt");
        assert_eq!(plan.objects[1].label, "tdt2");
        assert_eq!(plan.objects[0].definition_index, 1);
        assert_eq!(plan.objects[1].definition_index, 2);
        assert_eq!(plan.rotation, [0., 0., 200.]);
        assert_eq!(plan.trail.interval, 1. / 14.);
        assert_eq!(plan.trail.life, 0.5);
        assert_eq!(plan.trail.count, 4);
        let mut objects = Objects::new(&plan);
        let rgb = objects.colors.map(|color| [color[0], color[1], color[2]]);
        let mut runtime = EffectTaskRuntime::new(plan);
        let mut seed = 1;
        runtime.advance(0., &mut objects, &mut seed);
        for tick in 1..=8 {
            runtime.advance(0.25, &mut objects, &mut seed);
            for (index, color) in objects.colors.iter().enumerate() {
                assert_eq!(&color[..3], rgb[index]);
            }
            if tick == 4 {
                assert_eq!(objects.colors.map(|color| color[3]), [50; 2]);
            }
        }
        assert_eq!(objects.colors.map(|color| color[3]), [100; 2]);
        assert_eq!(objects.rotation, [0., 0., 400.]);
        assert_eq!(runtime.trails().len(), 4);
        runtime.stop();
        assert!(runtime.trails().is_empty());
        assert_eq!(objects.shown, [true; 2]);
    }
}
