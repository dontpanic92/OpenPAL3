use crosscom::ComRc;
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt},
    components::mesh::armature::ArmatureComponent,
    math::Vec3,
    scene::{CoreScene, SceneLight},
};
use rand::Rng;

use super::Pal5ScriptContext;

pub(super) struct PlayerPointLight {
    socket: u8,
    rgb: [f32; 3],
    radius: f32,
    gain: f32,
    flash: Option<Flash>,
}

struct Flash {
    low: f32,
    high: f32,
    speed: f32,
    pause: f32,
    elapsed: f32,
    gain: f32,
    ramps: u8,
}

impl Flash {
    fn advance(&mut self, dt: f32, rate: f32) -> Option<f32> {
        if self.elapsed < self.pause {
            self.elapsed += dt;
            return None;
        }

        let step = dt * rate * self.speed;
        if self.ramps % 2 == 0 {
            self.gain = (self.gain + step).min(self.high);
            if self.gain == self.high {
                self.ramps += 1;
            }
        } else {
            self.gain = (self.gain - step).max(self.low);
            if self.gain == self.low {
                self.ramps += 1;
            }
        }
        if self.pause > 0.0 && self.ramps == 4 {
            self.ramps = 0;
            self.elapsed = 0.0;
        } else {
            self.ramps %= 4;
        }
        Some(self.gain)
    }
}

impl Pal5ScriptContext {
    pub fn player_add_point_light(
        &mut self,
        socket: f64,
        r: f64,
        g: f64,
        b: f64,
        radius: f64,
        gain_percent: f64,
    ) {
        self.player_light = Some(PlayerPointLight {
            socket: socket as i32 as u8,
            rgb: [r, g, b].map(|channel| (channel as i32 as u8) as f32 / 255.0),
            radius: radius as i32 as f32,
            gain: gain_percent as i32 as f32 * 0.01,
            flash: None,
        });
        self.sync_player_point_light();
    }

    pub fn player_remove_point_light(&mut self) {
        self.player_light = None;
        self.sync_player_point_light();
    }

    pub fn player_set_point_light_flash(&mut self, low: f64, high: f64, speed: f64, pause: f64) {
        if let Some(light) = &mut self.player_light {
            let [low, high, speed, pause] =
                [low, high, speed, pause].map(|value| value as i32 as f32);
            if low >= 0.0 && high >= low && speed > 0.0 {
                light.flash = Some(Flash {
                    low,
                    high,
                    speed,
                    pause,
                    elapsed: 0.0,
                    gain: low,
                    ramps: 0,
                });
            }
        }
    }

    pub(super) fn update_player_point_light(&mut self, dt: f32) {
        let Some(light) = &mut self.player_light else {
            return;
        };
        if let Some(gain) = light
            .flash
            .as_mut()
            .and_then(|flash| flash.advance(dt, rand::thread_rng().gen_range(0.1..=1.0)))
        {
            light.gain = gain;
        }
        self.sync_player_point_light();
    }

    fn sync_player_point_light(&self) {
        if let Some(scene) = &self.scene {
            let binding = self.player_light.as_ref().map(|light| {
                let anchor = self
                    .players
                    .get(&self.leader_role_id())
                    .map(|actor| socket_anchor(actor, light.socket));
                let color = light.rgb.map(|channel| channel * light.gain);
                let point = SceneLight::with_range(Vec3::new_zeros(), color, [0.0, light.radius]);
                (point, anchor)
            });
            scene.scene.inner::<CoreScene>().set_anchored_light(binding);
        }
    }
}

pub(in crate::openpal5) fn socket_anchor(actor: &ComRc<IEntity>, socket: u8) -> ComRc<IEntity> {
    find_socket_anchor(actor, socket).unwrap_or_else(|| actor.clone())
}

pub(in crate::openpal5) fn find_socket_anchor(
    actor: &ComRc<IEntity>,
    socket: u8,
) -> Option<ComRc<IEntity>> {
    let slot = socket_slot(socket)?;
    let tag = format!("[@{}]", char::from(socket));
    find_tagged_frame(actor, &tag).or_else(|| {
        let id = socket_bone_id(slot)?;
        actor
            .get_component(IArmatureComponent::uuid())?
            .query_interface::<IArmatureComponent>()?
            .inner::<ArmatureComponent>()
            .frame_for_bone_id(id)
    })
}

fn find_tagged_frame(entity: &ComRc<IEntity>, tag: &str) -> Option<ComRc<IEntity>> {
    if entity.name().contains(tag) || entity.tags().iter().any(|entry| entry.starts_with(tag)) {
        return Some(entity.clone());
    }
    entity
        .children()
        .iter()
        .find_map(|child| find_tagged_frame(child, tag))
}

fn socket_slot(socket: u8) -> Option<usize> {
    // The retail socket byte is a tag character, not a HAnim track index.
    Some(match socket {
        b'0'..=b'9' => (socket - b'0') as usize,
        b'A'..=b'Z' => (socket - b'A') as usize + 10,
        b'w' => 31,
        b'a'..=b'z' => (socket - b'a') as usize + 10,
        _ => return None,
    })
}

fn socket_bone_id(slot: usize) -> Option<u32> {
    let id = [
        0, 0, 0, 0, 0, 115, 116, 116, 12, 12, 111, 112, 113, 114, 201, 202, 0, 203, 12, 12, 0, 0,
        204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 0, 0, 215,
    ][slot];
    (id != 0).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_point_light_resolves_tag_then_mirrored_hanim_bone_then_root() {
        use radiance::{
            comdef::{IComponent, IHAnimBoneComponent},
            components::mesh::hanim_bone::HAnimBoneComponent,
            scene::CoreEntity,
        };
        let actor = CoreEntity::create("player".into(), true);
        let socket = CoreEntity::create("[@Z] light".into(), false);
        actor.attach(socket.clone());

        let bone = CoreEntity::create("detached bone".into(), false);
        bone.add_component(
            IHAnimBoneComponent::uuid(),
            ComRc::<IComponent>::from_object(HAnimBoneComponent::new(bone.clone(), 215)),
        );
        let mirror = CoreEntity::create("bone frame".into(), true);
        actor.attach(mirror.clone());
        let armature = ArmatureComponent::new(actor.clone(), bone.clone(), vec![bone.clone()]);
        armature.set_frame_mirrors(vec![(bone, mirror.clone())]);
        actor.add_component(
            IArmatureComponent::uuid(),
            ComRc::<IArmatureComponent>::from_object(armature)
                .query_interface::<IComponent>()
                .unwrap(),
        );

        assert_eq!(socket_anchor(&actor, 90).name(), socket.name());
        socket.set_name("untagged");
        assert_eq!(socket_anchor(&actor, 90).name(), mirror.name());
        assert_eq!(socket_anchor(&actor, 160).name(), actor.name());
        assert_eq!(socket_anchor(&actor, b'X').name(), actor.name());
    }

    #[test]
    fn player_point_light_flash_waits_then_pulses_twice_before_waiting_again() {
        let mut flash = Flash {
            low: 0.0,
            high: 8.0,
            speed: 250.0,
            pause: 6.0,
            elapsed: 0.0,
            gain: 0.0,
            ramps: 0,
        };
        assert_eq!(flash.advance(6.0, 0.5), None);
        for expected in [8.0, 0.0, 8.0, 0.0] {
            assert_eq!(flash.advance(0.1, 0.5), Some(expected));
        }
        assert_eq!(flash.advance(0.1, 0.5), None);
    }
}
