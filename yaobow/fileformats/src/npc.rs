use std::borrow::Cow;

use binrw::{binread, binrw};

use crate::utils::{Pal4Node, Pal4NodeProperty, Pal4NodeSection, SizedString};

/// PAL4 named NPC routes (`pathway.pwy`), separate from the floor navigation mesh.
#[binread]
#[derive(Debug)]
#[br(little)]
pub struct NpcPathwayFile {
    #[br(temp)]
    count: u32,

    #[br(count = count)]
    pub pathways: Vec<NpcPathway>,
}

#[binread]
#[derive(Debug)]
#[br(little)]
pub struct NpcPathway {
    pub name: SizedString,

    #[br(temp)]
    has_geometry: u32,

    #[br(if(has_geometry != 0))]
    pub geometry: Option<NpcPathwayGeometry>,
}

#[binread]
#[derive(Debug)]
#[br(little)]
pub struct NpcPathwayGeometry {
    /// Radius used for native steering corridor and endpoint checks.
    pub radius: f32,
    /// A nonzero value makes the native geometry builder append the first point.
    pub closed: u8,

    #[br(temp)]
    point_count: u32,

    #[br(count = point_count)]
    pub points: Vec<[f32; 3]>,
}

#[binrw]
#[brw(little)]
#[derive(Debug, Default)]
pub struct NpcInfoFile {
    count: u32,

    #[br(count = count)]
    pub data: Vec<NpcInfo>,
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct NpcInfo {
    pub name: SizedString,
    pub model_name: SizedString,
    /// Script function invoked when the player talks to this NPC (the
    /// `funcNNNN` / `func5005`-style entry point in the scene's `.csb`
    /// module). Empty for scenery-only NPCs that can't be talked to.
    pub script_function: SizedString,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub default_visible: i32,
    pub talk_enabled: i32,
    pub talk_radius: f32,

    behaviour: Pal4NodeSection,
    buffer_cache: Pal4NodeSection,
}

impl NpcInfo {
    /// A mode-0 group with no competing authored group of any mode.
    pub fn sole_mode_zero_group(&self) -> Option<NpcModeZeroGroup<'_>> {
        let count = self
            .behaviour
            .root
            .as_ref()?
            .children
            .iter()
            .filter(|node| node.name == "NPCINFO_Behavior_Group")
            .count();
        (count == 1)
            .then(|| self.mode_zero_groups().next())
            .flatten()
    }

    /// Mode-0 groups in file order. Other modes have different selection rules.
    pub fn mode_zero_groups(&self) -> impl Iterator<Item = NpcModeZeroGroup<'_>> {
        self.behaviour
            .root
            .iter()
            .flat_map(|root| root.children.iter())
            .filter(|node| {
                node.name == "NPCINFO_Behavior_Group"
                    && node
                        .get_property_by_name("NPCINFO_Behavior_GroupMode")
                        .and_then(Pal4NodeProperty::i32)
                        == Some(0)
            })
            .map(|node| NpcModeZeroGroup {
                condition: node
                    .get_property_by_name("NPCINFO_Behavior_GroupCondition")
                    .and_then(Pal4NodeProperty::i32),
                path_name: node
                    .get_property_by_name("NPCINFO_Behavior_GroupPathWayID")
                    .and_then(|property| match property {
                        Pal4NodeProperty::String(property) => Some(&property.value),
                        _ => None,
                    }),
                node,
            })
    }

    pub fn get_default_act(&self) -> Option<Cow<'_, str>> {
        Some(
            self.buffer_cache
                .root
                .as_ref()?
                .get_child_by_name("NPCINFO_BufferCache_Attr")?
                .get_property_by_name("NPCINFO_BufferCache_Attr_defaultAct")?
                .string()?,
        )
    }
}

/// Authored properties, before native group selection and task construction.
/// Absent properties are not substituted with runtime defaults here.
#[derive(Debug)]
pub struct NpcModeZeroGroup<'a> {
    pub condition: Option<i32>,
    pub path_name: Option<&'a SizedString>,
    node: &'a Pal4Node,
}

impl<'a> NpcModeZeroGroup<'a> {
    pub fn members(&self) -> impl Iterator<Item = NpcBehaviorMember<'a>> {
        self.node
            .children
            .iter()
            .filter(|node| node.name == "NPCINFO_Behavior_Object")
            .map(|node| {
                let int = |key| {
                    node.get_property_by_name(key)
                        .and_then(Pal4NodeProperty::i32)
                };
                let float = |key| {
                    node.get_property_by_name(key)
                        .and_then(Pal4NodeProperty::f32)
                };
                NpcBehaviorMember {
                    kind: int("NPCINFO_Behavior_ObjectType"),
                    wait_mode: int("NPCINFO_Behavior_ObjectWaitMode"),
                    wait_time: float("NPCINFO_Behavior_ObjectWaitTime"),
                    expected_time: float("NPCINFO_Behavior_ObjectExpectTime"),
                    parameters: node.get_child_by_name("AAB_NPC_parameters"),
                }
            })
    }
}

#[derive(Debug)]
pub struct NpcBehaviorMember<'a> {
    pub kind: Option<i32>,
    pub wait_mode: Option<i32>,
    pub wait_time: Option<f32>,
    pub expected_time: Option<f32>,
    pub parameters: Option<&'a Pal4Node>,
}

/// PAL4 field monster placement file (`mstInfo.mst`).
#[binrw]
#[brw(little)]
#[derive(Debug, Default)]
pub struct MonsterInfoFile {
    count: u32,

    #[br(count = count)]
    pub data: Vec<MonsterInfo>,
}

/// One field monster spawn entry in `mstInfo.mst`.
#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct MonsterInfo {
    pub name: SizedString,
    pub model_name: SizedString,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub default_visible: i32,
    pub alert_radius: f32,
    /// Radius for alerting nearby monsters (`pal4_dump.exe` `0x433ea6`, MST `+0x38`).
    pub alert_propagation_radius: f32,
    /// Chain-battle (`连战`) pull radius (`pal4_dump.exe` `0x434188` reads
    /// `[MonsterInfo + 0x3c]` as the XZ distance threshold for pulling nearby
    /// monster groups into sequential waves).
    pub chain_radius: f32,
    monster_id_count: u32,
    #[br(count = monster_id_count)]
    pub monster_ids: Vec<i32>,
    pub behavior: Pal4NodeSection,
    pub buffer_cache: Pal4NodeSection,
}

impl MonsterInfo {
    pub fn max_pursuit_speed(&self) -> Option<f32> {
        self.buffer_cache
            .root
            .as_ref()?
            .get_property_by_name("AAB_MST_ESSBEH_max_pursuit_speed")?
            .f32()
    }

    pub fn script_func(&self) -> Option<Cow<'_, str>> {
        self.buffer_cache
            .root
            .as_ref()?
            .get_property_by_name("AAB_MST_ESSBEH_script_func")?
            .string()
    }

    /// Authored 0-based combat formation slot (`0..6`) for monster `index`
    /// (`AAB_MST_ESSBEH_combat_pos_{index}`, read at `pal4_dump.exe` `0x433f69`).
    pub fn combat_pos(&self, index: usize) -> Option<i32> {
        let key = format!("AAB_MST_ESSBEH_combat_pos_{}", index);
        self.buffer_cache
            .root
            .as_ref()?
            .get_property_by_name(&key)?
            .i32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::Pal4NodePropertyValue;
    use binrw::BinRead;
    use std::io::Cursor;
    use std::path::Path;

    #[test]
    fn mode_zero_members_keep_file_order_and_do_not_fabricate_wait_values() {
        let object = |kind| {
            Box::new(Pal4Node {
                name: "NPCINFO_Behavior_Object".into(),
                property_count: 1,
                properties: vec![Pal4NodeProperty::Int(Pal4NodePropertyValue {
                    name: "NPCINFO_Behavior_ObjectType".into(),
                    value: kind,
                })],
                children_count: 0,
                children: vec![],
            })
        };
        let group = Pal4Node {
            name: "NPCINFO_Behavior_Group".into(),
            property_count: 0,
            properties: vec![],
            children_count: 3,
            children: vec![object(3), object(0), object(3)],
        };
        let group = NpcModeZeroGroup {
            condition: None,
            path_name: None,
            node: &group,
        };
        let members: Vec<_> = group
            .members()
            .map(|member| {
                (
                    member.kind,
                    member.wait_mode,
                    member.wait_time,
                    member.expected_time,
                )
            })
            .collect();
        assert_eq!(
            members,
            [
                (Some(3), None, None, None),
                (Some(0), None, None, None),
                (Some(3), None, None, None),
            ]
        );
    }

    #[test]
    fn pathway_geometry_is_optional_and_preserves_authored_point_order() {
        let mut bytes = Vec::new();
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(b"1\0");
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(5u32.to_le_bytes());
        bytes.extend(b"4100\0");
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(30.0f32.to_le_bytes());
        bytes.push(1);
        bytes.extend(2u32.to_le_bytes());
        for coordinate in [1.0f32, 2.0, -3.0, 4.0, -5.0, 6.0] {
            bytes.extend(coordinate.to_le_bytes());
        }

        let mut cursor = Cursor::new(&bytes);
        let paths = NpcPathwayFile::read(&mut cursor).unwrap().pathways;
        assert_eq!(cursor.position() as usize, bytes.len());
        assert_eq!(paths[0].name.to_string().unwrap(), "1");
        assert!(paths[0].geometry.is_none());
        assert_eq!(paths[1].name.to_string().unwrap(), "4100");
        let geometry = paths[1].geometry.as_ref().unwrap();
        assert_eq!(geometry.radius, 30.0);
        assert_eq!(geometry.closed, 1);
        assert_eq!(geometry.points, [[1.0, 2.0, -3.0], [4.0, -5.0, 6.0]]);
    }

    #[test]
    #[ignore = "requires unpacked original PAL4 scene data; set PAL4_ASSET_ROOT"]
    fn q09y_npcs_resolve_the_same_authored_open_path() {
        let root = std::env::var_os("PAL4_ASSET_ROOT").unwrap();
        let block = Path::new(&root).join("gamedata/scenedata/scenedata/Q09/Q09Y");
        let input = std::fs::read(block.join("pathway.pwy")).unwrap();
        let mut cursor = Cursor::new(&input);
        let file = NpcPathwayFile::read(&mut cursor).unwrap();
        assert_eq!(cursor.position(), input.len() as u64);
        assert_eq!(file.pathways.len(), 11);
        let roster = std::fs::read(block.join("npcInfo.npc")).unwrap();
        let roster = NpcInfoFile::read(&mut Cursor::new(roster)).unwrap();

        for (name, mode) in [("4104", 0), ("4102", 2)] {
            let npc = roster
                .data
                .iter()
                .find(|npc| npc.name.to_string().unwrap() == name)
                .unwrap();
            let behavior = npc.behaviour.root.as_ref().unwrap();
            let group = behavior
                .get_child_by_name("NPCINFO_Behavior_Group")
                .unwrap();
            if name == "4104" {
                let mut groups = npc.mode_zero_groups();
                let mode_zero = groups.next().unwrap();
                assert!(groups.next().is_none());
                assert_eq!(mode_zero.condition, Some(-1));
                assert_eq!(mode_zero.path_name.unwrap().to_string().unwrap(), "4100");
                let mut members = mode_zero.members();
                let member = members.next().unwrap();
                assert!(members.next().is_none());
                assert_eq!(member.kind, Some(0));
                assert_eq!(member.wait_mode, Some(3));
                assert_eq!(member.wait_time, Some(5.0));
                assert_eq!(member.expected_time, Some(25.0));
                assert_eq!(
                    member
                        .parameters
                        .unwrap()
                        .get_property_by_name("AABPedestrian_NPC_walk_pathfollow")
                        .unwrap()
                        .i32(),
                    Some(0)
                );
            } else {
                assert!(npc.mode_zero_groups().next().is_none());
            }
            let path_name = group
                .get_property_by_name("NPCINFO_Behavior_GroupPathWayID")
                .unwrap()
                .string()
                .unwrap();
            assert_eq!(
                group
                    .get_property_by_name("NPCINFO_Behavior_GroupMode")
                    .unwrap()
                    .i32(),
                Some(mode)
            );
            assert_eq!(path_name, "4100");
            let path = file
                .pathways
                .iter()
                .find(|path| path.name.to_string().unwrap() == path_name)
                .unwrap()
                .geometry
                .as_ref()
                .unwrap();
            assert_eq!(path.closed, 0);
            assert_eq!(path.radius, 30.0);
            assert_eq!(
                path.points,
                [
                    [-3224.3086, 220.07616, -325.36707],
                    [-3303.5344, 220.07616, -256.09842],
                    [-3300.9763, 220.0762, -416.8427],
                ]
            );
        }
    }

    #[test]
    fn parses_real_pal4_mst_info_when_present() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let path =
            Path::new(&home).join("data/PAL4/gamedata/scenedata/scenedata/m01/1/mstInfo.mst");
        if !path.exists() {
            return;
        }
        let bytes = std::fs::read(&path).unwrap();
        let mut cursor = Cursor::new(&bytes);
        let parsed = MonsterInfoFile::read(&mut cursor).unwrap();
        assert_eq!(cursor.position() as usize, bytes.len());
        assert_eq!(parsed.data.len(), 8);
        assert_eq!(parsed.data[0].name.to_string().unwrap(), "m01-01-01");
        assert_eq!(parsed.data[0].model_name.to_string().unwrap(), "401");
        assert_eq!(parsed.data[0].monster_ids, vec![2501, 2501]);
    }
}
