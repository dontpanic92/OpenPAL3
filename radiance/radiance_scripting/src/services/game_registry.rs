use crosscom::ComRc;

use crate::comdef::services::{IGameRegistry, IGameRegistryImpl};

#[derive(Clone, Copy)]
struct GameInfo {
    ordinal: i32,
    full_name: &'static str,
    config_key: &'static str,
    default_asset_path: &'static str,
}

const GAMES: &[GameInfo] = &[
    GameInfo {
        ordinal: 0,
        full_name: "仙剑奇侠传三",
        config_key: "pal3",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\PAL3",
    },
    GameInfo {
        ordinal: 1,
        full_name: "仙剑奇侠传三外传",
        config_key: "pal3a",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\PAL3A",
    },
    GameInfo {
        ordinal: 2,
        full_name: "仙剑奇侠传四",
        config_key: "pal4",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\PAL4",
    },
    GameInfo {
        ordinal: 3,
        full_name: "仙剑奇侠传五",
        config_key: "pal5",
        default_asset_path: "F:\\PAL5\\",
    },
    GameInfo {
        ordinal: 4,
        full_name: "仙剑奇侠传五前传",
        config_key: "pal5q",
        default_asset_path: "F:\\PAL5Q\\",
    },
    GameInfo {
        ordinal: 5,
        full_name: "轩辕剑五",
        config_key: "swd5",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\SWD5",
    },
    GameInfo {
        ordinal: 6,
        full_name: "轩辕剑外传 汉之云",
        config_key: "swdhc",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\SWDHC",
    },
    GameInfo {
        ordinal: 7,
        full_name: "轩辕剑外传 云之遥",
        config_key: "swdcf",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\SWDCF",
    },
    GameInfo {
        ordinal: 8,
        full_name: "古剑奇谭",
        config_key: "gujian",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\Gujian",
    },
    GameInfo {
        ordinal: 9,
        full_name: "古剑奇谭二",
        config_key: "gujian2",
        default_asset_path: "F:\\SteamLibrary\\steamapps\\common\\Gujian2",
    },
];

pub struct GameRegistry {
    ordinals: Vec<i32>,
}

ComObject_GameRegistry!(super::GameRegistry);

impl GameRegistry {
    pub fn create() -> ComRc<IGameRegistry> {
        Self::for_config_keys(GAMES.iter().map(|game| game.config_key))
    }

    pub fn for_config_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> ComRc<IGameRegistry> {
        let ordinals = keys
            .into_iter()
            .filter_map(|key| GAMES.iter().find(|game| game.config_key == key))
            .map(|game| game.ordinal)
            .collect();
        ComRc::from_object(Self { ordinals })
    }
}

impl IGameRegistryImpl for GameRegistry {
    fn count(&self) -> i32 {
        self.ordinals.len() as i32
    }

    fn game_at(&self, index: i32) -> i32 {
        self.ordinals.get(index as usize).copied().unwrap_or(-1)
    }

    fn full_name(&self, game: i32) -> &str {
        find(game).map(|g| g.full_name).unwrap_or("")
    }
    fn config_key(&self, game: i32) -> &str {
        find(game).map(|g| g.config_key).unwrap_or("")
    }
    fn default_asset_path(&self, game: i32) -> &str {
        find(game).map(|g| g.default_asset_path).unwrap_or("")
    }
}

fn find(ordinal: i32) -> Option<&'static GameInfo> {
    GAMES.iter().find(|game| game.ordinal == ordinal)
}

/// Translate the canonical script-facing ordinal to the config key
/// understood by `IConfigService` / `shared::GameType::from_config_key`.
///
/// Single source of truth — both `yaobow` and `yaobow_editor` use this.
pub fn ordinal_to_config_key(ordinal: i32) -> Option<&'static str> {
    find(ordinal).map(|g| g.config_key)
}

/// Look up the registry's per-game dev default asset path by config
/// key (the same key `shared::GameType::config_key` returns).
///
/// Lets the native CLI direct-boot path reuse the registry's per-title
/// paths instead of maintaining a second, divergent hardcoded table.
pub fn default_asset_path_for_config_key(config_key: &str) -> Option<&'static str> {
    GAMES
        .iter()
        .find(|game| game.config_key == config_key)
        .map(|g| g.default_asset_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_preserves_canonical_ordinals() {
        let games = GameRegistry::for_config_keys(["pal4", "swdcf"]);
        assert_eq!(games.count(), 2);
        assert_eq!(games.game_at(0), 2);
        assert_eq!(games.game_at(1), 7);
        assert_eq!(games.game_at(2), -1);
        assert_eq!(games.config_key(games.game_at(1)), "swdcf");
    }
}
