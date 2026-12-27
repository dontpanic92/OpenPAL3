use std::{collections::HashSet, ffi::c_void};

use agent_server::protocol::{ActorPose, PoseNode};
use crosscom::ComRc;
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt},
    components::mesh::skinned_mesh::ArmatureComponent,
};

pub(super) fn capture_actor(
    kind: &str,
    id: i32,
    model_id: Option<i32>,
    animation_id: Option<i32>,
    entity: &ComRc<IEntity>,
) -> ActorPose {
    let armature = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|c| c.query_interface::<IArmatureComponent>());
    let armature = armature.as_ref().map(|a| a.inner::<ArmatureComponent>());
    let bones = armature.map_or_else(Vec::new, ArmatureComponent::bones);
    // Keep palette order and socket children without walking the same bone branches twice.
    let bone_ids = bones.iter().map(ComRc::ptr_value).collect();
    ActorPose {
        kind: kind.into(),
        id,
        model_id,
        animation_id,
        animation_state: armature.map(|a| format!("{:?}", a.animation_state())),
        animation_tick: armature.map(ArmatureComponent::animation_tick),
        root: capture_node(entity, &bone_ids),
        bones: bones.iter().map(|b| capture_node(b, &bone_ids)).collect(),
    }
}

fn capture_node(entity: &ComRc<IEntity>, bone_ids: &HashSet<*const c_void>) -> PoseNode {
    let transform = entity.world_transform();
    PoseNode {
        name: entity.name(),
        visible: entity.visible(),
        enabled: entity.enabled(),
        world: std::array::from_fn(|i| transform.matrix()[i]),
        children: entity
            .children()
            .iter()
            .filter(|child| !bone_ids.contains(&child.ptr_value()))
            .map(|child| capture_node(child, bone_ids))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{
        comdef::IComponent,
        math::{Transform, Vec3},
        scene::CoreEntity,
    };

    #[test]
    fn actor_pose_includes_attachment_under_detached_socket() {
        let actor = CoreEntity::create("actor".into(), true);
        let socket = CoreEntity::create("socket".into(), true);
        let effect = CoreEntity::create("effect".into(), true);
        socket.attach(effect.clone());
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(3.0, 0.0, 0.0));
        effect
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(2.0, 0.0, 0.0));
        let armature = ArmatureComponent::new(actor.clone(), socket.clone(), vec![socket.clone()]);
        actor.add_component(
            IArmatureComponent::uuid(),
            ComRc::<IArmatureComponent>::from_object(armature)
                .query_interface::<IComponent>()
                .unwrap(),
        );
        socket.update_world_transform(&Transform::new());

        let snapshot = capture_actor("npc", 4, Some(20), Some(1), &actor);
        assert_eq!((snapshot.id, snapshot.model_id), (4, Some(20)));
        assert!(snapshot.root.children.is_empty());
        assert_eq!(snapshot.bones[0].name, "socket");
        let attachment = &snapshot.bones[0].children[0];
        assert_eq!(attachment.name, "effect");
        let mut expected = Transform::new();
        expected.set_position(&Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(
            attachment.world,
            std::array::from_fn(|i| expected.matrix()[i])
        );
        assert_eq!(snapshot.animation_tick, Some(0.0));
    }
}
