use std::{ops::Range, path::PathBuf};

use anyhow::Context as _;
use gpui::{
    Anchor, Context, Entity, ObjectFit, PathPromptOptions, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, Window, div, img, prelude::*, px, uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    description_list::DescriptionList,
    dialog::{DialogEntrance, DialogId},
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
    input::{Editor, EditorState, Input, InputEvent, InputState},
    list::ListItem,
    menu::{DropdownMenu as _, PopupMenuItem},
    progress::Progress,
    resizable::{h_resizable, resizable_panel},
    spinner::Spinner,
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    toolbar::Toolbar,
    tree::{TreeItem, TreeState, tree},
};
use radiance::audio::{AudioEngine, AudioSourceState, SoftwareAudioEngine};
use radiance::video::{VideoStream as _, VideoStreamState};

use crate::{
    asset_documents::{
        self, AssetReader, AudioPreview, Document, LayoutPreview, Preview, VideoPreview,
    },
    game_library::{self, GameSession, Installation, title_label},
    model_preview::{ModelClip, ModelData},
    radiance_viewport::{self, ModelView, Orbit},
};
use editor_core::{
    assets::{AssetKind, Entry, ROOT},
    installation::SELECTABLE_TITLES,
    preview::{
        ModelFormat, PreviewKind, PreviewPolicy, TextPreview, classify, read_layout_artwork,
        read_text_preview,
    },
    scene::Pal4SceneBlock,
};
use shared::GameType;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Files,
    Search,
}

struct Workspace {
    game: GameSession,
    reader: AssetReader,
    documents: Vec<Document>,
    document_scroll: gpui::ScrollHandle,
    sidebar_tab: SidebarTab,
    selected: Option<usize>,
    tree: Entity<TreeState>,
    results: Vec<usize>,
    category: Option<AssetKind>,
    result_scroll: UniformListScrollHandle,
}

impl Workspace {
    fn new(game: GameSession, reader: AssetReader, query: &str, cx: &mut gpui::App) -> Self {
        let results = game.index.search(query, None);
        let tree = cx.new(|cx| TreeState::new(cx).items(Self::file_tree_items(&game, ROOT)));
        Self {
            game,
            reader,
            documents: Vec::new(),
            document_scroll: gpui::ScrollHandle::new(),
            sidebar_tab: SidebarTab::Files,
            selected: None,
            tree,
            results,
            category: None,
            result_scroll: UniformListScrollHandle::new(),
        }
    }

    fn select(&mut self, id: usize, reveal: bool, window: &mut Window, cx: &mut gpui::App) {
        if self.selected != Some(id)
            && let Some(preview) = self
                .documents
                .iter()
                .find(|doc| Some(doc.asset) == self.selected)
                .map(|doc| &doc.preview)
        {
            match preview {
                Preview::Model { view, .. } => view.borrow_mut().pause(),
                Preview::Audio(audio) => {
                    let mut source = audio.source.borrow_mut();
                    if source.state() == AudioSourceState::Playing {
                        source.pause();
                    }
                }
                Preview::Video(video) => {
                    let mut video = video.borrow_mut();
                    video.stream.pause();
                    video.release_image(window, cx);
                }
                _ => {}
            }
        }
        self.selected = Some(id);
        if reveal {
            let key = id.to_string().into();
            self.tree.update(cx, |tree, cx| {
                if let Some(index) = tree.index_of(&key) {
                    tree.scroll_to_item(index, ScrollStrategy::Center);
                } else {
                    tree.reveal_item(&key, ScrollStrategy::Center, cx);
                }
                tree.set_selected_index(tree.index_of(&key), cx);
            });
        } else if let Some(row) = self.results.iter().position(|asset| *asset == id) {
            self.result_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn file_tree_items(game: &GameSession, dir: &str) -> Vec<TreeItem> {
        game.index
            .folders
            .get(dir)
            .into_iter()
            .flatten()
            .map(|entry| match entry {
                Entry::Folder { path, name } => TreeItem::new(path.clone(), name.clone())
                    .folder(true)
                    .children(Self::file_tree_items(game, path)),
                Entry::File(id) => {
                    TreeItem::new(id.to_string(), game.index.assets[*id].name.clone())
                }
            })
            .collect()
    }

    fn reveal_selected_document(&self) {
        if let Some(index) = self
            .documents
            .iter()
            .position(|doc| Some(doc.asset) == self.selected)
        {
            self.document_scroll.scroll_to_item(index);
        }
    }
}

pub struct Workbench {
    settings: Option<PathBuf>,
    games: Vec<Installation>,
    workspace: Option<Workspace>,
    audio_engine: Option<std::rc::Rc<SoftwareAudioEngine>>,
    search: Entity<InputState>,
    _search_changed: Subscription,
    query: String,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    show_warnings: bool,
}

impl Workbench {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = game_library::settings_path().and_then(|path| {
            let games = game_library::load_games(&path)?;
            Ok((path, games))
        });
        let (settings, games, error) = match saved {
            Ok((path, games)) => (Some(path), games, None),
            Err(error) => (None, Vec::new(), Some(format!("{error:#}"))),
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search files and paths"));
        let _search_changed = cx.subscribe(&search, |this, search, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = search.read(cx).value().to_string();
                this.refresh_results();
                cx.notify();
            }
        });
        Self {
            settings,
            games,
            workspace: None,
            audio_engine: None,
            search,
            _search_changed,
            query: String::new(),
            busy: false,
            error,
            notice: None,
            show_warnings: false,
        }
    }

    fn refresh_results(&mut self) {
        if let Some(work) = &mut self.workspace {
            work.results = work.game.index.search(&self.query, work.category);
            work.result_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    fn add_game(&mut self, title: Option<GameType>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            starting_directory: None,
            prompt: Some(
                title
                    .map_or_else(
                        || "Choose a PAL3, PAL3A, or PAL4 installation".to_owned(),
                        |title| format!("Choose the {} installation", title_label(title)),
                    )
                    .into(),
            ),
        });
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let response =
                async { Ok::<_, anyhow::Error>(prompt.await.context("folder picker closed")??) }
                    .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match response {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.open_game(path, title, Some(settings), window, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_game(
        &mut self,
        path: PathBuf,
        title: Option<GameType>,
        save_to: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        let dialog = progress_dialog(
            window,
            cx,
            "Opening installation",
            "Mounting archives and indexing assets…",
        );
        cx.notify();
        let mut games = self.games.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let (game, reader) = AssetReader::open(path, title).await?;
                let mut changed = false;
                if let Some(saved) = games
                    .iter_mut()
                    .find(|saved| saved.root == game.installation.root)
                {
                    changed = *saved != game.installation;
                    *saved = game.installation.clone();
                } else if save_to.is_some() {
                    games.push(game.installation.clone());
                    changed = true;
                }
                if changed && let Some(settings) = save_to {
                    let installations = games.clone();
                    cx.background_executor()
                        .spawn(async move { game_library::save_games(&settings, &installations) })
                        .await?;
                }
                Ok::<_, anyhow::Error>((game, reader, games))
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                window.close_dialog_by_id(dialog, cx);
                this.busy = false;
                match result {
                    Ok((game, reader, games)) => {
                        this.games = games;
                        this.workspace = Some(Workspace::new(game, reader, &this.query, cx));
                        this.show_warnings = false;
                        this.error = None;
                        this.notice = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_document(
        &mut self,
        id: usize,
        pinned: bool,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        work.select(id, reveal, window, cx);
        if let Some(document) = work.documents.iter_mut().find(|doc| doc.asset == id) {
            document.pinned |= pinned;
        } else {
            let mut document = Document::new(id, pinned);
            let path = work.game.index.assets[id].path.clone();
            let title = work.game.installation.title;
            let kind = classify(title, &path, PreviewPolicy::Library);
            if title == GameType::PAL4 && Pal4SceneBlock::from_path(&path).is_some() {
                let model = ModelData::pal4_field(work.game.installation.root.clone(), &path);
                let view = std::rc::Rc::new(std::cell::RefCell::new(ModelView::default()));
                let surface = radiance_viewport::model_surface(model, view.clone());
                document.preview = Preview::Model { surface, view };
            } else if !matches!(kind, PreviewKind::Unsupported) {
                document.preview = Preview::Loading;
                let reader = work.reader.clone();
                document.task = Some(cx.spawn_in(window, async move |this, cx| {
                    let result = match kind {
                        PreviewKind::Texture(format) => reader
                            .run(move |vfs| {
                                asset_documents::preview_texture(vfs, title, &path, format)
                            })
                            .await
                            .map(Preview::Texture),
                        PreviewKind::Text => reader
                            .run(move |vfs| {
                                let preview = read_text_preview(vfs, &path)?;
                                let artwork = match &preview {
                                    TextPreview::Layout(layout) => {
                                        read_layout_artwork(vfs, &path, layout)
                                    }
                                    TextPreview::Plain(_) => Ok(None),
                                };
                                Ok((preview, artwork))
                            })
                            .await
                            .and_then(|(preview, artwork)| match preview {
                                TextPreview::Plain(text) => cx.update(|window, cx| {
                                    Preview::Text(cx.new(|cx| {
                                        EditorState::new(window, cx)
                                            .line_number(true)
                                            .default_value(text)
                                    }))
                                }),
                                TextPreview::Layout(layout) => {
                                    Ok(Preview::Layout(LayoutPreview::new(layout, artwork)))
                                }
                            }),
                        PreviewKind::Data(format) => reader
                            .run(move |vfs| format.read(vfs, &path))
                            .await
                            .map(Preview::Data),
                        PreviewKind::Audio(codec) => {
                            match reader
                                .run(move |vfs| asset_documents::read_audio(vfs, &path, codec))
                                .await
                            {
                                Ok(decoder) => this
                                    .update(cx, |this, _| this.create_audio_preview(decoder))
                                    .and_then(|result| result),
                                Err(error) => Err(error),
                            }
                        }
                        PreviewKind::Video => {
                            match reader
                                .run(move |vfs| {
                                    asset_documents::read_bounded(vfs, &path, 256 * 1024 * 1024)
                                })
                                .await
                            {
                                Ok(bytes) => this
                                    .update(cx, |this, _| this.create_video_preview(bytes))
                                    .and_then(|result| result),
                                Err(error) => Err(error),
                            }
                        }
                        PreviewKind::Model(format) => reader
                            .run(move |vfs| match format {
                                ModelFormat::Pal3(format) => {
                                    ModelData::load_pal3(vfs, &path, format)
                                }
                                ModelFormat::Dff | ModelFormat::Bsp => ModelData::load(vfs, &path),
                                ModelFormat::Anm => {
                                    anyhow::bail!("ANM files open as animation data")
                                }
                            })
                            .await
                            .map(|model| {
                                let mut view = ModelView::default();
                                if let Some(clip) = model.embedded_clip() {
                                    view.set_clip(Some(("Embedded animation".into(), clip)));
                                }
                                let view = std::rc::Rc::new(std::cell::RefCell::new(view));
                                let surface = radiance_viewport::model_surface(model, view.clone());
                                Preview::Model { surface, view }
                            }),
                        PreviewKind::Unsupported | PreviewKind::Structured => Ok(Preview::Metadata),
                    };
                    let _ =
                        this.update(cx, |this, cx| {
                            if let Some(doc) = this.workspace.as_mut().and_then(|work| {
                                work.documents.iter_mut().find(|doc| doc.asset == id)
                            }) {
                                doc.preview = match result {
                                    Ok(preview) => preview,
                                    Err(error) => Preview::Failed(format!("{error:#}")),
                                };
                                cx.notify();
                            }
                        });
                }));
            }
            if let Some(slot) = work.documents.iter_mut().find(|doc| !doc.pinned) {
                *slot = document;
            } else {
                work.documents.push(document);
            }
        }
        work.reveal_selected_document();
        cx.notify();
    }

    fn create_audio_preview(
        &mut self,
        decoder: Box<dyn radiance::audio::Decoder>,
    ) -> anyhow::Result<Preview> {
        let engine = self.audio_output()?;
        let mut source = engine.create_custom_decoder_source();
        source.set_relative(true);
        source.set_decoder(decoder);
        Ok(Preview::Audio(AudioPreview {
            source: std::rc::Rc::new(std::cell::RefCell::new(source)),
        }))
    }

    fn audio_output(&mut self) -> anyhow::Result<std::rc::Rc<SoftwareAudioEngine>> {
        if let Some(engine) = &self.audio_engine {
            return Ok(engine.clone());
        }
        let engine = std::rc::Rc::new(
            SoftwareAudioEngine::try_new_with_output().context("Open the audio output device")?,
        );
        self.audio_engine = Some(engine.clone());
        Ok(engine)
    }

    fn create_video_preview(&mut self, bytes: Vec<u8>) -> anyhow::Result<Preview> {
        let stream = shared::video::VideoStreamBink::open_rgba(
            Box::new(std::io::Cursor::new(bytes)),
            self.audio_output()?,
        )
        .context("Decode Bink video")?;
        Ok(Preview::Video(std::rc::Rc::new(std::cell::RefCell::new(
            VideoPreview::new(stream),
        ))))
    }

    fn close_document(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        if let Some(index) = work.documents.iter().position(|doc| doc.asset == id) {
            if let Preview::Video(video) = work.documents.remove(index).preview {
                video.borrow_mut().release_image(window, cx);
            }
            if work.selected == Some(id) {
                work.selected = None;
                if let Some(doc) = work
                    .documents
                    .get(index.min(work.documents.len().saturating_sub(1)))
                {
                    work.select(doc.asset, true, window, cx);
                } else {
                    work.tree
                        .update(cx, |tree, cx| tree.set_selected_index(None, cx));
                }

                work.reveal_selected_document();
            }
            cx.notify();
        }
    }

    fn select_clip(
        &mut self,
        id: usize,
        clip: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        let Some(doc) = work.documents.iter_mut().find(|doc| doc.asset == id) else {
            return;
        };
        let Preview::Model { view, .. } = &doc.preview else {
            return;
        };
        doc.task = None;
        view.borrow_mut().set_clip(None);
        if let Some(clip) = clip {
            let asset = &work.game.index.assets[clip];
            let (path, name) = (asset.path.clone(), asset.name.clone());
            let reader = work.reader.clone();
            view.borrow_mut().clip_loading = true;
            doc.task = Some(cx.spawn_in(window, async move |this, cx| {
                let result = reader.run(move |vfs| ModelClip::load(vfs, &path)).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(work) = &this.workspace
                        && let Some(doc) = work.documents.iter().find(|doc| doc.asset == id)
                        && let Preview::Model { view, .. } = &doc.preview
                    {
                        let mut view = view.borrow_mut();
                        match result {
                            Ok(clip) => {
                                view.set_clip(Some((name, clip)));
                                if work.selected != Some(id) {
                                    view.pause();
                                }
                            }
                            Err(error) => {
                                view.clip_loading = false;
                                view.clip_error = Some(format!("{error:#}"));
                            }
                        }
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }
    fn export_selected(
        &mut self,
        id: usize,
        format: asset_documents::ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(work) = &self.workspace else { return };
        let Some(asset) = work
            .game
            .index
            .assets
            .get(id)
            .filter(|_| work.selected == Some(id))
        else {
            return;
        };
        let Some(directory) = dirs::download_dir()
            .filter(|path| path.is_dir())
            .or_else(dirs::home_dir)
        else {
            self.error = Some("Could not locate a default export folder.".into());
            cx.notify();
            return;
        };
        let suggested_name = format.suggested_name(&asset.name);
        let prompt = cx.prompt_for_new_path(&directory, Some(&suggested_name));
        let path = asset.path.clone();
        let title = work.game.installation.title;
        let reader = work.reader.clone();
        let mut roots: Vec<_> = self.games.iter().map(|game| game.root.clone()).collect();
        if !roots.contains(&work.game.installation.root) {
            roots.push(work.game.installation.root.clone());
        }
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut dialog = None;
            let result = async {
                let Some(output) = prompt.await.context("export dialog closed")?? else {
                    return Ok(None);
                };
                dialog = Some(this.update_in(cx, |_, window, cx| {
                    progress_dialog(
                        window,
                        cx,
                        "Exporting asset",
                        match format {
                            asset_documents::ExportFormat::Original => {
                                "Copying the original asset…"
                            }
                            _ => "Converting the asset to the selected format…",
                        },
                    )
                })?);
                let label = output.display().to_string();
                reader
                    .run(move |vfs| {
                        asset_documents::export_asset(vfs, title, &path, &output, &roots, format)
                    })
                    .await?;
                Ok::<_, anyhow::Error>(Some(label))
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(dialog) = dialog {
                    window.close_dialog_by_id(dialog, cx);
                }
                this.busy = false;
                match result {
                    Ok(Some(path)) => {
                        this.error = None;
                        this.notice = Some(format!("Exported to {path}"));
                    }
                    Ok(None) => {}
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn documents(
        &self,
        work: &Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = work
            .documents
            .iter()
            .position(|doc| Some(doc.asset) == work.selected);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when_some(active, |panel, active| {
                panel.child(
                    TabBar::new("asset-tabs")
                        .small()
                        .menu(true)
                        .track_scroll(&work.document_scroll)
                        .selected_index(active)
                        .children(work.documents.iter().map(|doc| {
                            let id = doc.asset;
                            let name = work.game.index.assets[id].name.clone();
                            Tab::new()
                                .aria_label(format!(
                                    "{}: {name}",
                                    if doc.pinned { "Pinned" } else { "Preview" }
                                ))
                                .when(!doc.pinned, |tab| tab.italic())
                                .label(name.clone())
                                .on_click(cx.listener(
                                    move |this, event: &gpui::ClickEvent, window, cx| {
                                        this.open_document(
                                            id,
                                            event.click_count() >= 2,
                                            true,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .suffix(
                                    Button::new(("close-tab", id))
                                        .xsmall()
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Close)
                                        .accessibility_label(format!("Close {name}"))
                                        .tooltip("Close tab")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.close_document(id, window, cx);
                                        })),
                                )
                        })),
                )
            })
            .map(|panel| match active.map(|index| &work.documents[index]) {
                Some(doc) => match &doc.preview {
                    Preview::Texture(texture) => {
                        let id = doc.asset;
                        let width = px(texture.width as f32 * doc.zoom as f32 / 100.);
                        let height = px(texture.height as f32 * doc.zoom as f32 / 100.);
                        panel
                            .child(
                                Toolbar::new("texture-toolbar")
                                    .flex_shrink_0()
                                    .flex_wrap()
                                    .content(format!("{} × {} px", texture.width, texture.height))
                                    .children([(-25, "−"), (25, "+")].map(|(delta, label)| {
                                        let description =
                                            if delta < 0 { "Zoom out" } else { "Zoom in" };
                                        Button::new(("zoom", (delta > 0) as usize))
                                            .label(label)
                                            .tooltip(description)
                                            .accessibility_label(description)
                                            .disabled(if delta < 0 {
                                                doc.zoom == 25
                                            } else {
                                                doc.zoom == 400
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(doc) =
                                                    this.workspace.as_mut().and_then(|work| {
                                                        work.documents
                                                            .iter_mut()
                                                            .find(|doc| doc.asset == id)
                                                    })
                                                {
                                                    doc.zoom = (doc.zoom as i32 + delta)
                                                        .clamp(25, 400)
                                                        as u32;
                                                    cx.notify();
                                                }
                                            }))
                                    }))
                                    .content(format!("{}%", doc.zoom)),
                            )
                            .child(
                                div()
                                    .id(("texture-scroll", id))
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_scroll()
                                    .p_2()
                                    .child(
                                        img(texture.image.clone())
                                            .w(width)
                                            .h(height)
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                    }
                    Preview::Text(editor) => panel.child(
                        Editor::new(editor)
                            .readonly(true)
                            .bordered(false)
                            .aria_label("Text preview")
                            .size_full(),
                    ),
                    Preview::Data(data) => {
                        let columns = |values: [String; 3]| {
                            div().flex().gap_3().px_3().py_1().text_sm().children(values.map(|value| {
                                div().flex_1().min_w_0().truncate().child(value)
                            }))
                        };
                        let rows = data.rows.clone();
                        panel.child(columns(data.columns.map(str::to_owned)).bg(cx.theme().muted))
                            .when(rows.is_empty(), |panel| panel.child(empty_state(
                                "No records", "This file contains no records to display.",
                            )))
                            .when(!rows.is_empty(), |panel| panel.child(
                                uniform_list(("data-rows", doc.asset), rows.len(), move |range, _, _| {
                                    range.map(|index| columns(rows[index].clone())).collect::<Vec<_>>()
                                }).flex_1().min_h_0(),
                            ))
                    }
                    Preview::Layout(layout) => panel.child(layout_document(doc.asset, layout, cx)),
                    Preview::Video(video) => {
                        let (image, state, error) = {
                            let mut video = video.borrow_mut();
                            let image = video.frame(window, cx);
                            (image, video.stream.get_state(), video.error.clone())
                        };
                        let playing = state == VideoStreamState::Playing;
                        if playing {
                            window.request_animation_frame();
                        }
                        panel
                            .child(Toolbar::new("video-toolbar").flex_shrink_0()
                                .child(Button::new("video-play").small()
                                    .label(if playing { "Pause" } else { "Play" })
                                    .disabled(error.is_some())
                                    .on_click(cx.listener({
                                        let video = video.clone();
                                        move |_, _, _, cx| {
                                            let mut video = video.borrow_mut();
                                            match video.stream.get_state() {
                                                VideoStreamState::Playing => video.stream.pause(),
                                                VideoStreamState::Paused => video.stream.resume(),
                                                VideoStreamState::Stopped => video.restart(),
                                            }
                                            cx.notify();
                                        }
                                    })))
                                .child(Button::new("video-restart").small().label("Restart")
                                    .disabled(error.is_some())
                                    .on_click(cx.listener({
                                        let video = video.clone();
                                        move |_, _, _, cx| {
                                            video.borrow_mut().restart();
                                            cx.notify();
                                        }
                                    }))))
                            .when_some(error, |panel, error| panel.child(Alert::error("video-error", error)))
                            .when_some(image, |panel, image| panel.child(
                                img(image).flex_1().min_h_0().w_full().object_fit(ObjectFit::Contain)
                            ))
                    }
                    Preview::Audio(audio) => {
                        let source = audio.source.clone();
                        let state = source.borrow().state();
                        panel.child(
                            Toolbar::new("audio-toolbar").flex_shrink_0()
                                .child(Button::new("audio-play").small()
                                    .label(if state == AudioSourceState::Playing { "Pause" } else { "Play" })
                                    .on_click(cx.listener({
                                        let source = source.clone();
                                        move |_, _, _, cx| {
                                            let mut source = source.borrow_mut();
                                            match source.state() {
                                                AudioSourceState::Playing => source.pause(),
                                                AudioSourceState::Paused => source.resume(),
                                                AudioSourceState::Stopped => source.restart_with_looping(false),
                                            }
                                            cx.notify();
                                        }
                                    })))
                                .child(Button::new("audio-stop").small().label("Stop")
                                    .disabled(state == AudioSourceState::Stopped)
                                    .on_click(cx.listener({
                                        let source = source.clone();
                                        move |_, _, _, cx| {
                                            source.borrow_mut().stop();
                                            cx.notify();
                                        }
                                    }))),
                        ).child(gpui::canvas(|_, _, _| (), move |_, _, window, _| {
                            let mut source = source.borrow_mut();
                            if source.state() == AudioSourceState::Playing {
                                source.update();
                                window.request_animation_frame();
                            }
                        }).flex_1().min_h_0().w_full())
                    }
                    Preview::Metadata => panel.child(empty_state(
                        "No preview available",
                        "Use the inspector to export the original file.",
                    )),
                    Preview::Model { surface, view } => {
                        if let Some(error) = &view.borrow().error {
                            let path = &work.game.index.assets[doc.asset].path;
                            let scene = work.game.installation.title == GameType::PAL4
                                && Pal4SceneBlock::from_path(path).is_some();
                            panel.child(
                                Alert::error("model-error", error.clone())
                                    .title(if scene { "Could not display PAL4 scene" } else { "Could not display model preview" }),
                            )
                        } else {
                            let surface = surface.clone();
                            let id = doc.asset;
                            let clip_options: Vec<_> = work.game.index.assets[id].path.rsplit_once('/')
                                .filter(|(_, file)| file.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("dff")))
                                .and_then(|(folder, _)| work.game.index.folders.get(folder))
                                .into_iter().flatten().filter_map(|entry| {
                                    let Entry::File(index) = entry else { return None };
                                    let asset = &work.game.index.assets[*index];
                                    asset.name.rsplit_once('.').filter(|(_, ext)| ext.eq_ignore_ascii_case("anm"))
                                        .map(|_| (*index, asset.name.clone()))
                                }).collect();
                            let model_view = view.borrow();
                            let clip_name = model_view.clip_name.clone();
                            let clip_error = model_view.clip_error.clone();
                            let playing = model_view.playing();
                            let clip_loading = model_view.clip_loading;
                            let outline = model_view.outline.clone();
                            drop(model_view);
                            let can_play = clip_name.is_some() && clip_error.is_none();
                            let this = cx.weak_entity();
                            let controls: [(&str, &str, fn(&mut Orbit)); 7] = [
                                ("←", "Orbit left", |orbit| orbit.yaw -= 0.25),
                                ("→", "Orbit right", |orbit| orbit.yaw += 0.25),
                                ("↑", "Orbit up", |orbit| {
                                    orbit.pitch = (orbit.pitch + 0.2).min(1.45);
                                }),
                                ("↓", "Orbit down", |orbit| {
                                    orbit.pitch = (orbit.pitch - 0.2).max(-1.45);
                                }),
                                ("+", "Zoom in", |orbit| {
                                    orbit.zoom = (orbit.zoom / 1.2).max(0.4)
                                }),
                                ("−", "Zoom out", |orbit| {
                                    orbit.zoom = (orbit.zoom * 1.2).min(4.)
                                }),
                                ("Reset", "Reset camera", |orbit| *orbit = Orbit::default()),
                            ];
                            panel
                                .child(
                                    Toolbar::new("model-toolbar")
                                        .flex_shrink_0()
                                        .flex_wrap()
                                        .content("Orbit")
                                        .children(controls.into_iter().enumerate().map(
                                            |(index, (label, description, adjust))| {
                                                let view = view.clone();
                                                Button::new(("model-camera", index))
                                                    .small()
                                                    .label(label)
                                                    .accessibility_label(description)
                                                    .tooltip(description)
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        view.borrow_mut().adjust(adjust);
                                                        cx.notify();
                                                    }))
                                            },
                                        )),
                                )
                                .when(!clip_options.is_empty() || clip_name.is_some(), |panel| {
                                    let label = if clip_loading { "Loading animation…".into() } else {
                                        clip_name.clone().unwrap_or_else(|| "Bind pose".into())
                                    };
                                    panel.child(Toolbar::new("animation-toolbar")
                                        .flex_shrink_0()
                                        .content("Animation")
                                        .when(clip_options.is_empty(), |toolbar| toolbar.content(label.clone()))
                                        .when(!clip_options.is_empty(), |toolbar| toolbar.content(Button::new("animation-clips").small().label(label)
                                            .dropdown_caret(true)
                                            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                                                std::iter::once((None, "Bind pose".to_owned()))
                                                    .chain(clip_options.iter().map(|(index, name)| (Some(*index), name.clone())))
                                                    .fold(menu.scrollable(true), |menu, (clip, name)| {
                                                        let checked = !clip_loading && clip_name.as_deref().map_or(clip.is_none(), |current| current == name);
                                                        let this = this.clone();
                                                        menu.item(PopupMenuItem::new(name).checked(checked).on_click(move |_, window, cx| {
                                                            let _ = this.update(cx, |this, cx| this.select_clip(id, clip, window, cx));
                                                        }))
                                                    })
                                            })))
                                        .child(Button::new("animation-play").small()
                                            .label(if playing { "Pause" } else { "Play" }).disabled(!can_play)
                                            .on_click(cx.listener({
                                                let view = view.clone();
                                                move |_, _, _, cx| {
                                                    view.borrow_mut().toggle_playing();
                                                    cx.notify();
                                                }
                                            }))))
                                })
                                .when_some(clip_error, |panel, error| {
                                    panel.child(Alert::error("animation-error", error).title("Could not play animation"))
                                })
                                .child(
                                    div().flex().flex_1().min_h_0().child(gpui::canvas(|_, _, _| (), {
                                        let view = view.clone();
                                        move |bounds, _, window, _| {
                                            window.paint_gpu_surface(bounds, surface);
                                            if view
                                                .borrow_mut()
                                                .needs_frame(bounds.size, window.scale_factor())
                                            {
                                                window.request_animation_frame();
                                            }
                                        }
                                    })
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0())
                                    .when_some(outline, |row, outline| {
                                        row.child(scene_inspector(id, outline, view.clone(), cx))
                                    }),
                                )
                        }
                    }
                    Preview::Loading => panel.child(loading("Loading asset preview…")),
                    Preview::Failed(error) => {
                        panel.child(Alert::error("preview-error", error.clone()))
                    }
                },
                None => panel.child(empty_state(
                    "No asset open",
                    "Select an asset in Files or Search to preview it.",
                )),
            })
    }

    fn library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .id("game-library")
            .overflow_y_scroll()
            .child(div().text_color(cx.theme().muted_foreground).child(
                "Browse Chinese Paladin and Xuan-Yuan Sword installations. No project required.",
            ))
            .when(self.settings.is_some(), |panel| {
                panel.child(
                    Button::new("add-game")
                        .primary()
                        .disabled(self.busy)
                        .label("Add installation")
                        .dropdown_caret(true)
                        .dropdown_menu_with_anchor(Anchor::TopLeft, {
                            let this = cx.weak_entity();
                            move |menu, _, _| {
                                std::iter::once((None, "Auto-detect PAL3, PAL3A, or PAL4"))
                                    .chain(
                                        SELECTABLE_TITLES
                                            .map(|title| (Some(title), title_label(title))),
                                    )
                                    .fold(menu, |menu, (title, label)| {
                                        let this = this.clone();
                                        menu.item(PopupMenuItem::new(label).on_click(
                                            move |_, window, cx| {
                                                let _ = this.update(cx, |this, cx| {
                                                    this.add_game(title, window, cx)
                                                });
                                            },
                                        ))
                                    })
                            }
                        }),
                )
            })
            .when(self.games.is_empty(), |panel| {
                panel.child(empty_state(
                    "No installations registered",
                    "Add a supported installation to browse its original assets.",
                ))
            })
            .children(self.games.iter().enumerate().map(|(index, game)| {
                let path = game.root.clone();
                let game_title = game.title;
                let title = title_label(game_title);
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div().flex_1().min_w_0().child(div().child(title)).child(
                            div()
                                .id(("game-path", index))
                                .truncate()
                                .tooltip({
                                    let path = path.display().to_string();
                                    move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(path.clone())
                                            .build(window, cx)
                                    }
                                })
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(path.display().to_string()),
                        ),
                    )
                    .child(
                        Button::new(("game", index))
                            .label("Open")
                            .accessibility_label(format!("Open {title} at {}", path.display()))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_game(
                                    path.clone(),
                                    Some(game_title),
                                    this.settings.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
            }))
    }

    fn file_tree(&self, work: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        div()
            .flex_1()
            .min_h_0()
            // Keep the scrollbar clear of the pane divider's resize hit area.
            .pr_1p5()
            .child(tree(&work.tree, move |row, entry, _, _, _| {
                let icon = if !entry.is_folder() {
                    IconName::File
                } else if entry.is_expanded() {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                };
                let item = entry.item();
                let row = ListItem::new(row)
                    .h(px(27.))
                    .text_sm()
                    .px_2()
                    .pl(px(8. + entry.depth() as f32 * 14.))
                    .pr_4()
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap_1()
                            .child(gpui_kit::component::Icon::new(icon).small())
                            .child(div().min_w_0().truncate().child(item.label.clone())),
                    );
                if entry.is_folder() {
                    row
                } else {
                    let id = item
                        .id
                        .parse()
                        .expect("file tree leaves have asset indices");
                    let view = view.clone();
                    row.on_click(move |event, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.open_document(id, event.click_count() >= 2, false, window, cx);
                        });
                    })
                }
            }))
    }

    fn search_panel(&self, work: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let results = uniform_list(
            "search-results",
            work.results.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let Some(work) = &this.workspace else {
                    return Vec::new();
                };
                range
                    .filter_map(|row| {
                        let id = *work.results.get(row)?;
                        let asset = &work.game.index.assets[id];
                        Some(
                            search_result_row(row, asset.name.clone(), id, work.selected, cx)
                                .h(px(42.))
                                .items_start()
                                .justify_center()
                                .flex_col()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(asset.path.clone()),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&work.result_scroll)
        .flex_1()
        .min_h_0();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div().flex().flex_shrink_0().px_2().pt_2().child(
                    Input::new(&self.search)
                        .small()
                        .cleanable(true)
                        .aria_label("Search assets"),
                ),
            )
            .child(
                div().flex().flex_wrap().gap_1().px_2().py_2().children(
                    std::iter::once(None)
                        .chain(AssetKind::ALL.map(Some))
                        .enumerate()
                        .map(|(index, kind)| {
                            Button::new(("category", index))
                                .xsmall()
                                .ghost()
                                .label(kind.map_or("All", AssetKind::label))
                                .toggled(work.category == kind)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(work) = &mut this.workspace {
                                        work.category = kind;
                                    }
                                    this.refresh_results();
                                    cx.notify();
                                }))
                        }),
                ),
            )
            .child(heading(
                format!("Search results · {}", work.results.len()),
                cx,
            ))
            .map(|panel| {
                if work.results.is_empty() {
                    panel.child(empty_state(
                        "No matching assets",
                        "Try a different search or filter.",
                    ))
                } else {
                    panel.child(results)
                }
            })
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_shrink_0()
            .gap_3()
            .items_center()
            .px_3()
            .py_2()
            .bg(cx.theme().muted)
            .border_b_1()
            .border_color(cx.theme().border)
            .map(|header| match &self.workspace {
                Some(work) => header
                    .child(
                        Button::new("back")
                            .small()
                            .ghost()
                            .label("Game Library")
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.busy {
                                    if let Some(work) = this.workspace.take()
                                        && let Some(doc) = work
                                            .documents
                                            .iter()
                                            .find(|doc| Some(doc.asset) == work.selected)
                                        && let Preview::Video(video) = &doc.preview
                                    {
                                        video.borrow_mut().release_image(window, cx);
                                    }
                                    this.error = None;
                                    this.notice = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title_label(work.game.installation.title)),
                    ),
                None => header.child(div().flex_1().min_w_0().truncate().child("Game Library")),
            })
            .child(crate::appearance::menu(cx))
    }

    fn explorer(
        &self,
        work: &Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = work.selected.and_then(|id| work.game.index.assets.get(id));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("workbench-panes")
                        .child(
                            resizable_panel()
                                .size(px(255.))
                                .size_range(px(150.)..px(480.))
                                .child(
                                    div()
                                        .size_full()
                                        .min_h_0()
                                        .flex()
                                        .flex_col()
                                        .bg(cx.theme().colors.list)
                                        .child(
                                            div().flex_shrink_0().p_2().child(
                                                TabBar::new("explorer-tabs")
                                                    .segmented()
                                                    .small()
                                                    .w_full()
                                                    .child(Tab::new().flex_1().label("Files"))
                                                    .child(Tab::new().flex_1().label("Search"))
                                                    .selected_index(usize::from(
                                                        work.sidebar_tab == SidebarTab::Search,
                                                    ))
                                                    .on_click(cx.listener(|this, index, _, cx| {
                                                        if let Some(work) = &mut this.workspace {
                                                            work.sidebar_tab = if *index == 0 {
                                                                SidebarTab::Files
                                                            } else {
                                                                SidebarTab::Search
                                                            };
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                        )
                                        .map(|sidebar| match work.sidebar_tab {
                                            SidebarTab::Files => {
                                                sidebar.child(self.file_tree(work, cx))
                                            }
                                            SidebarTab::Search => {
                                                sidebar.child(self.search_panel(work, cx))
                                            }
                                        }),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(240.)..gpui::Pixels::MAX)
                                .child(
                                    div()
                                        .size_full()
                                        .min_w_0()
                                        .min_h_0()
                                        .flex()
                                        .flex_col()
                                        .child(self.documents(work, window, cx)),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .size(px(220.))
                                .size_range(px(150.)..px(400.))
                                .child(
                                    div()
                                        .size_full()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .bg(cx.theme().colors.list)
                                        .child(heading("Inspector", cx))
                                        .child(
                                            div()
                                                .id("inspector")
                                                .min_h_0()
                                                .overflow_y_scroll()
                                                .p_3()
                                                .flex()
                                                .flex_col()
                                                .gap_3()
                                                .map(|panel| match selected {
                                                    Some(asset) => panel
                                                        .child(
                                                            DescriptionList::vertical()
                                                                .small()
                                                                .columns(1)
                                                                .bordered(false)
                                                                .item("File", asset.name.clone(), 1)
                                                                .item("Type", asset.kind.label(), 1)
                                                                .item(
                                                                    "Source",
                                                                    "Original game asset",
                                                                    1,
                                                                ),
                                                        )
                                                        .child(
                                                            Button::new("export-asset")
                                                                .small()
                                                                .outline()
                                                                .label("Export")
                                                                .dropdown_caret(true)
                                                                .disabled(self.busy)
                                                                .dropdown_menu_with_anchor(
                                                                    Anchor::TopRight,
                                                                    {
                                                                        let this = cx.weak_entity();
                                                                        let id = work.selected;
                                                                        let converted = asset_documents::ExportFormat::converted(work.game.installation.title, &asset.path);
                                                                        move |menu, _, _| std::iter::once(asset_documents::ExportFormat::Original)
                                                                            .chain(converted)
                                                                            .fold(menu, |menu, format| {
                                                                                let this = this.clone();
                                                                                menu.item(PopupMenuItem::new(format.label()).on_click(
                                                                                    move |_, window, cx| {
                                                                                        if let Some(id) = id {
                                                                                            let _ = this.update(cx, |this, cx| this.export_selected(id, format, window, cx));
                                                                                        }
                                                                                    },
                                                                                ))
                                                                            })
                                                                    },
                                                                ),
                                                        ),
                                                    None => panel.child(empty_state(
                                                        "No selection",
                                                        "Select a file to inspect it.",
                                                    )),
                                                }),
                                        ),
                                ),
                        ),
                ),
            )
            .child(
                StatusBar::new()
                    .flex_shrink_0()
                    .left(format!("{} assets · Read only", work.game.index.assets.len()))
                    .when_some(selected, |bar, asset| {
                        bar.child(div().min_w_0().truncate().child(asset.path.clone()))
                    })
                    .when(!work.game.warnings.is_empty(), |bar| {
                        bar.right(
                            Button::new("warnings")
                                .xsmall()
                                .ghost()
                                .label(format!("{} indexing warnings", work.game.warnings.len()))
                                .toggled(self.show_warnings)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_warnings = !this.show_warnings;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(self.show_warnings, |view| {
                view.child(
                    div()
                        .id("warning-list")
                        .max_h(px(130.))
                        .overflow_y_scroll()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .bg(cx.theme().muted)
                        .children(
                            work.game
                                .warnings
                                .iter()
                                .cloned()
                                .map(|warning| div().child(warning)),
                        ),
                )
            })
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.header(cx))
            .when_some(self.error.clone(), |view, error| {
                view.child(Alert::error("workbench-error", error))
            })
            .when_some(self.notice.clone(), |view, notice| {
                view.child(Alert::success("workbench-notice", notice))
            })
            .map(|view| match &self.workspace {
                Some(work) => view.child(self.explorer(work, window, cx)),
                None => view.child(self.library(cx)),
            })
    }
}

fn progress_dialog(
    window: &mut Window,
    cx: &mut gpui::App,
    title: &'static str,
    message: &'static str,
) -> DialogId {
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog
            .centered()
            .entrance(DialogEntrance::FadeSlide)
            .width(px(350.))
            .title(title)
            .close_button(false)
            .overlay_closable(false)
            .keyboard(false)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(message)
                    .child(
                        Progress::new("operation-progress")
                            .small()
                            .loading(true)
                            .accessibility_label(title),
                    ),
            )
    })
}

fn heading(label: impl Into<gpui::SharedString>, cx: &gpui::App) -> gpui::Div {
    div()
        .px_3()
        .py_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
}

fn empty_state(title: &'static str, description: &'static str) -> Empty {
    Empty::new().p_3().header(
        EmptyHeader::new()
            .title(EmptyTitle::new().child(title))
            .description(EmptyDescription::new().child(description)),
    )
}

fn loading(message: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .p_3()
        .child(Spinner::new().small())
        .child(message)
}

fn row_button(row: usize, label: String, selected: bool, cx: &gpui::App) -> Stateful<gpui::Div> {
    let hover = cx.theme().list_hover;
    div()
        .id(row)
        .h(px(27.))
        .text_sm()
        .px_2()
        .flex()
        .items_center()
        .cursor_pointer()
        .when(selected, |row| row.bg(cx.theme().list_active))
        .hover(move |row| row.bg(hover))
        .child(div().min_w_0().truncate().child(label))
}

fn scene_inspector(
    id: usize,
    outline: std::rc::Rc<[crate::model_preview::SceneEntry]>,
    view: std::rc::Rc<std::cell::RefCell<ModelView>>,
    cx: &gpui::App,
) -> gpui::Div {
    let active = view.borrow().selected_entity;
    let current = outline.get(active).map(|node| {
        let info = &node.info;
        div()
            .p_3()
            .text_sm()
            .child(div().child(node.name.clone()))
            .child(div().child(format!(
                "Parent: {}",
                node.parent.map_or("—", |id| outline[id].name.as_str())
            )))
            .child(div().child(format!(
                "Children: {} · Visible: {}",
                info.children, info.visible
            )))
            .child(div().child(format!(
                "Position: {:.2}, {:.2}, {:.2}",
                info.position.x, info.position.y, info.position.z
            )))
            .child(div().child(format!(
                "Rotation (°): {:.1}, {:.1}, {:.1}",
                info.rotation_euler_deg.x, info.rotation_euler_deg.y, info.rotation_euler_deg.z
            )))
    });
    div()
        .w(px(250.))
        .flex_shrink_0()
        .min_h_0()
        .flex()
        .flex_col()
        .border_l_1()
        .border_color(cx.theme().border)
        .child(heading(format!("Scene entities ({})", outline.len()), cx))
        .child(
            uniform_list(
                ("scene-entities", id),
                outline.len(),
                move |range, _, cx| {
                    range
                        .map(|index| {
                            let node = &outline[index];
                            let view = view.clone();
                            let name = if node.name.is_empty() {
                                format!("Entity {}", index + 1)
                            } else {
                                node.name.clone()
                            };
                            let selected = index == view.borrow().selected_entity;
                            row_button(index, name, selected, cx)
                                .pl(px(8. + 12. * node.depth.min(12) as f32))
                                .on_click(move |_, window, _| {
                                    view.borrow_mut().selected_entity = index;
                                    window.refresh();
                                })
                        })
                        .collect::<Vec<_>>()
                },
            )
            .flex_1()
            .min_h_0(),
        )
        .children(current)
}

fn layout_document(id: usize, preview: &LayoutPreview, cx: &gpui::App) -> gpui::Div {
    let artwork = preview.show_artwork.get();
    let show_artwork = preview.show_artwork.clone();
    let body = if artwork {
        let mut panel = div().flex_1().min_h_0().p_3();
        panel = match &preview.artwork {
            Ok(Some(image)) => panel.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
            Ok(None) => panel.child(empty_state(
                "No artwork",
                "No imageset artwork was resolved for this layout.",
            )),
            Err(error) => panel.child(div().text_sm().child(error.clone())),
        };
        panel
    } else {
        layout_inspector(id, preview, cx)
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            Toolbar::new("layout-toolbar").flex_shrink_0().child(
                Button::new("layout-mode")
                    .small()
                    .label(if artwork {
                        "Inspect windows"
                    } else {
                        "Show artwork"
                    })
                    .on_click(move |_, window, _| {
                        show_artwork.set(!artwork);
                        window.refresh();
                    }),
            ),
        )
        .child(body)
}

fn layout_inspector(id: usize, preview: &LayoutPreview, cx: &gpui::App) -> gpui::Div {
    let active = preview.selection.get();
    let Some(node) = preview.layout.windows.get(active) else {
        return div().child(empty_state(
            "No windows",
            "This layout has no windows to inspect.",
        ));
    };
    let layout = preview.layout.clone();
    let depth = preview.depth.clone();
    let selection = preview.selection.clone();
    let row_count = layout.windows.len();
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .w_1_2()
                .min_w_0()
                .flex()
                .flex_col()
                .border_r_1()
                .border_color(cx.theme().border)
                .child(heading(format!("Layout windows ({row_count})"), cx))
                .child(
                    uniform_list(("layout-windows", id), row_count, move |range, _, cx| {
                        range
                            .map(|index| {
                                let node = &layout.windows[index];
                                let label = if node.name.is_empty() {
                                    node.window_type.clone()
                                } else {
                                    node.name.clone()
                                };
                                let selection = selection.clone();
                                row_button(index, label, selection.get() == index, cx)
                                    .pl(px(8. + 12. * depth[index].min(12) as f32))
                                    .on_click(move |_, window, _| {
                                        selection.set(index);
                                        window.refresh();
                                    })
                            })
                            .collect::<Vec<_>>()
                    })
                    .flex_1()
                    .min_h_0(),
                ),
        )
        .child(
            div()
                .id(("layout-properties", id))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .child(heading("Window properties", cx))
                .child(
                    div()
                        .p_3()
                        .text_sm()
                        .child(format!("{} ({})", node.name, node.window_type))
                        .child(div().child(format!(
                            "Visible: {} · Disabled: {}",
                            node.visible, node.disabled
                        ))),
                )
                .children(node.properties.iter().map(|property| {
                    div()
                        .flex()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .text_sm()
                        .child(div().w_1_2().min_w_0().child(property.name.clone()))
                        .child(div().flex_1().min_w_0().child(property.value.clone()))
                })),
        )
}

fn search_result_row(
    row: usize,
    label: String,
    id: usize,
    selected: Option<usize>,
    cx: &mut Context<Workbench>,
) -> Stateful<gpui::Div> {
    row_button(row, label, selected == Some(id), cx).on_click(cx.listener(
        move |this, event: &gpui::ClickEvent, window, cx| {
            this.open_document(id, event.click_count() >= 2, true, window, cx);
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_tree_distinguishes_same_named_assets_and_keeps_empty_folders() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for folder in ["a", "b", "empty", "script"] {
            std::fs::create_dir_all(dir.path().join("gamedata").join(folder))?;
        }
        for folder in ["a", "b"] {
            std::fs::write(
                dir.path().join("gamedata").join(folder).join("same.txt"),
                b"",
            )?;
        }
        std::fs::write(dir.path().join("gamedata/script/Music.csb"), b"")?;
        let (game, _) = GameSession::open(dir.path())?;
        let roots = Workspace::file_tree_items(&game, ROOT);
        let data = roots.iter().find(|item| item.id == "/gamedata").unwrap();
        let [a, b, empty, _script] = data.children.as_slice() else {
            panic!("expected all four game folders");
        };
        assert_eq!(a.id, "/gamedata/a");
        assert_eq!(b.id, "/gamedata/b");
        for (folder, leaf) in [(a, &a.children[0]), (b, &b.children[0])] {
            let id: usize = leaf.id.parse()?;
            assert_eq!(leaf.label, "same.txt");
            assert_eq!(
                game.index.assets[id].path,
                format!("{}/same.txt", folder.id)
            );
        }
        assert_eq!(empty.id, "/gamedata/empty");
        assert!(empty.is_folder() && empty.children.is_empty());
        Ok(())
    }
}
