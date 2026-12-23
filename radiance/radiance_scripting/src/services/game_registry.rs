use crosscom::ComRc;

use crate::comdef::services::{IGameRegistry, IGameRegistryImpl};

/// A single host-supplied title entry exposed to scripts via [`IGameRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameRegistryEntry {
    pub ordinal: i32,
    pub full_name: &'static str,
    pub config_key: &'static str,
    pub default_asset_path: &'static str,
}

/// Generic data-driven [`IGameRegistry`] implementation backed by host-supplied
/// entries. `radiance_scripting` itself owns no hardcoded game catalog.
pub struct GameRegistry {
    entries: Vec<GameRegistryEntry>,
}

ComObject_GameRegistry!(super::GameRegistry);

impl GameRegistry {
    pub fn empty() -> ComRc<IGameRegistry> {
        ComRc::from_object(Self {
            entries: Vec::new(),
        })
    }

    pub fn from_entries(
        entries: impl IntoIterator<Item = GameRegistryEntry>,
    ) -> ComRc<IGameRegistry> {
        ComRc::from_object(Self {
            entries: entries.into_iter().collect(),
        })
    }

    fn find(&self, ordinal: i32) -> Option<&GameRegistryEntry> {
        self.entries.iter().find(|entry| entry.ordinal == ordinal)
    }
}

impl IGameRegistryImpl for GameRegistry {
    fn count(&self) -> i32 {
        self.entries.len() as i32
    }

    fn game_at(&self, index: i32) -> i32 {
        self.entries
            .get(index as usize)
            .map(|entry| entry.ordinal)
            .unwrap_or(-1)
    }

    fn full_name(&self, game: i32) -> &str {
        self.find(game).map(|g| g.full_name).unwrap_or("")
    }

    fn config_key(&self, game: i32) -> &str {
        self.find(game).map(|g| g.config_key).unwrap_or("")
    }

    fn default_asset_path(&self, game: i32) -> &str {
        self.find(game).map(|g| g.default_asset_path).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_entries_preserves_host_ordinals() {
        let games = GameRegistry::from_entries([
            GameRegistryEntry {
                ordinal: 2,
                full_name: "Alpha",
                config_key: "alpha",
                default_asset_path: "/alpha",
            },
            GameRegistryEntry {
                ordinal: 7,
                full_name: "Beta",
                config_key: "beta",
                default_asset_path: "/beta",
            },
        ]);
        assert_eq!(games.count(), 2);
        assert_eq!(games.game_at(0), 2);
        assert_eq!(games.game_at(1), 7);
        assert_eq!(games.game_at(2), -1);
        assert_eq!(games.config_key(games.game_at(1)), "beta");
        assert_eq!(games.full_name(2), "Alpha");
        assert_eq!(games.default_asset_path(7), "/beta");
        assert_eq!(games.config_key(99), "");
    }

    #[test]
    fn empty_registry_has_zero_entries() {
        let games = GameRegistry::empty();
        assert_eq!(games.count(), 0);
        assert_eq!(games.game_at(0), -1);
        assert_eq!(games.config_key(0), "");
    }
}
