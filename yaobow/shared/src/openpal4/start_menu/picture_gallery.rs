use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    input::{InputEngine, Key},
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree, UiVisual},
};
use radiance_scripting::{
    comdef::services::{ISprite, IUiLayoutHandle},
    services::sprite::SpriteUploader,
};

use crate::{
    loaders::cegui::{
        layout::parse_image_ref,
        ui_tree::{build_ui_tree, layout_visual, set_node_sprite},
    },
    openpal4::{asset_loader::AssetLoader, gameplay::GameplayCatalog, native_ui::Sprite},
};

use super::{IPal4Service, Pal4Service, fit, play_button_click};

const PREVIEW_LAYOUT: &str = "/gamedata/ui/layouts/picturePreviewWindow.xml";
const VIEWER_LAYOUT: &str = "/gamedata/ui/layouts/PictureViewWindow.xml";
const THUMBNAILS: usize = 10;
const COLUMNS: usize = 5;

type ThumbnailSlots = [Option<(u32, usize)>; THUMBNAILS];

#[derive(Default)]
enum Screen {
    #[default]
    Closed,
    Preview(Option<usize>),
    Viewer {
        index: usize,
        image: ComRc<ISprite>,
    },
}

pub(super) struct PictureGallery {
    loader: Rc<AssetLoader>,
    catalog: Rc<GameplayCatalog>,
    uploader: SpriteUploader,
    preview_layout: ComRc<IUiLayoutHandle>,
    viewer_layout: ComRc<IUiLayoutHandle>,
    preview: UiTree,
    viewer: UiTree,
    slots: ThumbnailSlots,
    mask: UiVisual,
    last_pointer: Option<[f32; 2]>,
    pressed_slot: Option<usize>,
    viewer_focus: Option<Key>,
    screen: Screen,
}

impl PictureGallery {
    pub(super) fn load(service: &ComRc<IPal4Service>) -> Result<Self> {
        let (loader, uploader) = service.inner::<Pal4Service>().title_picture_assets()?;
        let catalog = loader.gameplay_catalog()?;
        let preview_layout = service
            .open_layout(PREVIEW_LAYOUT)
            .context(PREVIEW_LAYOUT)?;
        let viewer_layout = service.open_layout(VIEWER_LAYOUT).context(VIEWER_LAYOUT)?;
        let (preview, slots, mask) = build_preview(&preview_layout, &catalog)?;
        let viewer = build_gallery_tree(&viewer_layout, "Image");
        ensure!(
            viewer.find("Image").is_some(),
            "missing viewer Image widget"
        );
        Ok(Self {
            loader,
            catalog,
            uploader,
            preview_layout,
            viewer_layout,
            preview,
            viewer,
            slots,
            mask,
            last_pointer: None,
            pressed_slot: None,
            viewer_focus: None,
            screen: Screen::Closed,
        })
    }

    pub(super) fn is_open(&self) -> bool {
        !matches!(self.screen, Screen::Closed)
    }

    pub(super) fn open(&mut self) {
        self.show_preview(0);
    }

    fn show_preview(&mut self, slot: usize) {
        self.screen = Screen::Preview(preview_slot(&self.slots, slot));
        self.last_pointer = None;
        self.pressed_slot = None;
    }

    fn show_picture(&mut self, index: usize) {
        let row = &self.catalog.picture_previews[index];
        let path = picture_path(&row.file);
        let result = (|| -> Result<_> {
            let bytes = self.loader.vfs().read_to_end(&path)?;
            let rgba = image::load_from_memory(&bytes)?.to_rgba8();
            let (width, height) = rgba.dimensions();
            self.uploader
                .upload(rgba.into_raw(), width, height)
                .context("could not queue picture texture")
        })();
        match result {
            Ok(image) => {
                if !matches!(self.screen, Screen::Viewer { .. }) {
                    self.viewer_focus = None;
                }
                self.screen = Screen::Viewer { index, image };
            }
            Err(error) => log::warn!("PAL4 picture gallery {path}: {error:#}"),
        }
    }

    pub(super) fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        service: &ComRc<IPal4Service>,
        input: &dyn InputEngine,
    ) {
        let pressed = |key| input.get_key_state(key).pressed();
        let pointer = UiPointer::sample_host(ui);
        match &self.screen {
            Screen::Closed => {}
            Screen::Preview(selected) => {
                if pressed(Key::Escape) {
                    self.screen = Screen::Closed;
                    return;
                }
                let (fitted, scale) = fit(ui, &self.preview_layout);
                if scale <= 0. {
                    return;
                }
                let origin = [fitted.x, fitted.y];
                let hovered = self.slots.iter().position(|slot| {
                    slot.and_then(|(id, _)| self.preview.screen_rect(id, origin, scale))
                        .is_some_and(|rect| pointer.over(rect))
                });
                let mut selected = *selected;
                let position = [pointer.x, pointer.y];
                if self.last_pointer.is_some_and(|last| last != position) && hovered.is_some() {
                    selected = hovered;
                }
                self.last_pointer = Some(position);
                let clicked = click_thumbnail(&mut self.pressed_slot, hovered, pointer);
                if let Some(slot) = selected {
                    for key in [Key::Left, Key::Right, Key::Up, Key::Down] {
                        if pressed(key) {
                            selected = step_preview(slot, key)
                                .filter(|&slot| self.slots[slot].is_some())
                                .or(selected);
                            break;
                        }
                    }
                }
                for (slot, entry) in self.slots.iter().enumerate() {
                    if let Some((id, _)) = entry {
                        let overlay = if Some(slot) == selected {
                            self.mask.clone()
                        } else {
                            UiVisual::None
                        };
                        self.preview.set_overlay(*id, overlay);
                    }
                }
                if let Some(node) = self.preview.find_mut("StaticInfo") {
                    node.caption = selected
                        .and_then(|slot| self.slots[slot])
                        .map(|(_, index)| self.catalog.picture_previews[index].description.clone());
                }
                self.screen = Screen::Preview(selected);
                let events = self.preview.render(ui, origin, scale, pointer);
                if let Some(id) = events.iter().find_map(|event| match event {
                    UiEvent::Clicked { id, name } if name == "BtnClose" => Some(*id),
                    _ => None,
                }) {
                    play_button_click(&self.preview_layout, id, service);
                    self.screen = Screen::Closed;
                } else if let Some((_, index)) = (if pressed(Key::Enter) {
                    selected
                } else {
                    clicked
                })
                .and_then(|slot| self.slots[slot])
                {
                    self.show_picture(index);
                }
            }
            Screen::Viewer { index, image } => {
                let index = *index;
                if pressed(Key::Escape) {
                    self.show_preview(index);
                    return;
                }
                let (fitted, scale) = fit(ui, &self.viewer_layout);
                if scale <= 0. {
                    return;
                }
                let [previous, next] = viewer_neighbors(index, self.catalog.picture_previews.len());
                if let Some(node) = self.viewer.find_mut("Image") {
                    node.visual =
                        Sprite::from_parts(image.com_id(), [0., 0., 1., 1.]).to_ui_visual();
                }
                if pressed(Key::Left) || pressed(Key::Right) {
                    self.viewer_focus = match self.viewer_focus.unwrap_or(Key::Right) {
                        Key::Left if next.is_some() => Some(Key::Right),
                        Key::Right if previous.is_some() => Some(Key::Left),
                        _ => self.viewer_focus,
                    };
                }
                for (key, name, neighbor) in [
                    (Key::Left, "BtnLeft", previous),
                    (Key::Right, "BtnRight", next),
                ] {
                    if let Some(node) = self.viewer.find_mut(name) {
                        node.enabled = neighbor.is_some();
                        node.focused = self.viewer_focus == Some(key);
                    }
                }
                for event in self.viewer.render(ui, [fitted.x, fitted.y], scale, pointer) {
                    let UiEvent::Clicked { id, name } = event else {
                        continue;
                    };
                    play_button_click(&self.viewer_layout, id, service);
                    match name.as_str() {
                        "BtnClose" => self.show_preview(index),
                        "BtnLeft" => {
                            if let Some(previous) = previous {
                                self.show_picture(previous);
                            }
                        }
                        "BtnRight" => {
                            if let Some(next) = next {
                                self.show_picture(next);
                            }
                        }
                        _ => continue,
                    }
                    return;
                }
                if pressed(Key::Enter) {
                    let focus = self.viewer_focus.unwrap_or(Key::Right);
                    if let Some(neighbor) = if focus == Key::Left { previous } else { next } {
                        self.show_picture(neighbor);
                    }
                }
            }
        }
    }
}

fn picture_path(file: &str) -> String {
    format!("/gamedata/ui/picture/{file}")
}

fn click_thumbnail(
    pressed: &mut Option<usize>,
    hovered: Option<usize>,
    pointer: UiPointer,
) -> Option<usize> {
    if pointer.clicked {
        *pressed = hovered;
    }
    if pointer.down {
        return None;
    }
    pressed.take().filter(|&slot| hovered == Some(slot))
}

fn preview_slot(slots: &ThumbnailSlots, cursor: usize) -> Option<usize> {
    slots
        .get(cursor)
        .is_some_and(Option::is_some)
        .then_some(cursor)
        .or_else(|| slots[0].is_some().then_some(0))
}

fn viewer_neighbors(index: usize, count: usize) -> [Option<usize>; 2] {
    [
        index.checked_sub(1),
        (index + 1 < count).then_some(index + 1),
    ]
}

fn step_preview(slot: usize, key: Key) -> Option<usize> {
    match key {
        Key::Left => slot.checked_sub(1),
        Key::Right if slot + 1 < THUMBNAILS => Some(slot + 1),
        Key::Up => slot.checked_sub(COLUMNS),
        Key::Down if slot + COLUMNS < THUMBNAILS => Some(slot + COLUMNS),
        _ => None,
    }
}

fn build_preview(
    layout: &ComRc<IUiLayoutHandle>,
    catalog: &GameplayCatalog,
) -> Result<(UiTree, ThumbnailSlots, UiVisual)> {
    let mut tree = build_gallery_tree(layout, "StaticInfo");
    let mask = tree
        .find_mut("ImgSelectMask")
        .context("missing ImgSelectMask")?;
    mask.visible = false;
    let mask = mask.visual.clone();
    ensure!(!mask.is_empty(), "missing picture selection mask art");
    let mut slots = [None; THUMBNAILS];
    for (slot, entry) in slots.iter_mut().enumerate() {
        let name = format!("Img{}", slot + 1);
        let Some(id) = tree.find_id(&name) else {
            anyhow::bail!("missing preview widget {name}");
        };
        let row = catalog
            .picture_previews
            .iter()
            .position(|row| row.id == 100 + slot as i32);
        if let Some(index) = row {
            let thumbnail = &catalog.picture_previews[index].thumbnail;
            ensure!(
                set_node_sprite(&mut tree, layout, &name, 0, "biaoti20", thumbnail),
                "missing thumbnail art biaoti20/{thumbnail}"
            );
            *entry = Some((id, index));
        } else {
            tree.set_visible(id, false);
        }
    }
    Ok((tree, slots, mask))
}

fn build_gallery_tree(layout: &ComRc<IUiLayoutHandle>, dynamic: &str) -> UiTree {
    let tree = build_ui_tree(layout);
    let mut nodes = tree.roots().to_vec();
    for id in 0..layout.window_count() {
        let name = layout.window_name(id);
        if tree.node(id as u32).is_some() {
            continue;
        }
        let background = ["olBackgroundImage", "BackgroundImage"]
            .iter()
            .find_map(|prop| parse_image_ref(layout.window_property(id, prop)));
        if name != dynamic && background.is_none() {
            continue;
        }
        let mut parent = id;
        let mut hidden = false;
        while parent >= 0 {
            hidden |= layout
                .window_property(parent, "Visible")
                .eq_ignore_ascii_case("false");
            parent = layout.window_parent(parent);
        }
        if hidden && name != dynamic {
            continue;
        }
        let mut node = UiNode::new(
            id as u32,
            name,
            UiRect::new(
                layout.window_rect(id, 0),
                layout.window_rect(id, 1),
                layout.window_rect(id, 2),
                layout.window_rect(id, 3),
            ),
            ControlKind::Static,
        );
        node.visible = !hidden;
        if let Some(reference) = background {
            node.visual = layout_visual(layout, &reference.set, &reference.image);
        }
        node.caption_style.color = std::array::from_fn(|i| layout.window_text_color(id, i as i32));
        nodes.push(node);
    }
    // The draw list omits empty placeholders; place them back at their XML depth and z-order.
    nodes.sort_by_cached_key(|node| {
        let mut order = Vec::new();
        let mut id = node.id as i32;
        while id >= 0 {
            order.push((
                layout
                    .window_property(id, "AlwaysOnTop")
                    .eq_ignore_ascii_case("true"),
                id,
            ));
            id = layout.window_parent(id);
        }
        order.reverse();
        order
    });
    UiTree::from_roots(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_gallery_restores_viewer_ordinal_and_does_not_wrap() {
        let mut slots = [None; THUMBNAILS];
        slots[0] = Some((12, 2));
        slots[7] = Some((19, 0));
        assert_eq!(preview_slot(&slots, 7), Some(7));
        assert_eq!(preview_slot(&slots, 10), Some(0));
        assert_eq!(preview_slot(&slots, 1), Some(0));
        slots[0] = None;
        assert_eq!(preview_slot(&slots, 0), None);
        assert_eq!(step_preview(4, Key::Right), Some(5));
        assert_eq!(step_preview(7, Key::Up), Some(2));
        assert_eq!(step_preview(4, Key::Down), Some(9));
        assert_eq!(step_preview(9, Key::Right), None);
        assert_eq!(viewer_neighbors(0, 10), [None, Some(1)]);
        assert_eq!(viewer_neighbors(9, 10), [Some(8), None]);
    }

    #[test]
    fn picture_gallery_thumbnail_activates_on_release_over_the_pressed_slot() {
        let mut pressed = None;
        let down = UiPointer::new([0., 0.], true, true);
        let up = UiPointer::default();
        assert_eq!(click_thumbnail(&mut pressed, Some(2), down), None);
        assert_eq!(click_thumbnail(&mut pressed, Some(3), up), None);
        assert_eq!(click_thumbnail(&mut pressed, Some(2), up), None);
        assert_eq!(click_thumbnail(&mut pressed, Some(2), down), None);
        assert_eq!(click_thumbnail(&mut pressed, Some(2), up), Some(2));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_picture_gallery_binds_archived_art_and_authored_windows() {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::object_blend::tests::eft_fixture_loader,
        };
        use radiance_scripting::services::ImguiTextureCache;
        use std::{cell::RefCell, path::PathBuf};

        let data = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let vfs =
            ["ui", "database"]
                .into_iter()
                .fold(mini_fs::MiniFs::new(false), |vfs, archive| {
                    vfs.mount(
                        &format!("/gamedata/{archive}"),
                        packfs::cpk::CpkFs::new(data.join(format!("{archive}.cpk"))).unwrap(),
                    )
                });
        let loader = eft_fixture_loader(vfs);
        let catalog = loader.gameplay_catalog().unwrap();
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            loader.component_factory(),
        )));
        let preview =
            UiLayoutHandle::try_create(loader.vfs(), PREVIEW_LAYOUT, cache.clone()).unwrap();
        let viewer = UiLayoutHandle::try_create(loader.vfs(), VIEWER_LAYOUT, cache).unwrap();
        let (tree, slots, mask) = build_preview(&preview, &catalog).unwrap();
        assert!(!mask.is_empty());
        assert!(!tree.find("StaticInfo").unwrap().visible);
        assert_eq!(catalog.picture_previews.len(), 10);
        for (slot, entry) in slots.into_iter().enumerate() {
            let (node, index) = entry.unwrap();
            let row = &catalog.picture_previews[index];
            assert_eq!(index, slot);
            assert_eq!(row.id, 100 + slot as i32);
            assert_eq!(row.thumbnail, format!("{:02}", slot + 1));
            assert!(!row.description.is_empty());
            assert_eq!(tree.node(node).unwrap().name, format!("Img{}", slot + 1));
            let bytes = loader.vfs().read_to_end(&picture_path(&row.file)).unwrap();
            let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(image.dimensions(), (594, 446));
        }
        let viewer = build_gallery_tree(&viewer, "Image");
        let image = viewer.find("Image").unwrap();
        assert_eq!(
            [
                image.rect.x,
                image.rect.y,
                image.rect.width,
                image.rect.height
            ],
            [95., 87., 598., 447.]
        );
        for name in ["BtnLeft", "BtnRight", "BtnClose", "shangkuang"] {
            assert!(viewer.find(name).is_some(), "{name}");
        }
    }
}
