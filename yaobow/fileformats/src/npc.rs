use std::borrow::Cow;

use binrw::binrw;

use crate::utils::{Pal4NodeSection, SizedString};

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
    use binrw::BinRead;
    use std::io::Cursor;
    use std::path::Path;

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
