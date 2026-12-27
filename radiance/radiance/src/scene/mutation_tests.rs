use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::raw::c_long;
use std::rc::Rc;

use crosscom::{ComInterface, ComRc, IUnknown, IUnknownVirtualTable};

use super::{ComponentBag, MutationQueue};
use crate::comdef::{IComponent, IComponentVirtualTable};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Loading(&'static str),
    Updating(&'static str),
    Unloading(&'static str),
}

#[derive(Default)]
struct ComponentHooks {
    on_loading: Option<Box<dyn FnMut()>>,
    on_updating: Option<Box<dyn FnMut(f32)>>,
    on_unloading: Option<Box<dyn FnMut()>>,
}

struct RecordingState {
    name: &'static str,
    events: Rc<RefCell<Vec<Event>>>,
    hooks: RefCell<ComponentHooks>,
}

#[repr(C)]
struct RecordingComponent {
    vtable: *const IComponentVirtualTable,
    refcount: Cell<u32>,
    state: Rc<RecordingState>,
}

#[repr(C)]
struct StubComponentVtbl {
    iunk: IUnknownVirtualTable,
    on_loading: unsafe extern "system" fn(this: *const *const c_void),
    on_updating:
        unsafe extern "system" fn(this: *const *const c_void, delta_sec: std::os::raw::c_float),
    on_unloading: unsafe extern "system" fn(this: *const *const c_void),
}

unsafe extern "system" fn component_qi(
    this: *const c_void,
    guid: Uuid,
    retval: &mut *const *const c_void,
) -> c_long {
    unsafe {
        let bytes = *guid.as_bytes();
        if bytes == IUnknown::INTERFACE_ID || bytes == IComponent::INTERFACE_ID {
            *retval = this as *const *const c_void;
            component_addref(*retval);
            0
        } else {
            *retval = std::ptr::null();
            -1
        }
    }
}

unsafe extern "system" fn component_addref(this: *const *const c_void) -> c_long {
    unsafe {
        let component = &*(this as *const RecordingComponent);
        let prev = component.refcount.get();
        component.refcount.set(prev + 1);
        (prev + 1) as c_long
    }
}

unsafe extern "system" fn component_release(this: *const *const c_void) -> c_long {
    unsafe {
        let component = &*(this as *const RecordingComponent);
        let prev = component.refcount.get();
        component.refcount.set(prev - 1);
        if prev == 1 {
            drop(Box::from_raw(this as *mut RecordingComponent));
        }
        (prev - 1) as c_long
    }
}

unsafe extern "system" fn component_on_loading(this: *const *const c_void) {
    unsafe {
        let component = &*(this as *const RecordingComponent);
        component
            .state
            .events
            .borrow_mut()
            .push(Event::Loading(component.state.name));
        if let Some(hook) = component.state.hooks.borrow_mut().on_loading.as_mut() {
            hook();
        }
    }
}

unsafe extern "system" fn component_on_updating(this: *const *const c_void, delta_sec: f32) {
    unsafe {
        let component = &*(this as *const RecordingComponent);
        component
            .state
            .events
            .borrow_mut()
            .push(Event::Updating(component.state.name));
        if let Some(hook) = component.state.hooks.borrow_mut().on_updating.as_mut() {
            hook(delta_sec);
        }
    }
}

unsafe extern "system" fn component_on_unloading(this: *const *const c_void) {
    unsafe {
        let component = &*(this as *const RecordingComponent);
        component
            .state
            .events
            .borrow_mut()
            .push(Event::Unloading(component.state.name));
        if let Some(hook) = component.state.hooks.borrow_mut().on_unloading.as_mut() {
            hook();
        }
    }
}

static RECORDING_COMPONENT_VTBL: StubComponentVtbl = StubComponentVtbl {
    iunk: IUnknownVirtualTable {
        query_interface: component_qi,
        add_ref: component_addref,
        release: component_release,
    },
    on_loading: component_on_loading,
    on_updating: component_on_updating,
    on_unloading: component_on_unloading,
};

fn make_recording_component(
    name: &'static str,
    events: Rc<RefCell<Vec<Event>>>,
) -> ComRc<IComponent> {
    make_recording_component_with_hooks(name, events, ComponentHooks::default())
}

fn make_recording_component_with_hooks(
    name: &'static str,
    events: Rc<RefCell<Vec<Event>>>,
    hooks: ComponentHooks,
) -> ComRc<IComponent> {
    let component = Box::new(RecordingComponent {
        vtable: &RECORDING_COMPONENT_VTBL as *const StubComponentVtbl
            as *const IComponentVirtualTable,
        refcount: Cell::new(1),
        state: Rc::new(RecordingState {
            name,
            events,
            hooks: RefCell::new(hooks),
        }),
    });
    let raw = Box::into_raw(component);
    unsafe { ComRc::<IComponent>::from_raw_pointer(raw as *const *const c_void) }
}

fn test_uuid(tag: u8) -> Uuid {
    let mut bytes = [0; 16];
    bytes[15] = tag;
    Uuid::from_bytes(bytes)
}

fn snapshot(events: &Rc<RefCell<Vec<Event>>>) -> Vec<Event> {
    events.borrow().clone()
}

#[test]
fn deferred_child_replacement_keeps_order_and_swaps_lifecycle_once() {
    use crate::{comdef::IEntityExt, scene::CoreEntity};

    let parent = CoreEntity::create("parent".into(), true);
    let sibling = CoreEntity::create("same".into(), true);
    let old = CoreEntity::create("same".into(), true);
    let new = CoreEntity::create("same".into(), true);
    let events = Rc::new(RefCell::new(Vec::new()));
    old.add_component(
        test_uuid(1),
        make_recording_component("old", events.clone()),
    );
    new.add_component(
        test_uuid(1),
        make_recording_component("new", events.clone()),
    );
    parent.attach(sibling.clone());
    parent.attach(old.clone());
    #[cfg(vulkan)]
    let (scene, original_roster) = {
        use crate::{rendering::RenderingComponent, scene::CoreScene};

        for entity in [&old, &new] {
            entity.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        }
        let scene = CoreScene::new();
        crate::comdef::ISceneImpl::add_entity(&scene, parent.clone());
        let roster = scene.visible_render_roster();
        (scene, roster)
    };
    let parent_copy = parent.clone();
    let old_copy = old.clone();
    let new_copy = new.clone();
    parent.add_component(
        test_uuid(2),
        make_recording_component_with_hooks(
            "parent",
            events.clone(),
            ComponentHooks {
                on_updating: Some(Box::new(move |_| {
                    parent_copy
                        .inner::<CoreEntity>()
                        .replace_child(&old_copy, new_copy.clone());
                    assert_eq!(parent_copy.children()[1].ptr_value(), old_copy.ptr_value());
                })),
                ..Default::default()
            },
        ),
    );
    parent.load();
    events.borrow_mut().clear();
    parent.inner::<CoreEntity>().update_fast(0.);
    assert_eq!(
        snapshot(&events),
        vec![
            Event::Updating("old"),
            Event::Updating("parent"),
            Event::Unloading("old"),
            Event::Loading("new"),
        ]
    );
    assert_eq!(parent.children()[0].ptr_value(), sibling.ptr_value());
    assert_eq!(parent.children()[1].ptr_value(), new.ptr_value());
    #[cfg(vulkan)]
    {
        let updated = scene.visible_render_roster();
        assert_eq!(original_roster.entries.len(), 1);
        assert_eq!(updated.entries.len(), 1);
        assert_eq!(original_roster.entries[0].1.ptr_value(), old.ptr_value());
        assert_eq!(updated.entries[0].0, 2);
        assert_eq!(updated.entries[0].1.ptr_value(), new.ptr_value());
    }
    parent.remove_component(test_uuid(2));
    parent.unload();
}

#[test]
fn detached_bone_dispatch_keeps_child_order_and_honors_removal() {
    use crate::{comdef::IHAnimBoneComponent, scene::CoreEntity};

    for remove_bone in [false, true] {
        let parent = CoreEntity::create("bone".into(), false);
        let child = CoreEntity::create("child".into(), false);
        let events = Rc::new(RefCell::new(Vec::new()));
        let bone_id = IHAnimBoneComponent::uuid();
        parent.add_component(bone_id, make_recording_component("bone", events.clone()));
        let parent_copy = parent.clone();
        child.add_component(
            test_uuid(1),
            make_recording_component_with_hooks(
                "child",
                events.clone(),
                ComponentHooks {
                    on_updating: Some(Box::new(move |_| {
                        if remove_bone {
                            parent_copy.remove_component(bone_id);
                        }
                    })),
                    ..Default::default()
                },
            ),
        );
        parent.attach(child.clone());
        parent.inner::<CoreEntity>().update_detached_bones(0.1);
        let mut expected = vec![Event::Updating("child")];
        if !remove_bone {
            expected.push(Event::Updating("bone"));
        }
        assert_eq!(snapshot(&events), expected);
        child.remove_component(test_uuid(1));
    }
}

#[test]
fn capture_clock_steps_once_and_still_publishes_paused_edits() {
    use crate::{
        math::Vec3,
        scene::{CoreEntity, CoreScene, IEntityExt, SceneCaptureClock},
    };
    use std::time::Duration;

    let scene = CoreScene::create();
    let core = scene.inner::<CoreScene>();
    let entity = CoreEntity::create("sample".into(), true);
    let ticks = Rc::new(RefCell::new(Vec::new()));
    let record = |label| {
        let ticks = ticks.clone();
        make_recording_component_with_hooks(
            label,
            Rc::new(RefCell::new(Vec::new())),
            ComponentHooks {
                on_updating: Some(Box::new(move |dt| ticks.borrow_mut().push((label, dt)))),
                ..Default::default()
            },
        )
    };
    entity.add_component(test_uuid(1), record("entity"));
    scene.add_component(test_uuid(2), record("scene"));
    scene.add_entity(entity.clone());

    let elapsed = Duration::from_millis(20);
    core.set_capture_clock(Some(SceneCaptureClock {
        step: Some(0.02),
        elapsed,
    }));
    scene.update(0.1);
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(4.0, 0.0, 0.0));
    scene.update(0.1);
    assert_eq!(*ticks.borrow(), [("entity", 0.02), ("scene", 0.02)]);
    assert_eq!(entity.world_transform().position().x, 4.0);
    assert_eq!(core.capture_elapsed(), Some(elapsed));

    core.set_capture_clock(None);
    scene.update(0.1);
    assert_eq!(&ticks.borrow()[2..], &[("entity", 0.1), ("scene", 0.1)]);
    assert_eq!(core.capture_elapsed(), None);
}

#[test]
fn iter_guard_increments_and_decrements_depth_atomically() {
    let queue = MutationQueue::<()>::new();
    assert_eq!(queue.depth.get(), 0);
    assert!(!queue.is_iterating());

    let outer = queue.iter_guard();
    assert_eq!(queue.depth.get(), 1);
    assert!(queue.is_iterating());

    {
        let inner = queue.iter_guard();
        assert_eq!(queue.depth.get(), 2);
        assert!(queue.is_iterating());
        drop(inner);
    }

    assert_eq!(queue.depth.get(), 1);
    assert!(queue.is_iterating());
    drop(outer);

    assert_eq!(queue.depth.get(), 0);
    assert!(!queue.is_iterating());
}

#[test]
fn mutation_queue_drain_reaches_fixed_point_when_apply_requeues() {
    let queue = MutationQueue::new();
    let applied = Rc::new(RefCell::new(Vec::new()));
    queue.enqueue(1);

    queue.drain(|change| {
        applied.borrow_mut().push(change);
        if change == 1 {
            queue.enqueue(2);
            queue.enqueue(3);
        }
    });

    assert_eq!(*applied.borrow(), vec![1, 2, 3]);
}

#[test]
fn mutation_queue_drain_empty_is_noop() {
    let queue = MutationQueue::<i32>::new();
    let calls = Cell::new(0);

    queue.drain(|_| calls.set(calls.get() + 1));

    assert_eq!(calls.get(), 0);
}

#[test]
fn component_bag_dispatch_each_skips_pending_removal() {
    let bag = ComponentBag::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    bag.insert(
        test_uuid(1),
        make_recording_component("keep", events.clone()),
        true,
    );
    bag.insert(
        test_uuid(2),
        make_recording_component("skip", events.clone()),
        true,
    );
    bag.mark_pending_removal(test_uuid(2));

    bag.dispatch_each(|_, component| component.on_updating(0.0));

    assert_eq!(snapshot(&events), vec![Event::Updating("keep")]);
}

#[test]
fn descendant_skin_update_reads_the_same_pose_as_the_socket() {
    use crate::comdef::{IArmatureComponent, IEntityExt, IHAnimBoneComponent};
    use crate::components::mesh::skinned_mesh::{
        AnimKeyFrame, ArmatureComponent, HAnimBoneComponent, IArmatureComponentExt,
    };
    use crate::math::{Mat44, Quaternion, Transform, Vec3};
    use crate::scene::{CoreEntity, CoreScene, SceneCaptureClock};
    use std::time::Duration;

    let actor = CoreEntity::create("actor".into(), true);
    let bone = CoreEntity::create("bone".into(), false);
    let socket = CoreEntity::create("socket".into(), true);
    let body = CoreEntity::create("skin".into(), true);
    actor.attach(socket.clone());
    actor.attach(body.clone());
    bone.add_component(
        IHAnimBoneComponent::uuid(),
        ComRc::<IComponent>::from_object(HAnimBoneComponent::new(bone.clone(), 1)),
    );
    let armature = ComRc::<IArmatureComponent>::from_object(ArmatureComponent::new(
        actor.clone(),
        bone.clone(),
        vec![bone.clone()],
    ));
    armature.set_frame_mirrors(vec![(bone.clone(), socket.clone())]);
    armature.set_animation(
        vec![vec![
            AnimKeyFrame {
                rotation: Quaternion::new(0., 0., 0., 1.),
                position: Vec3::new(0., 0., 0.),
                timestamp: 0.,
            },
            AnimKeyFrame {
                rotation: Quaternion::new(0., 0., 1., 0.),
                position: Vec3::new(8., 0., 0.),
                timestamp: 1.,
            },
        ]],
        vec![],
    );
    actor.add_component(
        IArmatureComponent::uuid(),
        armature.query_interface::<IComponent>().unwrap(),
    );

    let sampled = Rc::new(RefCell::new(None));
    body.add_component(
        test_uuid(1),
        make_recording_component_with_hooks(
            "read bone pose as skinning would",
            Rc::new(RefCell::new(vec![])),
            ComponentHooks {
                on_updating: Some(Box::new({
                    let sampled = sampled.clone();
                    move |_| {
                        sampled.replace(Some(*bone.world_transform().matrix()));
                    }
                })),
                ..Default::default()
            },
        ),
    );

    actor.update(0.5);
    actor.update_world_transform(&Transform::new());
    let pose = sampled.borrow().unwrap();
    assert!((pose[0][3] - 4.0).abs() < 1e-5);
    assert!((pose[1][0].abs() - 1.0).abs() < 1e-5);
    assert_eq!(pose.floats(), socket.world_transform().matrix().floats());

    armature
        .inner::<ArmatureComponent>()
        .bind_playback_rate(Rc::new(Cell::new(0.25)));
    actor.load();
    actor
        .inner::<CoreEntity>()
        .publish_animation_before_scene(0.5);
    assert!((socket.world_transform().position().x - 5.0).abs() < 1e-5);
    actor.update(0.5);
    actor.update_world_transform(&Transform::new());
    let pose = sampled.borrow().unwrap();
    assert!((pose[0][3] - 5.0).abs() < 1e-5);
    assert_eq!(pose.floats(), socket.world_transform().matrix().floats());

    actor.update(0.5);
    assert!((sampled.borrow().unwrap()[0][3] - 6.0).abs() < 1e-5);

    let scene = CoreScene::create();
    scene.add_entity(actor);
    let core = scene.inner::<CoreScene>();
    core.set_capture_clock(Some(SceneCaptureClock {
        step: None,
        elapsed: Duration::ZERO,
    }));
    scene.update(0.5);
    let paused_socket = *socket.world_transform().matrix();
    assert_eq!(paused_socket.floats(), sampled.borrow().unwrap().floats());

    let attachment = CoreEntity::create("attachment".into(), true);
    let mut local = Mat44::new_identity();
    local[1][3] = 2.0;
    attachment.transform().borrow_mut().set_matrix(local);
    socket.attach(attachment.clone());
    scene.update(0.5);
    assert_eq!(
        socket.world_transform().matrix().floats(),
        paused_socket.floats()
    );
    assert_eq!(
        attachment.world_transform().matrix().floats(),
        Mat44::multiplied(&paused_socket, &local).floats()
    );

    core.set_capture_clock(Some(SceneCaptureClock {
        step: Some(0.5),
        elapsed: Duration::from_millis(500),
    }));
    scene.update(0.01);
    let stepped_socket = *socket.world_transform().matrix();
    assert!((stepped_socket[0][3] - 7.0).abs() < 1e-5);
    assert_eq!(sampled.borrow().unwrap().floats(), stepped_socket.floats());
    let stepped_attachment = Mat44::multiplied(&stepped_socket, &local);
    assert_eq!(
        attachment.world_transform().matrix().floats(),
        stepped_attachment.floats()
    );
    scene.update(0.2);
    assert_eq!(
        attachment.world_transform().matrix().floats(),
        stepped_attachment.floats()
    );
}

#[test]
fn component_bag_load_all_fires_on_loading_once_per_unloaded_entry() {
    let bag = ComponentBag::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let first = test_uuid(1);
    let second = test_uuid(2);
    bag.insert(
        first,
        make_recording_component("first", events.clone()),
        false,
    );
    bag.insert(
        second,
        make_recording_component("second", events.clone()),
        false,
    );

    bag.load_all();

    assert_eq!(
        snapshot(&events),
        vec![Event::Loading("first"), Event::Loading("second")]
    );
    {
        let components = bag.components.borrow();
        assert!(components.get(&first).unwrap().loaded);
        assert!(components.get(&second).unwrap().loaded);
    }

    bag.load_all();

    assert_eq!(
        snapshot(&events),
        vec![Event::Loading("first"), Event::Loading("second")]
    );
}

#[test]
fn component_bag_drain_loaded_for_unload_returns_only_loaded_entries() {
    let bag = ComponentBag::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    bag.insert(
        test_uuid(1),
        make_recording_component("loaded", events.clone()),
        true,
    );
    bag.insert(
        test_uuid(2),
        make_recording_component("unloaded", events.clone()),
        false,
    );

    let unloading = bag.drain_loaded_for_unload();

    assert_eq!(unloading.len(), 1);
    assert_eq!(bag.len(), 0);
    unloading[0].on_unloading();
    assert_eq!(snapshot(&events), vec![Event::Unloading("loaded")]);
}

#[test]
fn component_bag_insert_overwrites_silently_no_on_unloading() {
    let bag = ComponentBag::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let uuid = test_uuid(1);
    bag.insert(uuid, make_recording_component("a", events.clone()), true);
    bag.insert(uuid, make_recording_component("b", events.clone()), true);

    let component = bag
        .get(uuid)
        .expect("component should exist after overwrite");
    component.on_unloading();

    assert_eq!(snapshot(&events), vec![Event::Unloading("b")]);
}

#[test]
fn component_bag_mark_pending_removal_returns_was_loaded_and_clears_loaded_flag() {
    let bag = ComponentBag::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let uuid = test_uuid(1);
    bag.insert(uuid, make_recording_component("marked", events), true);

    let (_component, was_loaded) = bag
        .mark_pending_removal(uuid)
        .expect("first mark_pending_removal should succeed");

    assert!(was_loaded);
    assert!(bag.mark_pending_removal(uuid).is_none());
    assert!(bag.get(uuid).is_none());
    assert_eq!(bag.len(), 1);
    let components = bag.components.borrow();
    let entry = components.get(&uuid).expect("entry should remain present");
    assert!(!entry.loaded);
    assert!(entry.pending_removal);
}
