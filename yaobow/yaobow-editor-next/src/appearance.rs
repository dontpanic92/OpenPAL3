use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::{Context as _, Result};
use gpui::{Anchor, App, IntoElement};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollbarMode,
    theme::{Theme, ThemeConfig, ThemeMode, ThemeRegistry},
};

use crate::game_library;

const KIT_PALETTES: &[&str] = include!(concat!(env!("OUT_DIR"), "/kit_themes.rs"));

pub fn init(cx: &mut App) {
    for palette in KIT_PALETTES {
        if let Err(error) = ThemeRegistry::global_mut(cx).load_themes_from_str(palette) {
            log::warn!("Could not load a GPUI Kit palette: {error:#}");
        }
    }
    Theme::change(ThemeMode::Dark, None, cx);
    if let Err(error) = restore(cx) {
        log::warn!("Could not restore the editor theme: {error:#}");
    }
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
}

pub fn menu(cx: &App) -> impl IntoElement {
    Button::new("editor-appearance")
        .small()
        .ghost()
        .label(format!("Theme: {}", cx.theme().theme_name()))
        .accessibility_label(format!("Appearance: {}", cx.theme().theme_name()))
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, cx| {
            let current = cx.theme().theme_name();
            ThemeRegistry::global(cx).sorted_themes().into_iter().fold(
                menu.scrollable(true),
                |menu, config| {
                    let checked = config.name == *current;
                    let config = config.clone();
                    menu.item(
                        PopupMenuItem::new(config.name.clone())
                            .checked(checked)
                            .on_click(move |_, _, cx| {
                                apply(&config, cx);
                                if let Err(error) =
                                    preference_path().and_then(|path| save(&path, &config.name))
                                {
                                    log::warn!("Could not save the editor theme: {error:#}");
                                }
                            }),
                    )
                },
            )
        })
}

fn preference_path() -> Result<PathBuf> {
    Ok(game_library::settings_path()?.with_file_name("theme"))
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(name) => Ok(Some(name.trim().to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

fn restore(cx: &mut App) -> Result<()> {
    let Some(name) = read(&preference_path()?)? else {
        return Ok(());
    };
    let config = ThemeRegistry::global(cx)
        .themes()
        .get(name.as_str())
        .cloned()
        .with_context(|| format!("theme {name:?} is not available"))?;
    apply(&config, cx);
    Ok(())
}

fn apply(config: &Rc<ThemeConfig>, cx: &mut App) {
    Theme::update(cx, |theme| {
        // Kit leaves optional fields unchanged when the next palette omits them.
        theme.shadow = config.shadow.unwrap_or(true);
        theme.apply_config(config);
    });
}

fn save(path: &Path, name: &str) -> Result<()> {
    let dir = path
        .parent()
        .context("missing theme preference directory")?;
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{name}")?;
    file.persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_choice_is_replaced_without_touching_the_game_library() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let preference = dir.path().join("theme");
        let library = dir.path().join("games.json");
        fs::write(&library, "[]\n")?;
        assert_eq!(read(&preference)?, None);
        save(&preference, "Default Light")?;
        assert_eq!(read(&preference)?.as_deref(), Some("Default Light"));
        save(&preference, "Tokyo Night")?;
        assert_eq!(read(&preference)?.as_deref(), Some("Tokyo Night"));
        assert_eq!(fs::read_to_string(library)?, "[]\n");
        Ok(())
    }
}
