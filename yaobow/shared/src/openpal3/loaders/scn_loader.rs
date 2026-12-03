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
    pub w148: u16,
    pub b14a: Vec<u8>,
    pub aabb_trigger_coord1: Vec3,
    pub aabb_trigger_coord2: Vec3,
    pub dw184: Vec<u32>,
    pub b: Vec<u8>,
}

impl ScnNode {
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

    pub(crate) fn chest_items(&self) -> [i32; 6] {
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
    // Offset 0x54: a {0, 1} flag, NOT a world-Y coordinate. Roles carry no
    // stored Y; their height is derived from the nav map of their layer.
    pub flag_0x54: u32,
    pub dw58: u32,
    pub sce_proc_id: u32,
    pub dw60: u32,
    pub action_name: String,
    // Ordinary encounter palette at 0x74..0x7c; native caller 0x407560.
    pub dw74: u32,
    pub dw78: u32,
    pub dw7c: u32,
    // Offset 0x80: patrol path mode / flags (e.g. loop vs ping-pong in the high
    // byte). Observed values {0..6, 0x101, 0x102, 0x103}.
    // Ordinary encounters use the low byte as enemy count, not the full DWORD.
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
    let ladder_nav_coord1_x = reader.read_i32::<LittleEndian>().unwrap();
    let ladder_nav_coord1_z = reader.read_i32::<LittleEndian>().unwrap();
    let ladder_nav_coord2_x = reader.read_i32::<LittleEndian>().unwrap();
    let ladder_nav_coord2_z = reader.read_i32::<LittleEndian>().unwrap();
    let ladder_switch_layer = reader.read_i32::<LittleEndian>().unwrap();
    let b49 = reader.read_u8_vec(6).unwrap();
    let w66 = reader.read_w_vec(4).unwrap();
    let b6e = reader.read_u8_vec(18).unwrap();
    let sce_proc_id = reader.read_u32::<LittleEndian>().unwrap();
    let d84 = reader.read_u32::<LittleEndian>().unwrap();
    let b88 = reader.read_u8_vec(192).unwrap();
    let path_waypoints = decode_node_path(d84, &b88);
    let w148 = reader.read_u16::<LittleEndian>().unwrap();
    let b14a = reader.read_u8_vec(34).unwrap();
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
        w148,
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

    #[test]
    fn mechanism_node_id_is_not_packed_with_active_flag() {
        for (game, size) in [(GameType::PAL3, 620), (GameType::PAL3A, 604)] {
            let mut data = vec![0; size];
            data[..4].copy_from_slice(&[8, 1, 255, 1]);
            data[0x48..0x4a].copy_from_slice(&23u16.to_le_bytes());
            data[0x148..0x14a].copy_from_slice(&3u16.to_le_bytes());
            let mut reader = Cursor::new(data);
            let node = read_scn_node(&mut reader, game);
            assert_eq!(node.index, 8);
            assert_eq!(node.active, 1);
            assert_eq!(node.remaining_triggers, 255);
            assert_eq!(node.switch_state, 1);
            assert_eq!(node.node_type, 23);
            assert_eq!(node.w148, 3);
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
