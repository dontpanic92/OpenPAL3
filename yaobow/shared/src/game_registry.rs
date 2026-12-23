use crosscom::ComRc;
use radiance_scripting::comdef::services::IGameRegistry;
use radiance_scripting::services::{GameRegistry, GameRegistryEntry};

use crate::GameType;

impl GameType {
    /// Stable script-facing ordinal (`0..=9`), independent of compiled
    /// feature flags.
    pub fn ordinal(self) -> i32 {
        match self {
            Self::PAL3 => 0,
            Self::PAL3A => 1,
            Self::PAL4 => 2,
            Self::PAL5 => 3,
            Self::PAL5Q => 4,
            Self::SWD5 => 5,
            Self::SWDHC => 6,
            Self::SWDCF => 7,
            Self::Gujian => 8,
            Self::Gujian2 => 9,
        }
    }

    pub fn from_ordinal(ordinal: i32) -> Option<Self> {
        match ordinal {
            0 => Some(Self::PAL3),
            1 => Some(Self::PAL3A),
            2 => Some(Self::PAL4),
            3 => Some(Self::PAL5),
            4 => Some(Self::PAL5Q),
            5 => Some(Self::SWD5),
            6 => Some(Self::SWDHC),
            7 => Some(Self::SWDCF),
            8 => Some(Self::Gujian),
            9 => Some(Self::Gujian2),
            _ => None,
        }
    }

    /// Default developer asset path for this title.
    pub fn default_asset_path(self) -> &'static str {
        match self {
            Self::PAL3 => "F:\\SteamLibrary\\steamapps\\common\\PAL3",
            Self::PAL3A => "F:\\SteamLibrary\\steamapps\\common\\PAL3A",
            Self::PAL4 => "F:\\SteamLibrary\\steamapps\\common\\PAL4",
            Self::PAL5 => "F:\\PAL5\\",
            Self::PAL5Q => "F:\\PAL5Q\\",
            Self::SWD5 => "F:\\SteamLibrary\\steamapps\\common\\SWD5",
            Self::SWDHC => "F:\\SteamLibrary\\steamapps\\common\\SWDHC",
            Self::SWDCF => "F:\\SteamLibrary\\steamapps\\common\\SWDCF",
            Self::Gujian => "F:\\SteamLibrary\\steamapps\\common\\Gujian",
            Self::Gujian2 => "F:\\SteamLibrary\\steamapps\\common\\Gujian2",
        }
    }

    fn registry_entry(self) -> GameRegistryEntry {
        GameRegistryEntry {
            ordinal: self.ordinal(),
            full_name: self.full_name(),
            config_key: self.config_key(),
            default_asset_path: self.default_asset_path(),
        }
    }
}

/// Build an [`IGameRegistry`] containing all 10 Yaobow titles in canonical
/// ordinal order (`0..=9`).
pub fn create_all() -> ComRc<IGameRegistry> {
    for_games(GameType::all().iter().copied())
}

/// Build an [`IGameRegistry`] containing only the specified titles while
/// preserving their canonical ordinals.
pub fn for_games(games: impl IntoIterator<Item = GameType>) -> ComRc<IGameRegistry> {
    GameRegistry::from_entries(games.into_iter().map(GameType::registry_entry))
}

/// Build an [`IGameRegistry`] filtered by config key while preserving
/// canonical ordinals.
pub fn for_config_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> ComRc<IGameRegistry> {
    for_games(keys.into_iter().filter_map(GameType::from_config_key))
}

/// Translate the canonical script-facing ordinal to the config key
/// understood by `IConfigService` / [`GameType::from_config_key`].
pub fn ordinal_to_config_key(ordinal: i32) -> Option<&'static str> {
    GameType::from_ordinal(ordinal).map(|game| game.config_key())
}

/// Look up a title's default asset path by config key.
pub fn default_asset_path_for_config_key(config_key: &str) -> Option<&'static str> {
    GameType::from_config_key(config_key).map(GameType::default_asset_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ordinals_match_all_titles() {
        let games = create_all();
        assert_eq!(games.count(), 10);
        for (idx, game) in GameType::all().iter().copied().enumerate() {
            assert_eq!(game.ordinal(), idx as i32);
            assert_eq!(GameType::from_ordinal(idx as i32), Some(game));
            assert_eq!(games.game_at(idx as i32), idx as i32);
            assert_eq!(games.config_key(idx as i32), game.config_key());
            assert_eq!(games.full_name(idx as i32), game.full_name());
            assert_eq!(
                games.default_asset_path(idx as i32),
                game.default_asset_path()
            );
        }
        assert_eq!(games.game_at(10), -1);
    }

    #[test]
    fn filtering_preserves_canonical_ordinals() {
        let games = for_config_keys(["pal4", "swdcf"]);
        assert_eq!(games.count(), 2);
        assert_eq!(games.game_at(0), 2);
        assert_eq!(games.game_at(1), 7);
        assert_eq!(games.game_at(2), -1);
        assert_eq!(games.config_key(games.game_at(1)), "swdcf");
        assert_eq!(ordinal_to_config_key(2), Some("pal4"));
        assert_eq!(ordinal_to_config_key(99), None);
    }
}
