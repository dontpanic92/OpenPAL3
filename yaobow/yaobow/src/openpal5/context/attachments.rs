use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Transform, Vec3},
    scene::CoreEntity,
};
use shared::openpal5::asset_loader::WeaponMount;

use super::{Pal5ScriptContext, point_light::socket_anchor};

const FIELD_WEAPON_NAMES: [&str; 2] = ["pal5-field-weapon-1", "pal5-field-weapon-2"];

impl Pal5ScriptContext {
    pub fn player_set_weapon(&mut self, item_id: f64, role_id: f64) {
        let (item_id, role_id) = (item_id as i32, role_id as i32);
        if self.asset_loader.weapon_models(item_id).is_none() {
            return;
        }
        self.player_weapons.insert(role_id, item_id);
        if let Some(player) = self.players.get(&role_id) {
            self.refresh_field_weapons(role_id, player);
        }
    }

    pub fn player_weapon_models(&self, role_id: i32) -> [u32; 2] {
        self.player_weapons
            .get(&role_id)
            .and_then(|&id| self.asset_loader.weapon_models(id))
            .unwrap_or_default()
    }

    pub(super) fn refresh_field_weapons(&self, role_id: i32, player: &ComRc<IEntity>) {
        for ((name, model), mount) in FIELD_WEAPON_NAMES
            .into_iter()
            .zip(self.player_weapon_models(role_id))
            .zip(self.asset_loader.field_weapon_mounts(role_id))
        {
            if let Some(mount) = mount {
                let anchor = socket_anchor(player, mount.socket);
                anchor.inner::<CoreEntity>().detach_first(name);
                self.attach_model(&anchor, name, model, mount_offset(mount));
            }
        }
    }

    pub fn npc_add_ref_item(&mut self, handle: f64, socket: f64, model: f64) {
        if let Some(npc) = self.npcs.get(&(handle as i32)) {
            let socket = socket as i32 as u8;
            let anchor = socket_anchor(&npc.entity, socket);
            let name = format!("pal5-npc-ref-item-{socket}");
            self.attach_model(&anchor, &name, model as u32, Transform::new());
        }
    }

    pub fn npc_remove_ref_item(&mut self, handle: f64, socket: f64) {
        if let Some(npc) = self.npcs.get(&(handle as i32)) {
            let socket = socket as i32 as u8;
            socket_anchor(&npc.entity, socket)
                .inner::<CoreEntity>()
                .detach_first(&format!("pal5-npc-ref-item-{socket}"));
        }
    }

    fn attach_model(&self, anchor: &ComRc<IEntity>, name: &str, model: u32, offset: Transform) {
        if model == 0 {
            return;
        }
        match self.asset_loader.load_attachment_model(model) {
            Ok(entity) => attach_at_socket(anchor, name, offset, entity),
            Err(err) => log::warn!("PAL5: attachment model {model}: {err}"),
        }
    }
}

fn attach_at_socket(anchor: &ComRc<IEntity>, name: &str, offset: Transform, model: ComRc<IEntity>) {
    let node = CoreEntity::create(name.into(), true);
    *node.transform().borrow_mut() = offset;
    node.attach(model);
    anchor.attach(node);
}

fn mount_offset(mount: WeaponMount) -> Transform {
    let [x, y, z] = mount.rotation.map(f32::to_radians);
    let [tx, ty, tz] = mount.translation;
    let mut offset = Transform::new();
    offset
        .rotate_axis_angle(&Vec3::new(0., 0., 1.), z)
        .rotate_axis_angle(&Vec3::new(1., 0., 0.), x)
        .rotate_axis_angle(&Vec3::UP, y)
        .set_position(&Vec3::new(tx, ty, tz));
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal5_attachment_follows_socket_pose_with_native_rotation_order() {
        let actor = CoreEntity::create("actor".into(), true);
        let socket = CoreEntity::create("[@1] hand".into(), true);
        actor.attach(socket.clone());
        let model = CoreEntity::create("weapon".into(), true);
        let tip = CoreEntity::create("weapon tip".into(), true);
        tip.transform()
            .borrow_mut()
            .set_position(&Vec3::new(1., 0., 0.));
        model.attach(tip.clone());
        let offset = mount_offset(WeaponMount {
            socket: b'1',
            rotation: [90., 90., 90.],
            translation: [1., 2., 3.],
        });
        attach_at_socket(&socket_anchor(&actor, b'1'), "mount", offset, model);
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 0., 0.));
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 5., 0.));
        let check_tip = |expected: Vec3| {
            actor.update_world_transform(&Transform::new());
            let actual = tip.world_transform().position();
            assert!((actual.x - expected.x).abs() < 1e-4, "{actual:?}");
            assert!((actual.y - expected.y).abs() < 1e-4, "{actual:?}");
            assert!((actual.z - expected.z).abs() < 1e-4, "{actual:?}");
        };
        check_tip(Vec3::new(12., 7., 3.));
        socket
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 90_f32.to_radians());
        check_tip(Vec3::new(13., 7., -2.));
        socket.inner::<CoreEntity>().detach_first("mount").unwrap();
        assert!(socket.children().is_empty());
    }
}
