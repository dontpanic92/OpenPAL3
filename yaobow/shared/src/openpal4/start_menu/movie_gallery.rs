use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    input::{InputEngine, Key},
    ui::{ControlKind, UiEvent, UiPointer, UiTree, UiVisual},
};
use radiance_scripting::comdef::services::{IUiLayoutHandle, IVideoHandle};

use crate::loaders::cegui::ui_tree::layout_visual;

use super::{
    IPal4Service, NativeLayout, Pal4Service, Rect, build_title_tree, fit, play_button_click,
};
use crate::openpal4::gameplay::{GameplayCatalog, MOVIE_PREVIEW_SLOTS, MoviePreview};

const PREVIEW_LAYOUT: &str = "/gamedata/ui/layouts/moviePreviewWindow.xml";
const PLAYER_LAYOUT: &str = "/gamedata/ui/layouts/MoviePlayWindow.xml";

#[derive(Default)]
enum Screen {
    #[default]
    Closed,
    Preview,
    Playing(ComRc<IVideoHandle>),
}

pub(super) struct MovieGallery {
    catalog: Rc<GameplayCatalog>,
    preview_layout: ComRc<IUiLayoutHandle>,
    player_layout: ComRc<IUiLayoutHandle>,
    preview: UiTree,
    player: UiTree,
    slots: Vec<Slot>,
    mask: UiVisual,
    unlocks: u32,
    screen: Screen,
}

struct Slot {
    widget: u32,
    placeholder: UiVisual,
}

fn admitted_movie(catalog: &GameplayCatalog, unlocks: u32, id: usize) -> Option<&MoviePreview> {
    if id >= MOVIE_PREVIEW_SLOTS || unlocks & (1 << id) == 0 {
        return None;
    }
    catalog.movie_previews.get(&(id as i32))
}

impl MovieGallery {
    pub(super) fn load(service: &ComRc<IPal4Service>) -> Result<Self> {
        let catalog = service.inner::<Pal4Service>().title_gameplay_catalog()?;
        let preview_layout = service
            .open_layout(PREVIEW_LAYOUT)
            .context(PREVIEW_LAYOUT)?;
        let player_layout = service.open_layout(PLAYER_LAYOUT).context(PLAYER_LAYOUT)?;
        Self::new(catalog, preview_layout, player_layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_movie_admission_requires_a_visible_id_bit_and_authored_row() {
        let mut catalog = GameplayCatalog::default();
        for id in [0, 12, 13, 31, 100] {
            catalog.movie_previews.insert(
                id,
                MoviePreview {
                    thumbnail: format!("custom-thumbnail-{id}"),
                    description: String::new(),
                    file: format!("authored-clip-{id}.bik"),
                },
            );
        }
        assert!(admitted_movie(&catalog, 0, 0).is_none());
        assert!(admitted_movie(&catalog, u32::MAX, 1).is_none());
        for id in [13, 31, 100] {
            assert!(admitted_movie(&catalog, u32::MAX, id).is_none());
        }
        assert_eq!(
            admitted_movie(&catalog, 1 << 12, 12).unwrap().file,
            "authored-clip-12.bik"
        );
    }

    #[test]
    #[ignore = "requires PAL4_ASSET_ROOT pointing at original PAL4 assets"]
    fn stock_title_movie_preview_gates_art_and_dispatches_archived_video() {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::object_blend::tests::eft_fixture_loader,
        };
        use radiance_scripting::services::ImguiTextureCache;
        use std::{cell::RefCell, io::Read, path::PathBuf};

        let data = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let vfs = ["ui", "database", "VideoA", "videob"].into_iter().fold(
            mini_fs::MiniFs::new(false),
            |vfs, archive| {
                vfs.mount(
                    &format!("/gamedata/{archive}"),
                    packfs::cpk::CpkFs::new(data.join(format!("{archive}.cpk"))).unwrap(),
                )
            },
        );
        let loader = eft_fixture_loader(vfs);
        let catalog = loader.gameplay_catalog().unwrap();
        assert_eq!(catalog.movie_previews.len(), MOVIE_PREVIEW_SLOTS);
        assert_eq!(catalog.picture_previews.len(), 10);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            loader.component_factory(),
        )));
        let preview =
            UiLayoutHandle::try_create(loader.vfs(), PREVIEW_LAYOUT, cache.clone()).unwrap();
        let player = UiLayoutHandle::try_create(loader.vfs(), PLAYER_LAYOUT, cache).unwrap();
        let mut gallery = MovieGallery::new(catalog, preview, player).unwrap();
        let widget = gallery.slots[0].widget;
        gallery.show_preview((1 << 0) | (1 << 31));
        for (id, slot) in gallery.slots.iter().enumerate() {
            assert_eq!(gallery.preview.node(slot.widget).unwrap().enabled, id == 0);
            assert_eq!(gallery.movie_for_widget(slot.widget).is_some(), id == 0);
        }
        let file = &gallery.movie_for_widget(widget).unwrap().file;
        assert_eq!(file, &gallery.catalog.movie_previews[&0].file);
        for row in gallery.catalog.movie_previews.values() {
            assert!(
                !layout_visual(&gallery.preview_layout, "biaoti30", &row.thumbnail).is_empty(),
                "{}",
                row.thumbnail
            );
            let mut reader = loader.load_video(&row.file).unwrap();
            let mut magic = [0; 3];
            reader.read_exact(&mut magic).unwrap();
            assert_eq!(&magic, b"BIK", "{}", row.file);
        }
        gallery.show_preview(0);
        assert!(!gallery.preview.node(widget).unwrap().enabled);
        assert!(gallery.movie_for_widget(widget).is_none());
    }
}

impl MovieGallery {
    fn new(
        catalog: Rc<GameplayCatalog>,
        preview_layout: ComRc<IUiLayoutHandle>,
        player_layout: ComRc<IUiLayoutHandle>,
    ) -> Result<Self> {
        let mut preview = build_title_tree(&preview_layout, "StaticInfo");
        let mask = preview
            .find_mut("ImgSelectMask")
            .context("missing ImgSelectMask")?;
        mask.visible = false;
        let mask = mask.visual.clone();
        let mut slots = Vec::with_capacity(MOVIE_PREVIEW_SLOTS);
        for id in 0..MOVIE_PREVIEW_SLOTS {
            let name = format!("Img{}", id + 1);
            let node = preview
                .find_mut(&name)
                .with_context(|| format!("missing {name}"))?;
            ensure!(!node.visual.is_empty(), "missing {name} placeholder art");
            slots.push(Slot {
                widget: node.id,
                placeholder: node.visual.clone(),
            });
            node.kind = ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            };
        }
        let player = build_title_tree(&player_layout, "");
        Ok(Self {
            catalog,
            preview_layout,
            player_layout,
            preview,
            player,
            slots,
            mask,
            unlocks: 0,
            screen: Screen::Closed,
        })
    }

    pub(super) fn open(&mut self, service: &Pal4Service) {
        let unlocks = match service.session_handle().borrow().movie_unlocks() {
            Ok(unlocks) => unlocks,
            Err(error) => {
                log::warn!("PAL4 movie preview unlocks: {error:#}");
                0
            }
        };
        self.show_preview(unlocks);
    }

    fn show_preview(&mut self, unlocks: u32) {
        self.unlocks = unlocks;
        self.preview.reset_pointer();
        for (id, slot) in self.slots.iter().enumerate() {
            let node = self.preview.node_mut(slot.widget).unwrap();
            let row = admitted_movie(&self.catalog, unlocks, id);
            node.enabled = row.is_some();
            node.visual = slot.placeholder.clone();
            if let Some(row) = row {
                let art = layout_visual(&self.preview_layout, "biaoti30", &row.thumbnail);
                if art.is_empty() {
                    log::warn!(
                        "PAL4 movie preview {id}: missing biaoti30/{}",
                        row.thumbnail
                    );
                } else {
                    node.visual = art;
                }
            }
        }
        self.screen = Screen::Preview;
    }

    fn movie_for_widget(&self, widget: u32) -> Option<&MoviePreview> {
        let id = self.slots.iter().position(|slot| slot.widget == widget)?;
        admitted_movie(&self.catalog, self.unlocks, id)
    }

    pub(super) fn is_open(&self) -> bool {
        !matches!(self.screen, Screen::Closed)
    }

    pub(super) fn play(&mut self, video: ComRc<IVideoHandle>) {
        self.player.reset_pointer();
        self.screen = Screen::Playing(video);
    }

    pub(super) fn close(&mut self) {
        if let Screen::Playing(video) = &self.screen {
            video.stop();
        }
        self.screen = Screen::Closed;
    }

    pub(super) fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        service: &ComRc<IPal4Service>,
        input: &dyn InputEngine,
    ) -> Option<String> {
        if input.get_key_state(Key::Escape).pressed() {
            self.close();
            return None;
        }
        match &self.screen {
            Screen::Closed => {}
            Screen::Preview => {
                let (fitted, scale) = fit(ui, &self.preview_layout);
                if scale <= 0. {
                    return None;
                }
                let origin = [fitted.x, fitted.y];
                let pointer = UiPointer::sample_host(ui);
                let hovered = self
                    .slots
                    .iter()
                    .find(|slot| {
                        self.movie_for_widget(slot.widget).is_some()
                            && self
                                .preview
                                .screen_rect(slot.widget, origin, scale)
                                .is_some_and(|rect| pointer.over(rect))
                    })
                    .map(|slot| slot.widget);
                let caption = hovered
                    .and_then(|widget| self.movie_for_widget(widget))
                    .map(|row| row.description.clone());
                if let Some(node) = self.preview.find_mut("StaticInfo") {
                    node.visible = caption.is_some();
                    node.caption = caption;
                }
                for slot in &self.slots {
                    let visual = if Some(slot.widget) == hovered {
                        self.mask.clone()
                    } else {
                        UiVisual::None
                    };
                    self.preview.set_overlay(slot.widget, visual);
                }
                for event in self.preview.render(ui, origin, scale, pointer) {
                    if let UiEvent::Clicked { id, name } = event {
                        if name == "BtnClose" {
                            play_button_click(&self.preview_layout, id, service);
                            self.close();
                            break;
                        }
                        if let Some(row) = self.movie_for_widget(id) {
                            let file = row.file.clone();
                            self.close();
                            return Some(file);
                        }
                    }
                }
            }
            Screen::Playing(video) => {
                let (fitted, scale) = fit(ui, &self.player_layout);
                if scale <= 0. {
                    return None;
                }
                let backdrop = NativeLayout(Some(self.player_layout.clone())).rect("di");
                let area = Rect {
                    x: fitted.x + backdrop.x * scale,
                    y: fitted.y + backdrop.y * scale,
                    w: backdrop.w * scale,
                    h: backdrop.h * scale,
                };
                let frame = area.fit(video.width() as f32, video.height() as f32).0;
                ui.fill_rect(
                    area.x,
                    area.y,
                    area.x + area.w,
                    area.y + area.h,
                    0.,
                    0.,
                    0.,
                    1.,
                );
                ui.image_rect(
                    video.texture_com_id(),
                    frame.x,
                    frame.y,
                    frame.x + frame.w,
                    frame.y + frame.h,
                    0.,
                    0.,
                    1.,
                    1.,
                );
                for event in
                    self.player
                        .render(ui, [fitted.x, fitted.y], scale, UiPointer::sample_host(ui))
                {
                    if let UiEvent::Clicked { id, name } = event {
                        play_button_click(&self.player_layout, id, service);
                        match name.as_str() {
                            "BtnPause" if video.state() == 1 => video.toggle(),
                            "BtnPlay" if video.state() == 2 => video.toggle(),
                            "BtnPlay" if video.state() == 0 => video.restart(),
                            "BtnClose" => {
                                self.close();
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        None
    }
}
