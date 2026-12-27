use byteorder::{LittleEndian, ReadBytesExt};
use common::read_ext::ReadExt;
use mini_fs::{MiniFs, StoreExt};
use radiance::math::Vec3;
use serde::Serialize;
use std::{
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use crate::GameType;

#[derive(Debug, Clone, Serialize)]
pub struct ScnNode {
    pub index: u16,
    pub active: u8,
    pub remaining_triggers: u8,
    pub switch_state: u8,
    pub name: String,
    pub w24: u16,
    pub w26: u16,
    pub position: Vec3,
    pub rotation: f32,
    pub nav_trigger_coord_min: (i32, i32),
    pub nav_trigger_coord_max: (i32, i32),
    pub node_type: u16,
    pub nav_layer: u16,
    pub ladder_nav_coord1: (i32, i32),
    pub ladder_nav_coord2: (i32, i32),
    pub ladder_switch_layer: i32,
    pub b49: Vec<u8>,
    pub w66: Vec<u16>,
    pub b6e: Vec<u8>,
    pub sce_proc_id: u32,
    pub d84: u32,
    pub b88: Vec<u8>,
    pub path_waypoints: Vec<Vec3>,
    pub linked_object_id: u16,
    pub b14a: Vec<u8>,
    pub aabb_trigger_coord1: Vec3,
    pub aabb_trigger_coord2: Vec3,
    pub dw184: Vec<u32>,
    pub b: Vec<u8>,
}

impl ScnNode {
    pub(crate) fn ambient_sound_interval(&self, game: GameType) -> Option<f32> {
        if self.node_type != 43 {
            return None;
        }
        // SCN +0x4c is a signed millisecond count in PAL3 and a float in PAL3A.
        let millis = match game {
            GameType::PAL3 => self.ladder_nav_coord1.0 as f32,
            GameType::PAL3A => f32::from_bits(self.ladder_nav_coord1.0 as u32),
            _ => return None,
        };
        Some(millis.max(0.) * 0.001)
    }

    pub(crate) fn open_door_sound(&self, game: GameType) -> Option<String> {
        let bytes: Vec<_> = self
            .dw184
            .iter()
            .skip(1)
            .take(4)
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let end = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        if end != 0 {
            match encoding_rs::GBK
                .decode_without_bom_handling_and_without_replacement(&bytes[..end])
            {
                Some(sound) => return Some(sound.into_owned()),
                None => log::warn!(
                    "PAL3 OpenDoor sound override invalid for object {}: invalid GBK",
                    self.index
                ),
            }
        }
        let variant = if game == GameType::PAL3A && self.node_type == 12 {
            f32::from_bits(self.ladder_nav_coord1.0 as u32) as i32
        } else {
            self.ladder_nav_coord1.0
        };
        Self::native_open_door_sound(game, self.node_type, variant).map(str::to_owned)
    }

    pub(crate) fn pal3a_moving_floor_initial_pass(&self) -> bool {
        self.b49
            .get(..4)
            .is_some_and(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()) > 0.)
    }

    fn native_open_door_sound(game: GameType, kind: u16, variant: i32) -> Option<&'static str> {
        match kind {
            3 | 4 => Some("wg006"),
            6 => Some("wg007"),
            7 => Some("wg004"),
            11 => Some("We025"),
            12 => match (game, variant) {
                (GameType::PAL3A, 1) => Some("We029"),
                (GameType::PAL3A, 2) => Some("We030"),
                (GameType::PAL3A, 3) => Some("We027"),
                (GameType::PAL3A, 4) => Some("We028"),
                (_, 0) => Some("We026"),
                (_, 1) => Some("We027"),
                (_, 2) => Some("We028"),
                (_, 3) => Some("We029"),
                (_, 4) => Some("We030"),
                _ => None,
            },
            13 => Some("Wb002"),
            19 => Some("Wg001"),
            22 if game == GameType::PAL3A => Some("Wg029"),
            22 | 29 | 30 | 34 => Some("Wg005"),
            26 => Some("wa004"),
            28 => Some("wg010"),
            31 => Some("Wc007"),
            32 => Some("WG008"),
            36 => Some("wg009"),
            39 => Some("wc014"),
            41 => Some("wg011"),
            _ => None,
        }
    }

    fn special_effect_parameter(&self, game: GameType, class: u8) -> Option<i32> {
        match game {
            GameType::PAL3 if self.name.as_bytes() == [b'+', b'0' + class] => {
                self.dw184.get(3).copied().and_then(|id| id.try_into().ok())
            }
            // PAL3A 0x4243e3: '+' dispatches by +0x19c and truncates the float at +0x60.
            GameType::PAL3A
                if self.name.starts_with('+') && self.b.get(..4) == Some(&[class, 0, 0, 0]) =>
            {
                let id = f32::from_le_bytes(self.b49.get(..4)?.try_into().ok()?);
                id.is_finite().then_some(id as i32)
            }
            _ => None,
        }
    }

    pub(crate) fn scene_fire_variant(&self, game: GameType) -> Option<u32> {
        let variant = self.special_effect_parameter(game, 3)?;
        (0..6).contains(&variant).then_some(variant as u32)
    }

    #[cfg(not(vita))]
    pub(crate) fn scene_emitter_effect(&self, game: GameType) -> Option<i32> {
        self.special_effect_parameter(game, 4).filter(|id| *id >= 0)
    }

    #[cfg(not(vita))]
    pub(crate) fn direct_scene_effect(&self, game: GameType) -> Option<i32> {
        if game != GameType::PAL3A || !self.name.starts_with('$') {
            return None;
        }
        // PAL3A 0x424424 reads the whole effect ID at SCN +0x19c.
        let id = i32::from_le_bytes(self.b.get(..4)?.try_into().ok()?);
        (id >= 0).then_some(id)
    }

    /// PAL3 41fb47 clamps only the low layer byte before object registration.
    pub(crate) fn script_nav_layer(&self, map_count: usize) -> u16 {
        if usize::from(self.nav_layer as u8) < map_count {
            self.nav_layer
        } else {
            self.nav_layer & 0xff00
        }
    }

    /// PAL3 422430 replaces SCN +0x24's low byte before navigation initialization.
    pub(crate) fn script_flags(&self) -> u8 {
        let kind = self.node_type as u8;
        let rectangle = matches!(kind, 0..=6 | 13..=14 | 29 | 32..=33 | 35..=39 | 44);
        let secondary = matches!(kind, 11..=12 | 14..=16 | 19..=20 | 23..=24 | 26..=27 | 41..=42);
        u8::from(rectangle) | (u8::from(secondary) << 1)
    }

    /// Authored local X-axis angle in degrees: SCN +0x184, native object +0x230.
    pub(crate) fn pitch(&self) -> f32 {
        self.dw184
            .first()
            .copied()
            .map(f32::from_bits)
            .unwrap_or(0.)
    }

    pub(crate) fn rendered_pitch(&self) -> f32 {
        // Native 0x42474b/0x4248ca/0x424918 omit pitch in these draw paths.
        if matches!(self.node_type, 13 | 28)
            || (self.node_type == 24 && self.ladder_nav_coord1.1 == 1)
        {
            0.
        } else {
            self.pitch()
        }
    }

    fn loot_value(game: GameType, raw: i32) -> i32 {
        // PAL3A stores loot parameters as floats in the same slots PAL3 uses for integers.
        if game == GameType::PAL3A {
            f32::from_bits(raw as u32) as i32
        } else {
            raw
        }
    }

    pub(crate) fn pickup_reward(&self, game: GameType) -> (i32, i32) {
        let variant = Self::loot_value(game, self.ladder_nav_coord1.1);
        let money = if self.node_type == 24 && !matches!(variant, 0 | 1) {
            variant
        } else {
            Self::loot_value(game, self.ladder_nav_coord2.0)
        };
        (Self::loot_value(game, self.ladder_nav_coord1.0), money)
    }

    pub(crate) fn chest_items(&self, game: GameType) -> [i32; 6] {
        [
            self.ladder_nav_coord1.0,
            self.ladder_nav_coord1.1,
            self.ladder_nav_coord2.0,
            self.ladder_nav_coord2.1,
            self.ladder_switch_layer,
            self.b49
                .get(..4)
                .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
                .unwrap_or(0),
        ]
        .map(|raw| Self::loot_value(game, raw))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScnRole {
    pub index: u8,
    pub b1: u8,
    pub name: String,
    pub w42: u16,
    // Offset 0x44: facing angle in degrees (same convention as node rotation
    // 0x34). Range ±[0..556]; the engine wraps via sin/cos.
    pub facing: f32,
    // Offset 0x48: nav layer index ({0, 1}). Verified empirically over all 533
    // scenes / 2068 roles: this is the only {0,1} field that never exceeds the
    // scene's actual nav-layer count. (The RE note in generated/pal3_scn.md
    // that calls 0x54 the layer is incorrect.)
    pub nav_layer: u32,
    pub position_x: f32,
    pub position_z: f32,
    // Offset 0x54: authored presence; PAL3 4171f0 zero-extends its low byte.
    pub flag_0x54: u32,
    // Offset 0x58: authored work mode. NPC mode3 uses a fixed render height.
    pub dw58: u32,
    pub sce_proc_id: u32,
    // Offset 0x60: float bits for that fixed height (PAL3 417289..4172b3).
    pub dw60: u32,
    pub action_name: String,
    // Ordinary encounter palette at 0x74..0x7c; native caller 0x407560.
    pub dw74: u32,
    pub dw78: u32,
    pub dw7c: u32,
    // At 0x80, ordinary encounters use the first byte as enemy count.
    // At 0x81, zero enables scene-keyed presence snapshots for kind-2 roles.
    pub path_mode: u32,
    // Offset 0x84: patrol waypoint count (0..14).
    pub waypoint_count: u32,
    // Offset 0x88..0x148: patrol path waypoints, stored as natural f32 (x, y, z)
    // triplets (waypoint 0 equals the role's start position). Only the first
    // `waypoint_count` entries are valid.
    pub patrol_path: Vec<Vec3>,
    pub dw148: u32,
    pub dw14c: u32,
    // Offset 0x150: patrol move speed / rate ({0,20,22,25,30,40,50,55,60,65}).
    pub move_speed: u32,
    pub dw154: Vec<u32>,
}

impl ScnRole {
    pub(crate) fn saves_monster_presence(&self) -> bool {
        self.b1 == 2 && (self.path_mode >> 8) as u8 == 0
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScnFile {
    pub cpk_name: String,
    pub scn_name: String,
    pub scn_base_name: String,
    /// Native map category at disk offset 0x72; 2 allows maze-only items.
    pub scene_type: u32,
    pub is_night: bool,
    pub skybox_id: u32,
    pub roles: Vec<ScnRole>,
    pub nodes: Vec<ScnNode>,
}

pub fn scn_load_from_file<P: AsRef<Path>>(vfs: &MiniFs, path: P, game: GameType) -> ScnFile {
    let mut reader = BufReader::new(vfs.open(path).unwrap());
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).unwrap();

    match magic {
        [0x53, 0x43, 0x4e, 0x00] => (), // "SCN"
        _ => panic!("Not a valid scn file"),
    }

    let magic2 = reader.read_u16::<LittleEndian>().unwrap();
    if magic2 != 1 {
        panic!("Not a valid scn file");
    }

    let role_num = reader.read_u16::<LittleEndian>().unwrap();
    let role_offset = reader.read_u32::<LittleEndian>().unwrap();
    let node_num = reader.read_u16::<LittleEndian>().unwrap();
    let node_offset = reader.read_u32::<LittleEndian>().unwrap();

    let cpk_name = reader.read_gbk_string(32).unwrap();
    let scn_name = reader.read_gbk_string(32).unwrap();
    let scn_base_name = reader.read_gbk_string(32).unwrap();

    let scene_type = reader.read_u32::<LittleEndian>().unwrap();
    let is_night = reader.read_u32::<LittleEndian>().unwrap();
    let skybox_id = reader.read_u32::<LittleEndian>().unwrap();

    let mut roles = vec![];
    reader.seek(SeekFrom::Start(role_offset as u64)).unwrap();
    for _i in 0..role_num {
        let v = read_scn_role(&mut reader);
        roles.push(v);
    }

    let mut nodes = vec![];
    reader.seek(SeekFrom::Start(node_offset as u64)).unwrap();
    for _i in 0..node_num {
        let node = read_scn_node(&mut reader, game);
        nodes.push(node);
    }

    ScnFile {
        cpk_name,
        scn_name,
        scn_base_name,
        scene_type,
        is_night: is_night == 1,
        skybox_id,
        roles,
        nodes,
    }
}

fn read_scn_role(reader: &mut dyn Read) -> ScnRole {
    let index = reader.read_u8().unwrap();
    let b1 = reader.read_u8().unwrap();
    let name = reader.read_gbk_string(64).unwrap();
    let w42 = reader.read_u16::<LittleEndian>().unwrap();
    let facing = reader.read_f32::<LittleEndian>().unwrap();
    let nav_layer = reader.read_u32::<LittleEndian>().unwrap();
    let position_x = reader.read_f32::<LittleEndian>().unwrap();
    let position_z = reader.read_f32::<LittleEndian>().unwrap();
    let flag_0x54 = reader.read_u32::<LittleEndian>().unwrap();
    let dw58 = reader.read_u32::<LittleEndian>().unwrap();
    let sce_proc_id = reader.read_u32::<LittleEndian>().unwrap();
    let dw60 = reader.read_u32::<LittleEndian>().unwrap();
    let action_name = reader.read_gbk_string(16).unwrap();
    let dw74 = reader.read_u32::<LittleEndian>().unwrap();
    let dw78 = reader.read_u32::<LittleEndian>().unwrap();
    let dw7c = reader.read_u32::<LittleEndian>().unwrap();
    let path_mode = reader.read_u32::<LittleEndian>().unwrap();
    // 0x84: count followed by 48 dwords (16 waypoints * 3 floats) of path data.
    let path_block = reader.read_dw_vec(49).unwrap();
    let waypoint_count = path_block[0];
    let mut patrol_path = vec![];
    for i in 0..(waypoint_count as usize).min(16) {
        let base = 1 + i * 3;
        if base + 2 < path_block.len() {
            // stored as natural (x, y, z); wp0 equals the role's start position.
            let x = f32::from_bits(path_block[base]);
            let y = f32::from_bits(path_block[base + 1]);
            let z = f32::from_bits(path_block[base + 2]);
            patrol_path.push(Vec3::new(x, y, z));
        }
    }
    let dw148 = reader.read_u32::<LittleEndian>().unwrap();
    let dw14c = reader.read_u32::<LittleEndian>().unwrap();
    let move_speed = reader.read_u32::<LittleEndian>().unwrap();
    let dw154 = reader.read_dw_vec(29).unwrap();

    ScnRole {
        index,
        b1,
        name,
        w42,
        facing,
        nav_layer,
        position_x,
        position_z,
        flag_0x54,
        dw58,
        sce_proc_id,
        dw60,
        action_name,
        dw74,
        dw78,
        dw7c,
        path_mode,
        waypoint_count,
        patrol_path,
        dw148,
        dw14c,
        move_speed,
        dw154,
    }
}

#[cfg(test)]
pub(crate) fn read_script_node_fixture(bytes: &[u8]) -> ScnNode {
    read_scn_node(&mut std::io::Cursor::new(bytes), GameType::PAL3)
}

fn read_scn_node(reader: &mut dyn Read, game: GameType) -> ScnNode {
    let index = reader.read_u8().unwrap() as u16;
    let active = reader.read_u8().unwrap();
    let remaining_triggers = reader.read_u8().unwrap();
    let switch_state = reader.read_u8().unwrap();
    let name = reader.read_gbk_string(32).unwrap();
    let w24 = reader.read_u16::<LittleEndian>().unwrap();
    let w26 = reader.read_u16::<LittleEndian>().unwrap();
    let position_x = reader.read_f32::<LittleEndian>().unwrap();
    let position_y = reader.read_f32::<LittleEndian>().unwrap();
    let position_z = reader.read_f32::<LittleEndian>().unwrap();
    let rotation = reader.read_f32::<LittleEndian>().unwrap();
    let nav_coord_min_x = reader.read_i32::<LittleEndian>().unwrap();
    let nav_coord_min_z = reader.read_i32::<LittleEndian>().unwrap();
    let nav_coord_max_x = reader.read_i32::<LittleEndian>().unwrap();
    let nav_coord_max_z = reader.read_i32::<LittleEndian>().unwrap();
    let node_type = reader.read_u16::<LittleEndian>().unwrap();
    let nav_layer = reader.read_u16::<LittleEndian>().unwrap();
    let mut read_ladder_coord = || {
        if game == GameType::PAL3A && node_type == 15 {
            reader.read_f32::<LittleEndian>().unwrap() as i32
        } else {
            reader.read_i32::<LittleEndian>().unwrap()
        }
    };
    let ladder_nav_coord1_x = read_ladder_coord();
    let ladder_nav_coord1_z = read_ladder_coord();
    let ladder_nav_coord2_x = read_ladder_coord();
    let ladder_nav_coord2_z = read_ladder_coord();
    let ladder_switch_layer = reader.read_i32::<LittleEndian>().unwrap();
    let b49 = reader.read_u8_vec(6).unwrap();
    let w66 = reader.read_w_vec(4).unwrap();
    let b6e = reader.read_u8_vec(18).unwrap();
    let sce_proc_id = reader.read_u32::<LittleEndian>().unwrap();
    let d84 = reader.read_u32::<LittleEndian>().unwrap();
    let b88 = reader.read_u8_vec(192).unwrap();
    // PAL3A stores the procedure binding at 0x88, not PAL3's 0x80.
    let sce_proc_id = if game == GameType::PAL3A {
        u32::from_le_bytes(b88[..4].try_into().unwrap())
    } else {
        sce_proc_id
    };
    let path_waypoints = decode_node_path(d84, &b88);
    let w148 = reader.read_u16::<LittleEndian>().unwrap();
    let b14a = reader.read_u8_vec(34).unwrap();
    // PAL3A 0x42fc1b reads SCN +0x150, which is within the byte block above.
    let linked_object_id = if game == GameType::PAL3A {
        u16::from_le_bytes(b14a[6..8].try_into().unwrap())
    } else {
        w148
    };
    let vec1_x = reader.read_f32::<LittleEndian>().unwrap();
    let vec1_y = reader.read_f32::<LittleEndian>().unwrap();
    let vec1_z = reader.read_f32::<LittleEndian>().unwrap();
    let vec2_x = reader.read_f32::<LittleEndian>().unwrap();
    let vec2_y = reader.read_f32::<LittleEndian>().unwrap();
    let vec2_z = reader.read_f32::<LittleEndian>().unwrap();
    let dw184 = reader.read_dw_vec(6).unwrap();
    // PAL3 node records are 620 bytes; PAL3A trims the trailing tail by
    // 16 bytes (604-byte records), so read 192 bytes there instead of 208.
    let tail_len = match game {
        GameType::PAL3A => 192,
        _ => 208,
    };
    let b = reader.read_u8_vec(tail_len).unwrap();

    ScnNode {
        index,
        active,
        remaining_triggers,
        switch_state,
        name,
        w24,
        w26,
        position: Vec3::new(position_x, position_y, position_z),
        rotation,
        nav_trigger_coord_min: (nav_coord_min_x, nav_coord_min_z),
        nav_trigger_coord_max: (nav_coord_max_x, nav_coord_max_z),
        node_type,
        nav_layer,
        ladder_nav_coord1: (ladder_nav_coord1_x, ladder_nav_coord1_z),
        ladder_nav_coord2: (ladder_nav_coord2_x, ladder_nav_coord2_z),
        ladder_switch_layer,
        b49,
        w66,
        b6e,
        sce_proc_id,
        d84,
        b88,
        path_waypoints,
        linked_object_id,
        b14a,
        aabb_trigger_coord1: Vec3::new(vec1_x, vec1_y, vec1_z),
        aabb_trigger_coord2: Vec3::new(vec2_x, vec2_y, vec2_z),
        dw184,
        b,
    }
}

fn decode_node_path(count: u32, bytes: &[u8]) -> Vec<Vec3> {
    let mut points = vec![];
    for chunk in bytes.chunks_exact(12).take((count as usize).min(16)) {
        let x = f32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let y = f32::from_le_bytes(chunk[4..8].try_into().unwrap());
        let z = f32::from_le_bytes(chunk[8..12].try_into().unwrap());
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return vec![];
        }
        points.push(Vec3::new(x, y, z));
    }
    (points.len() >= 2).then_some(points).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn navigation_node(
        kind: u16,
        substate: i32,
        parameter: i32,
        pass: u8,
        switched: u8,
    ) -> ScnNode {
        let mut data = vec![0; 620];
        data[0] = 91;
        data[1] = 255;
        data[3] = switched;
        data[4..16].copy_from_slice(b"fixture.cvd\0");
        data[0x25] = pass;
        data[0x48..0x4a].copy_from_slice(&kind.to_le_bytes());
        data[0x4c..0x50].copy_from_slice(&substate.to_le_bytes());
        data[0x58..0x5c].copy_from_slice(&parameter.to_le_bytes());
        read_scn_node(&mut Cursor::new(data), GameType::PAL3)
    }

    #[test]
    fn open_door_sounds_use_native_title_variants_and_authored_override() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            assert_eq!(
                navigation_node(4, 0, 0, 0, 0)
                    .open_door_sound(game)
                    .as_deref(),
                Some("wg006")
            );
            assert_eq!(
                navigation_node(28, 0, 0, 0, 0)
                    .open_door_sound(game)
                    .as_deref(),
                Some("wg010")
            );
            assert_eq!(navigation_node(99, 0, 0, 0, 0).open_door_sound(game), None);
            let mut node = navigation_node(4, 0, 0, 0, 0);
            node.dw184[1] = u32::from_le_bytes(*b"test");
            node.dw184[2] = u32::from_le_bytes(*b"123\0");
            assert_eq!(node.open_door_sound(game).as_deref(), Some("test123"));
        }
        assert_eq!(
            navigation_node(22, 0, 0, 0, 0)
                .open_door_sound(GameType::PAL3A)
                .as_deref(),
            Some("Wg029")
        );
        assert_eq!(
            navigation_node(22, 0, 0, 0, 0)
                .open_door_sound(GameType::PAL3)
                .as_deref(),
            Some("Wg005")
        );
        for (variant, pal3, pal3a) in [
            (0, "We026", "We026"),
            (1, "We027", "We029"),
            (2, "We028", "We030"),
            (3, "We029", "We027"),
            (4, "We030", "We028"),
        ] {
            assert_eq!(
                navigation_node(12, variant, 0, 0, 0)
                    .open_door_sound(GameType::PAL3)
                    .as_deref(),
                Some(pal3)
            );
            assert_eq!(
                navigation_node(12, (variant as f32).to_bits() as i32, 0, 0, 0)
                    .open_door_sound(GameType::PAL3A)
                    .as_deref(),
                Some(pal3a)
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_LAYER_ORACLE from local original scene-load layer translation"]
    fn object_navigation_layers_match_original_scene_load() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_LAYER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut node = navigation_node(0xab07, 0, 0, 0, 0);
        for case in native["cases"].as_array().unwrap() {
            node.nav_layer = case["source"].as_u64().unwrap() as u16;
            assert_eq!(
                case["layer"],
                node.script_nav_layer(case["count"].as_u64().unwrap() as usize)
            );
            assert_eq!(case["source"], node.nav_layer);
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_RECORD_ORACLE from local original object reset/copy"]
    fn object_navigation_source_records_match_original_reset_and_copy() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_RECORD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (kind, flags) in native["flags"].as_array().unwrap().iter().enumerate() {
            let node = navigation_node(kind as u16 | 0xab00, 0, 0, 0, 0);
            assert_eq!(u64::from(node.script_flags()), flags.as_u64().unwrap());
        }
        for case in native["copies"].as_array().unwrap() {
            let source: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|byte| byte.as_u64().unwrap() as u8)
                .collect();
            let mut reader = Cursor::new(source);
            let node = read_scn_node(&mut reader, GameType::PAL3);
            let runtime = &case["runtime"];
            assert_eq!(reader.position(), 620);
            assert_eq!(runtime["flags"], node.script_flags());
            assert_eq!(runtime["pass_state"], node.w24 >> 8);
            assert_eq!(runtime["active"], node.active);
            for (axis, coordinate) in [node.position.x, node.position.y, node.position.z]
                .into_iter()
                .enumerate()
            {
                assert_eq!(runtime["position"][axis], coordinate.to_bits());
            }
            assert_eq!(runtime["yaw"], node.rotation.to_bits());
            assert_eq!(runtime["pitch"], node.pitch().to_bits());
            assert_eq!(runtime["roll"], 0);
            assert_eq!(runtime["slot"], u8::MAX);
            assert_eq!(node.w24 as u8, case["authored"].as_u64().unwrap() as u8);
        }
    }

    #[test]
    fn object_navigation_initialization_uses_scn_parameters_not_switch_or_floor_state() {
        use crate::openpal3::scene::ScriptPathObject;
        let mut node = navigation_node(0x105, 0, 0, 0, 0);
        let object = ScriptPathObject::initial_for_node(&node).unwrap();
        assert!(object.active && object.pass_state);
        assert_eq!(object.kind, 5);
        node = navigation_node(22, 0, 256, 1, 1);
        assert!(
            !ScriptPathObject::initial_for_node(&node)
                .unwrap()
                .pass_state
        );
        node = navigation_node(0, 2, 0, 128, 0);
        assert!(
            ScriptPathObject::initial_for_node(&node)
                .unwrap()
                .pass_state
        );
        node = navigation_node(37, 1, 0, 1, 0);
        assert!(ScriptPathObject::initial_for_node(&node).is_err());
        node.name = "+3".into();
        assert!(
            ScriptPathObject::initial_for_node(&node)
                .unwrap()
                .pass_state
        );
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE from local original object navigation"]
    fn object_navigation_initialization_matches_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["initial"]
            .as_array()
            .unwrap()
            .iter()
            .chain(native["specials"].as_array().unwrap())
        {
            let mut node = navigation_node(
                case["kind"].as_u64().unwrap() as u16,
                case["substate"].as_i64().unwrap() as i32,
                case["parameter"].as_i64().unwrap() as i32,
                case["authored_pass"].as_u64().unwrap() as u8,
                case["switched"].as_u64().unwrap() as u8,
            );
            if case["special"] == true {
                node.name = "+3".into();
            }
            let object = crate::openpal3::scene::ScriptPathObject::initial_for_node(&node).unwrap();
            assert_eq!(object.kind, case["kind"].as_u64().unwrap() as u8);
            assert_eq!(object.substate, case["substate"].as_u64().unwrap() as u32);
            assert_eq!(object.pass_state, case["pass_state"] != 0, "{case}");
        }
    }

    #[test]
    fn mechanism_node_id_is_not_packed_with_active_flag() {
        for (game, size) in [(GameType::PAL3, 620), (GameType::PAL3A, 604)] {
            let mut data = vec![0; size];
            data[..4].copy_from_slice(&[8, 1, 255, 1]);
            data[0x48..0x4a].copy_from_slice(&23u16.to_le_bytes());
            let mut reader = Cursor::new(data);
            let node = read_scn_node(&mut reader, game);
            assert_eq!(node.index, 8);
            assert_eq!(node.active, 1);
            assert_eq!(node.remaining_triggers, 255);
            assert_eq!(node.switch_state, 1);
            assert_eq!(node.node_type, 23);
            assert_eq!(reader.position(), size as u64);
        }
    }

    #[test]
    fn node_link_uses_the_game_specific_offset() {
        for (game, size, expected) in [(GameType::PAL3, 620, 6), (GameType::PAL3A, 604, 3)] {
            let mut data = vec![0; size];
            data[0x148..0x14a].copy_from_slice(&6u16.to_le_bytes());
            data[0x150..0x152].copy_from_slice(&3u16.to_le_bytes());
            let mut reader = Cursor::new(data);
            assert_eq!(read_scn_node(&mut reader, game).linked_object_id, expected);
            assert_eq!(reader.position(), size as u64);
        }
    }

    #[test]
    fn node_script_binding_uses_the_game_specific_offset() {
        for (game, size, expected) in [(GameType::PAL3, 620, 500), (GameType::PAL3A, 604, 1006)] {
            let mut data = vec![0; size];
            data[0x80..0x84].copy_from_slice(&500_u32.to_le_bytes());
            data[0x88..0x8c].copy_from_slice(&1006_u32.to_le_bytes());
            let mut reader = Cursor::new(data);
            assert_eq!(read_scn_node(&mut reader, game).sce_proc_id, expected);
            assert_eq!(reader.position(), size as u64);
        }
    }

    #[test]
    fn node_path_decodes_bounded_finite_waypoints() {
        let mut bytes = vec![0; 192];
        for (index, value) in [1., 2., 3., 4., 5., 6.].into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&f32::to_le_bytes(value));
        }
        let points = decode_node_path(2, &bytes);
        assert_eq!(points.len(), 2);
        assert_eq!((points[0].x, points[0].y, points[0].z), (1., 2., 3.));
        assert_eq!((points[1].x, points[1].y, points[1].z), (4., 5., 6.));
        bytes[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_node_path(2, &bytes).is_empty());
        assert!(decode_node_path(1, &bytes).is_empty());
    }
}
