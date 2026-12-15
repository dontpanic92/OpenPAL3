use crate::GameType;

/// Per-game party combat animation clip names (`ACT_Attack1..ACT_Win`).
///
/// PAL3 uses its hardcoded `z01..z20` naming; PAL3A loads its renumbered table
/// from `/basedata/basedata/datascript/action.txt` (e.g. `ACT_PreAttack = z03`,
/// `ACT_AttackMove = z04`, `ACT_StartDefence = z061`, `ACT_Defence = z062`,
/// `ACT_DefenceBeAttack = z063`, `ACT_MagicWait = z081`, `ACT_Magic = z08`,
/// `ACT_Dying = z12`, `ACT_Dead = z13`, `ACT_Flee = z14`, `ACT_Win = z15`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CombatActionClips {
    pub attack1: &'static str,
    pub attack2: &'static str,
    pub attack_move: &'static str,
    pub pre_attack: &'static str,
    pub be_attack: &'static str,
    pub magic_wait: &'static str,
    pub magic: &'static str,
    pub skill1: &'static str,
    pub skill2: &'static str,
    pub use_item_recover: &'static str,
    pub use_item_attack: &'static str,
    pub weapon_skill: &'static str,
    pub start_defence: &'static str,
    pub defence: &'static str,
    pub defence_be_attack: &'static str,
    pub dodge: &'static str,
    pub sleep: &'static str,
    pub dying: &'static str,
    pub dead: &'static str,
    pub flee: &'static str,
    pub win: &'static str,
}

impl CombatActionClips {
    pub const PAL3: Self = Self {
        attack1: "z01",
        attack2: "z02",
        attack_move: "z03",
        pre_attack: "z04",
        be_attack: "z05",
        magic_wait: "z061",
        magic: "z06",
        skill1: "z09",
        skill2: "z10",
        use_item_recover: "z11",
        use_item_attack: "z12",
        weapon_skill: "z13",
        start_defence: "z14",
        defence: "z141",
        defence_be_attack: "z142",
        dodge: "z15",
        sleep: "z16",
        dying: "z17",
        dead: "z18",
        flee: "z19",
        win: "z20",
    };

    pub const PAL3A: Self = Self {
        attack1: "z01",
        attack2: "z02",
        attack_move: "z04",
        pre_attack: "z03",
        be_attack: "z05",
        magic_wait: "z081",
        magic: "z08",
        skill1: "z17",
        skill2: "z18",
        use_item_recover: "z09",
        use_item_attack: "z10",
        weapon_skill: "z19",
        start_defence: "z061",
        defence: "z062",
        defence_be_attack: "z063",
        dodge: "z07",
        sleep: "z11",
        dying: "z12",
        dead: "z13",
        flee: "z14",
        win: "z15",
    };

    pub fn for_game(game: GameType) -> Self {
        match game {
            GameType::PAL3A => Self::PAL3A,
            _ => Self::PAL3,
        }
    }
}

impl Default for CombatActionClips {
    fn default() -> Self {
        Self::PAL3
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
    use common::store_ext::StoreExt2;
    use std::rc::Rc;

    #[test]
    fn pal3_and_pal3a_action_clips_match_native_tables() {
        let pal3 = CombatActionClips::for_game(GameType::PAL3);
        let pal3a = CombatActionClips::for_game(GameType::PAL3A);
        assert_eq!(pal3.pre_attack, "z04");
        assert_eq!(pal3.attack_move, "z03");
        assert_eq!(pal3.defence, "z141");
        assert_eq!(pal3.magic_wait, "z061");
        assert_eq!(pal3.win, "z20");

        assert_eq!(pal3a.pre_attack, "z03");
        assert_eq!(pal3a.attack_move, "z04");
        assert_eq!(pal3a.defence, "z062");
        assert_eq!(pal3a.magic_wait, "z081");
        assert_eq!(pal3a.win, "z15");
    }

    #[test]
    #[ignore = "requires original assets via PAL3A_ASSET_PATH"]
    fn shipped_pal3a_action_txt_matches_pal3a_action_clips() {
        let assets = AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        );
        let text = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/datascript/action.txt")
            .unwrap();
        let mut parsed = std::collections::HashMap::new();
        for line in text.lines() {
            let line = line.split(';').next().unwrap_or("").trim();
            if let Some((key, rest)) = line.split_once('$') {
                if let Some((clip, _)) = rest.split_once('&') {
                    parsed.insert(key.trim().to_owned(), clip.trim().to_owned());
                }
            }
        }
        let clips = CombatActionClips::PAL3A;
        let expected = [
            ("ACT_Attack1", clips.attack1),
            ("ACT_Attack2", clips.attack2),
            ("ACT_AttackMove", clips.attack_move),
            ("ACT_PreAttack", clips.pre_attack),
            ("ACT_BeAttack", clips.be_attack),
            ("ACT_MagicWait", clips.magic_wait),
            ("ACT_Magic", clips.magic),
            ("ACT_Skill1", clips.skill1),
            ("ACT_Skill2", clips.skill2),
            ("ACT_UseItemRecover", clips.use_item_recover),
            ("ACT_UseItemAttack", clips.use_item_attack),
            ("ACT_WeaponSkill", clips.weapon_skill),
            ("ACT_StartDefence", clips.start_defence),
            ("ACT_Defence", clips.defence),
            ("ACT_DefenceBeAttack", clips.defence_be_attack),
            ("ACT_Dodge", clips.dodge),
            ("ACT_Sleep", clips.sleep),
            ("ACT_Dying", clips.dying),
            ("ACT_Dead", clips.dead),
            ("ACT_Flee", clips.flee),
            ("ACT_Win", clips.win),
        ];
        for (key, expected_clip) in expected {
            assert_eq!(
                parsed.get(key).map(String::as_str),
                Some(expected_clip),
                "PAL3A action.txt mismatch for {key}"
            );
        }
    }
}
