use std::{cell::Cell, rc::Rc};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::special_effect::indexed_model_effect_record;
use radiance::{
    comdef::{IEntity, IEntityExt, ISceneExt},
    math::{Transform, Vec3},
    scene::CoreEntity,
};
use shared::openpal5::asset_loader::WeaponMount;

use crate::openpal5::model_effects::MountedModelEffect;

use super::{
    Npc, Pal5ScriptContext, WorldEffect,
    point_light::{find_socket_anchor, socket_anchor},
};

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

    pub fn player_add_ref_item(&self, role: f64, socket: f64, model: f64) {
        if let Some(anchor) = self.player_ref_item_anchor(role, socket, "AddRefItem") {
            self.attach_model(
                &anchor,
                &player_ref_item_name(socket as u8),
                model as u32,
                Transform::new(),
            );
        }
    }

    pub fn player_remove_ref_item(&self, role: f64, socket: f64) {
        if let Some(anchor) = self.player_ref_item_anchor(role, socket, "RemoveRefItem") {
            detach_player_ref_item(&anchor, socket as u8);
        }
    }

    fn player_ref_item_anchor(
        &self,
        role: f64,
        socket: f64,
        command: &str,
    ) -> Option<ComRc<IEntity>> {
        let role = role.trunc();
        if !(0.0..=f64::from(u8::MAX)).contains(&socket.trunc())
            || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&role)
        {
            log::warn!("PAL5Q: invalid player.{command} role {role} or socket {socket}");
            return None;
        }
        let Some(player) = self.players.get(&(role as i32)) else {
            log::warn!("PAL5Q: player.{command} could not find role {role}");
            return None;
        };
        let anchor = find_socket_anchor(player, socket as u8);
        if anchor.is_none() {
            log::warn!("PAL5Q: player.{command} could not find socket {socket} on role {role}");
        }
        anchor
    }

    pub fn npc_add_ref_item(&mut self, handle: f64, socket: f64, model: f64) {
        if let Some(npc) = self.npcs.get(&(handle as i32)) {
            let socket = socket as i32 as u8;
            let anchor = socket_anchor(&npc.entity, socket);
            let name = format!("pal5-npc-ref-item-{socket}");
            self.attach_model(&anchor, &name, model as u32, Transform::new());
            sync_npc_visibility(npc);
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

    pub fn npc_create_se(&mut self, handle: f64, effect_id: f64) {
        self.npc_create_scaled_se(handle, effect_id, 100.);
    }

    pub fn npc_create_scaled_se(&mut self, handle: f64, effect_id: f64, scale_percent: f64) {
        let Some(id) = effect_id_from_lua(effect_id) else {
            log::warn!("PAL5: invalid npc.CreateSE effect {effect_id}");
            return;
        };
        let Some(scale) = effect_scale_from_lua(scale_percent) else {
            log::warn!("PAL5: invalid npc.CreateScaledSE scale {scale_percent}");
            return;
        };
        let probe_recovery_particles = handle as i32 == 150
            && id == 2259
            && scale == 1.0
            && self.game == shared::GameType::PAL5
            && self.current_scene_name() == "sn_shushan"
            && std::env::var_os("YAOBOW_PAL5_SHUSHAN_RECOVERY_PARTICLE_PROBE")
                .is_some_and(|value| value == "1");
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            log::warn!("PAL5: npc.CreateSE({handle}, {id}) has no NPC");
            return;
        };
        let table = match &mut self.npc_effect_table {
            Some(table) => table,
            slot @ None => match self.asset_loader.vfs().read_to_end("/Config/SETable.tb") {
                Ok(table) => slot.insert(table),
                Err(error) => {
                    log::warn!("PAL5: cannot load NPC effects: {error:#}");
                    return;
                }
            },
        };
        match MountedModelEffect::load_scaled(&self.asset_loader, &npc.entity, table, id, scale) {
            Ok(mut effect) => {
                if probe_recovery_particles && npc.source_id == 3049 {
                    if let (Some(scene), Some(record)) =
                        (self.scene.as_mut(), indexed_model_effect_record(table, id))
                    {
                        let visible = Rc::new(Cell::new(false));
                        match scene.start_recovery_particles(
                            &self.asset_loader,
                            &npc.entity,
                            &record.particle_children,
                            &visible,
                        ) {
                            Ok(()) => {
                                effect.track_particles(visible);
                                log::debug!(
                                    "PAL5: Shushan recovery particle probe loaded all four emitters"
                                );
                            }
                            Err(error) => {
                                log::warn!("PAL5: Shushan recovery particle probe: {error:#}");
                            }
                        }
                    }
                }
                npc.effects.push(effect);
                sync_npc_visibility(npc);
            }
            Err(error) => log::warn!("PAL5: npc.CreateSE({handle}, {id}): {error:#}"),
        }
    }

    pub fn npc_stop_se(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.effects.clear();
        }
    }

    pub fn global_create_se(&mut self, effect_id: f64, x: f64, y: f64, z: f64) {
        self.global_create_se_rot(effect_id, x, y, z, 0.);
    }

    pub fn global_create_se_rot(&mut self, effect_id: f64, x: f64, y: f64, z: f64, rot_y_deg: f64) {
        let Some(id) = effect_id_from_lua(effect_id) else {
            log::warn!("PAL5: invalid global.CreateSE effect {effect_id}");
            return;
        };
        let Some(transform) = world_se_transform(x, y, z, rot_y_deg) else {
            log::warn!("PAL5: invalid global.CreateSE transform ({x}, {y}, {z}, {rot_y_deg})");
            return;
        };
        let Some(scene) = self.scene.as_ref().map(|scene| scene.scene.clone()) else {
            log::warn!("PAL5: global.CreateSE({id}) called without an active scene");
            return;
        };
        if self.npc_effect_table.is_none() {
            match self.asset_loader.vfs().read_to_end("/Config/SETable.tb") {
                Ok(table) => self.npc_effect_table = Some(table),
                Err(error) => {
                    log::warn!("PAL5: cannot load global effects: {error:#}");
                    return;
                }
            }
        }
        let table = self.npc_effect_table.as_deref().unwrap();
        let anchor = CoreEntity::create(format!("pal5-world-se-{id}"), true);
        *anchor.transform().borrow_mut() = transform;
        scene.add_entity(anchor.clone());
        match MountedModelEffect::load_scaled(&self.asset_loader, &anchor, table, id, 1.) {
            Ok(effect) => self.world_effects.push(WorldEffect { anchor, effect }),
            Err(error) => {
                scene.remove_entity(&anchor);
                log::warn!("PAL5: global.CreateSE({id}): {error:#}");
            }
        }
    }

    pub fn global_clear_se(&mut self) {
        if let Some(scene) = self.scene.as_ref() {
            for entry in &self.world_effects {
                scene.scene.remove_entity(&entry.anchor);
            }
        }
        self.world_effects.clear();
        self.player_effects.clear();
    }

    pub fn player_create_se(&mut self, role_id: f64, effect_id: f64) {
        let Some(id) = effect_id_from_lua(effect_id) else {
            log::warn!("PAL5: invalid player.CreateSE effect {effect_id}");
            return;
        };
        if !role_id.is_finite() {
            log::warn!("PAL5: invalid player.CreateSE role {role_id}");
            return;
        }
        let role_id = role_id.trunc() as i32;
        let Some(player) = self.players.get(&role_id).cloned() else {
            log::warn!("PAL5: player.CreateSE({role_id}, {id}) has no player entity");
            return;
        };
        if self.npc_effect_table.is_none() {
            match self.asset_loader.vfs().read_to_end("/Config/SETable.tb") {
                Ok(table) => self.npc_effect_table = Some(table),
                Err(error) => {
                    log::warn!("PAL5: cannot load player effects: {error:#}");
                    return;
                }
            }
        }
        let table = self.npc_effect_table.as_deref().unwrap();
        match MountedModelEffect::load_scaled(&self.asset_loader, &player, table, id, 1.) {
            Ok(effect) => {
                self.player_effects.entry(role_id).or_default().push(effect);
            }
            Err(error) => log::warn!("PAL5: player.CreateSE({role_id}, {id}): {error:#}"),
        }
    }

    pub fn player_stop_se(&mut self, role: f64) {
        let role = role.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&role) {
            log::warn!("PAL5Q: invalid player.StopSE role {role}");
            return;
        }
        self.player_effects.remove(&(role as i32));
    }

    pub(super) fn update_world_and_player_effects(&mut self, delta_sec: f32) {
        let scene = self.scene.as_ref().map(|scene| scene.scene.clone());
        self.world_effects.retain_mut(|entry| {
            entry.anchor.update_world_transform(&Transform::new());
            let alive = entry.effect.advance(delta_sec);
            if !alive {
                if let Some(scene) = &scene {
                    scene.remove_entity(&entry.anchor);
                }
            }
            alive
        });
        self.player_effects.retain(|role_id, effects| {
            let Some(player) = self.players.get(role_id) else {
                return false;
            };
            player.update_world_transform(&Transform::new());
            effects.retain_mut(|effect| effect.advance(delta_sec));
            !effects.is_empty()
        });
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

pub(super) fn sync_npc_visibility(npc: &Npc) {
    let show_effects = npc.visible || npc.se_visible;
    if npc.visible {
        npc.entity.set_visible(true);
        set_actor_body_visible(&npc.entity, true);
    } else if npc.se_visible {
        npc.entity.set_visible(true);
        set_actor_body_visible(&npc.entity, false);
    } else {
        npc.entity.set_visible(false);
    }
    for effect in &npc.effects {
        effect.set_visible(show_effects);
    }
}

fn set_actor_body_visible(entity: &ComRc<IEntity>, visible: bool) {
    for child in entity.children() {
        let name = child.name();
        if name.starts_with("pal5-npc-effect-") || name.starts_with("pal5-npc-projectile-") {
            continue;
        }
        if child.get_rendering_component().is_some() {
            child.set_visible(visible);
        }
        set_actor_body_visible(&child, visible);
    }
}

fn effect_id_from_lua(id: f64) -> Option<u32> {
    ((1. ..=f64::from(u32::MAX)).contains(&id) && id.fract() == 0.).then_some(id as u32)
}

fn effect_scale_from_lua(scale_percent: f64) -> Option<f32> {
    if !scale_percent.is_finite() {
        return None;
    }
    let percent = scale_percent.trunc() as i32;
    (percent > 0).then_some(percent as f32 * 0.01)
}

/// Retail `global.CreateSE` / `global.CreateSERot` (`Pal5 0x87b920`/`0x87bb80`,
/// `Pal5Q 0x8bb870`/`0x8bbad0`): truncate coordinates and yaw via `cvttsd2si`,
/// lift `y` by `+2`, and rotate around `+Y` (`Pal5 0x665620`).
fn world_se_transform(x: f64, y: f64, z: f64, rot_y_deg: f64) -> Option<Transform> {
    if ![x, y, z, rot_y_deg].into_iter().all(f64::is_finite) {
        return None;
    }
    let xi = x.trunc() as i32 as f32;
    let yi = (y.trunc() as i32 + 2) as f32;
    let zi = z.trunc() as i32 as f32;
    let rot_y = (rot_y_deg.trunc() as i32 as f32).to_radians();
    let mut transform = Transform::new();
    if rot_y != 0. {
        transform.rotate_axis_angle(&Vec3::UP, rot_y);
    }
    transform.set_position(&Vec3::new(xi, yi, zi));
    Some(transform)
}

fn player_ref_item_name(socket: u8) -> String {
    format!("pal5-player-ref-item-{socket}")
}

fn detach_player_ref_item(anchor: &ComRc<IEntity>, socket: u8) {
    anchor
        .inner::<CoreEntity>()
        .detach_first(&player_ref_item_name(socket));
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
    fn player_ref_item_removal_preserves_later_items_and_the_equipped_weapon() {
        let anchor = CoreEntity::create("player hand".into(), true);
        for (name, model) in [
            (FIELD_WEAPON_NAMES[0].to_owned(), "equipped"),
            (player_ref_item_name(b'1'), "older"),
            (player_ref_item_name(b'1'), "newer"),
            (player_ref_item_name(b'2'), "other socket"),
        ] {
            attach_at_socket(
                &anchor,
                &name,
                Transform::new(),
                CoreEntity::create(model.into(), true),
            );
        }

        detach_player_ref_item(&anchor, b'1');

        let children = anchor.children();
        assert_eq!(children.len(), 3);
        assert_eq!(children[0].children()[0].name(), "equipped");
        assert_eq!(children[1].children()[0].name(), "newer");
        assert_eq!(children[2].children()[0].name(), "other socket");
    }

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

    #[test]
    fn effect_scale_from_lua_matches_retail_percent_truncation() {
        assert_eq!(effect_scale_from_lua(100.), Some(1.0));
        assert!((effect_scale_from_lua(80.9).unwrap() - 0.8).abs() < 1e-6);
        assert!((effect_scale_from_lua(20.).unwrap() - 0.2).abs() < 1e-6);
        assert_eq!(effect_scale_from_lua(0.), None);
        assert_eq!(effect_scale_from_lua(-50.), None);
        assert_eq!(effect_scale_from_lua(f64::NAN), None);
        assert_eq!(effect_scale_from_lua(f64::INFINITY), None);
    }

    #[test]
    fn npc_visibility_keeps_effects_visible_when_se_visible_overrides_hidden_actor() {
        let actor = CoreEntity::create("actor".into(), true);
        let bone = CoreEntity::create("bone".into(), true);
        let se_mount = CoreEntity::create("pal5-npc-effect-test".into(), true);
        let proj_mount = CoreEntity::create("pal5-npc-projectile-test".into(), true);
        bone.attach(se_mount.clone());
        actor.attach(bone.clone());
        actor.attach(proj_mount.clone());

        let mut npc = Npc {
            entity: actor.clone(),
            effects: vec![MountedModelEffect::for_test_mounts(vec![
                (bone.clone(), se_mount.clone()),
                (actor.clone(), proj_mount.clone()),
            ])],
            visible: true,
            se_visible: false,
            disabled: false,
            appear: super::super::actors::AppearFade::default(),
            model_id: 0,
            source_id: 0,
            field_monster: false,
            collision_mask: 0,
            model_scale: Vec3::new(1., 1., 1.),
            facing: Vec3::new(0., 0., 1.),
            turn_target: None,
            head_turn: None,
            move_target: None,
            move_anchors: Default::default(),
            speed_scale: 1.0,
            move_mode: 0,
            anim_speed: std::rc::Rc::new(std::cell::Cell::new(1.0)),
            animation: None,
            next_animation: None,
            patrol: None,
            wander: super::super::actors::NpcWander::new(Vec3::new(0.0, 0.0, 0.0)),
            follow_dist: 40.0,
            follow: None,
            follow_player_binding: None,
            carrier: None,
        };

        // Default visible=true, se_visible=false -> both actor and effects visible.
        sync_npc_visibility(&npc);
        assert!(actor.visible());
        assert!(se_mount.visible());
        assert!(proj_mount.visible());

        // Hide actor with se_visible=false -> both actor and effects hidden.
        npc.visible = false;
        sync_npc_visibility(&npc);
        assert!(!actor.visible());
        assert!(!se_mount.visible());
        assert!(!proj_mount.visible());

        // SetSEVisible(1) on hidden actor -> actor root stays traversable for SE mounts.
        npc.se_visible = true;
        sync_npc_visibility(&npc);
        assert!(actor.visible());
        assert!(bone.visible());
        assert!(se_mount.visible());
        assert!(proj_mount.visible());

        // SetSEVisible(0) while still hidden -> everything hidden again.
        npc.se_visible = false;
        sync_npc_visibility(&npc);
        assert!(!actor.visible());
        assert!(!se_mount.visible());
        assert!(!proj_mount.visible());
    }

    #[test]
    fn world_se_transform_matches_retail_truncation_y_lift_and_yaw() {
        let t = world_se_transform(10.9, -5.7, 20.4, 90.8).expect("valid transform");
        let pos = t.position();
        assert_eq!([pos.x, pos.y, pos.z], [10., -3., 20.]);

        let anchor = CoreEntity::create("world-se".into(), true);
        *anchor.transform().borrow_mut() = t;
        let probe = CoreEntity::create("probe".into(), true);
        probe
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(1., 0., 0.));
        anchor.attach(probe.clone());
        anchor.update_world_transform(&Transform::new());
        let world = probe.world_transform().position();
        assert!((world.x - 10.).abs() < 1e-4, "{world:?}");
        assert!((world.y - -3.).abs() < 1e-4, "{world:?}");
        assert!((world.z - 19.).abs() < 1e-4, "{world:?}");

        assert!(world_se_transform(f64::NAN, 0., 0., 0.).is_none());
        assert!(world_se_transform(0., 0., 0., f64::INFINITY).is_none());
    }
}
