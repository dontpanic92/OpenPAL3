//! `Pal3UiAtlas` — bridges PAL3's binary `UI_opt.tli` atlas manifest to
//! the generic `ISprite` layer (`crosscom/idl/scripting_services.idl`).
//!
//! This is a reusable **format adapter**, not a per-screen scene object:
//! it resolves a sprite *name* (the logical path from the manifest) to a
//! generic `ISprite` carved from the atlas page that backs it, loading
//! and caching each page once on demand through a generic
//! `ISpriteService`. Any PAL3 screen authored against `UI_opt.tli`
//! composes itself by name through this.

use std::cell::RefCell;
use std::collections::HashMap;

use crosscom::ComRc;
use radiance_scripting::comdef::services::{IAtlasPage, ISprite, ISpriteService};

use super::comdef::{IPal3UiAtlas, IPal3UiAtlasImpl};
use super::loaders::pos;
use super::loaders::tli::TliDict;

/// Native canvas the original PAL3 cover art was authored against.
const NATIVE_WIDTH: i32 = 800;
const NATIVE_HEIGHT: i32 = 600;

/// Path inside the PAL3 vfs to the atlas-index manifest.
const TLI_PATH: &str = "/basedata/basedata/ui/UILib/UI_opt.tli";
/// PAL3A's atlas-index manifest (`UIArtist.plug`), replacing UI_opt.tli.
const PLUG_PATH: &str = "/basedata/basedata/ui/UIArtist.plug";
/// PAL3A's binary screen-position table (`UIPos.pos`).
const POS_PATH: &str = "/basedata/basedata/ui/UIPos.pos";
/// Directory the manifest's atlas-page references resolve against.
const UILIB_DIR: &str = "/basedata/basedata/ui/UILib/";
const CREDITS_SPRITE: &str = "ui/uilib/zzq.tga";
pub(super) const LIST_SELECTION_SPRITE: &str = "ui/Assistant/Communal/ListBoxSelPic.tga";

/// Which on-disk manifest format backs the atlas. PAL3 ships the text
/// `UI_opt.tli`; PAL3A ships the `UIArtist.plug` variant instead.
#[derive(Copy, Clone, PartialEq)]
pub enum AtlasManifest {
    Tli,
    Plug,
}

pub struct Pal3UiAtlas {
    credits: Option<ComRc<ISprite>>,
    list_selection: Option<ComRc<ISprite>>,
    tli: TliDict,
    positions: HashMap<String, (i32, i32)>,
    /// `lib name (lowercase) -> loaded atlas page` (None once a load
    /// attempt has failed, so we don't retry every lookup).
    pages: RefCell<HashMap<String, Option<ComRc<IAtlasPage>>>>,
}

ComObject_Pal3UiAtlas!(super::Pal3UiAtlas);

impl Pal3UiAtlas {
    /// Build an atlas adapter by parsing `UI_opt.tli` or `UIArtist.plug`
    /// (without `UIPos.pos`).
    pub fn create(
        sprites: ComRc<ISpriteService>,
        manifest_bytes: &[u8],
        kind: AtlasManifest,
    ) -> ComRc<IPal3UiAtlas> {
        Self::create_with_positions(sprites, manifest_bytes, None, kind)
    }

    /// Build an atlas adapter, optionally loading PAL3A's `UIPos.pos`
    /// screen-position table alongside `UIArtist.plug`, **eagerly loading
    /// every distinct atlas page up front**. Eager loading is essential:
    /// the page upload borrows the shared `ImguiTextureCache`, which the
    /// imgui pump holds borrowed for the whole frame during `render`.
    pub fn create_with_positions(
        sprites: ComRc<ISpriteService>,
        manifest_bytes: &[u8],
        pos_bytes: Option<&[u8]>,
        kind: AtlasManifest,
    ) -> ComRc<IPal3UiAtlas> {
        let tli = match kind {
            AtlasManifest::Tli => TliDict::parse(manifest_bytes),
            AtlasManifest::Plug => pos::parse(manifest_bytes),
        };
        let positions = match (kind, pos_bytes) {
            (AtlasManifest::Plug, Some(bytes)) => pos::parse_positions(manifest_bytes, bytes),
            _ => HashMap::new(),
        };
        let mut pages: HashMap<String, Option<ComRc<IAtlasPage>>> = HashMap::new();
        for (lib, _lw, _lh) in tli.distinct_libs() {
            let key = lib.to_lowercase();
            if pages.contains_key(&key) {
                continue;
            }
            pages.insert(key, load_page(&sprites, &lib));
        }
        // The native cover loads this standalone image, absent from UI_opt.tli.
        let credits = (kind == AtlasManifest::Tli)
            .then(|| {
                sprites
                    .load_atlas_page("/basedata/basedata/ui/UILib/zzq.tga")
                    .map(|page| page.sprite(0, 0, 366, 1024))
            })
            .flatten();
        let list_selection = if tli.get(LIST_SELECTION_SPRITE).is_none() {
            let sprite =
                sprites.load_sprite(&format!("/basedata/basedata/{LIST_SELECTION_SPRITE}"));
            if sprite.is_none() {
                log::warn!("Pal3UiAtlas: failed to load {LIST_SELECTION_SPRITE}");
            }
            sprite
        } else {
            None
        };
        log::info!(
            "Pal3UiAtlas: loaded atlas manifest ({} entries, {} atlases, {} UIPos entries)",
            tli.len(),
            pages.len(),
            positions.len()
        );
        ComRc::from_object(Self {
            credits,
            list_selection,
            tli,
            positions,
            pages: RefCell::new(pages),
        })
    }

    /// The vfs path of the atlas-index manifest for the given format.
    pub fn manifest_path(kind: AtlasManifest) -> &'static str {
        match kind {
            AtlasManifest::Tli => TLI_PATH,
            AtlasManifest::Plug => PLUG_PATH,
        }
    }

    /// The vfs path of PAL3A's `UIPos.pos` layout table, if applicable.
    pub fn positions_path(kind: AtlasManifest) -> Option<&'static str> {
        match kind {
            AtlasManifest::Tli => None,
            AtlasManifest::Plug => Some(POS_PATH),
        }
    }

    /// Look up an already-loaded atlas page by `lib` name (populated
    /// eagerly in `create`). Returns `None` for an unknown/failed page —
    /// never loads here, so it is safe to call mid-frame.
    fn page_for(&self, lib: &str) -> Option<ComRc<IAtlasPage>> {
        self.pages
            .borrow()
            .get(&lib.to_lowercase())
            .cloned()
            .flatten()
    }

    fn standalone_sprite(&self, name: &str) -> Option<&ComRc<ISprite>> {
        let name = name.replace('\\', "/");
        if name.eq_ignore_ascii_case(CREDITS_SPRITE) {
            self.credits.as_ref()
        } else if name.eq_ignore_ascii_case(LIST_SELECTION_SPRITE) {
            self.list_selection.as_ref()
        } else {
            None
        }
    }
}

/// Load a single atlas page by manifest `lib` name. PAL3 atlases are
/// referenced with a `.tga` extension in the manifest but several ship
/// only as `.dds` on disk, so try the literal name first and fall back
/// to the `.dds` variant. Runs only from `Pal3UiAtlas::create` (outside
/// any imgui frame).
fn load_page(sprites: &ComRc<ISpriteService>, lib: &str) -> Option<ComRc<IAtlasPage>> {
    let primary = format!("{}{}", UILIB_DIR, lib);
    let page = sprites.load_atlas_page(&primary).or_else(|| {
        let lower = primary.to_ascii_lowercase();
        lower
            .strip_suffix(".tga")
            .map(|stem| format!("{}.dds", stem))
            .and_then(|dds| sprites.load_atlas_page(&dds))
    });
    if page.is_none() {
        log::warn!("Pal3UiAtlas: atlas page {} failed to load", primary);
    }
    page
}

impl IPal3UiAtlasImpl for Pal3UiAtlas {
    fn has_sprite(&self, name: &str) -> bool {
        self.tli.get(name).is_some() || self.standalone_sprite(name).is_some()
    }

    fn sprite(&self, name: &str) -> Option<ComRc<ISprite>> {
        if let Some(sprite) = self.standalone_sprite(name) {
            return Some(sprite.clone());
        }
        let entry = self.tli.get(name)?;
        let page = self.page_for(&entry.lib)?;
        Some(page.sprite(
            entry.orix as i32,
            entry.oriy as i32,
            entry.w as i32,
            entry.h as i32,
        ))
    }

    fn has_position(&self, name: &str) -> bool {
        self.positions.contains_key(&pos::normalize_key(name))
    }

    fn pos_x(&self, name: &str) -> i32 {
        self.positions
            .get(&pos::normalize_key(name))
            .map_or(0, |&(x, _)| x)
    }

    fn pos_y(&self, name: &str) -> i32 {
        self.positions
            .get(&pos::normalize_key(name))
            .map_or(0, |&(_, y)| y)
    }

    fn native_width(&self) -> i32 {
        NATIVE_WIDTH
    }

    fn native_height(&self) -> i32 {
        NATIVE_HEIGHT
    }
}
