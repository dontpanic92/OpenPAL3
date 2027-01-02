use std::{collections::BTreeSet, ops::Range, path::PathBuf};

use anyhow::Context as _;
use gpui::{
    Context, Entity, ObjectFit, PathPromptOptions, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, Window, div, img, prelude::*, px, uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    description_list::DescriptionList,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
    input::{Input, InputEvent, InputState},
    resizable::{h_resizable, resizable_panel},
    spinner::Spinner,
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    toolbar::Toolbar,
};

use crate::{
    asset_documents::{self, AssetReader, Document, Preview},
    game_library::{self, AssetKind, Entry, GameSession, PAL4, ROOT},
    model_preview::ModelData,
    radiance_viewport::{self, ModelView, Orbit},
};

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
    expanded: BTreeSet<String>,
    tree: Vec<(usize, String, usize)>,
    results: Vec<usize>,
    category: Option<AssetKind>,
    tree_scroll: UniformListScrollHandle,
    result_scroll: UniformListScrollHandle,
}

impl Workspace {
    fn new(game: GameSession, reader: AssetReader, query: &str) -> Self {
        let results = game.search(query, None);
        let mut this = Self {
            game,
            reader,
            documents: Vec::new(),
            document_scroll: gpui::ScrollHandle::new(),
            sidebar_tab: SidebarTab::Files,
            selected: None,
            expanded: BTreeSet::from([ROOT.to_owned()]),
            tree: Vec::new(),
            results,
            category: None,
            tree_scroll: UniformListScrollHandle::new(),
            result_scroll: UniformListScrollHandle::new(),
        };
        this.refresh_tree();
        this
    }

    fn refresh_tree(&mut self) {
        fn visit(
            work: &Workspace,
            path: &str,
            depth: usize,
            rows: &mut Vec<(usize, String, usize)>,
        ) {
            if let Some(entries) = work.game.folders.get(path) {
                for (index, entry) in entries.iter().enumerate() {
                    rows.push((depth, path.to_owned(), index));
                    if let Entry::Folder { path, .. } = entry
                        && work.expanded.contains(path)
                    {
                        visit(work, path, depth + 1, rows);
                    }
                }
            }
        }
        let mut rows = Vec::new();
        visit(self, ROOT, 0, &mut rows);
        self.tree = rows;
    }

    fn select(&mut self, id: usize, reveal: bool) {
        self.selected = Some(id);
        if reveal {
            let mut path = self.game.assets[id].path.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                if parent.is_empty() {
                    break;
                }

                self.expanded.insert(parent.to_owned());
                path = parent;
            }
            self.refresh_tree();
            if let Some(row) = self.tree.iter().position(|(_, dir, index)| {
                matches!(self.game.folders[dir][*index], Entry::File(asset) if asset == id)
            }) {
                self.tree_scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
        } else if let Some(row) = self.results.iter().position(|asset| *asset == id) {
            self.result_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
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
    games: Vec<PathBuf>,
    workspace: Option<Workspace>,
    search: Entity<InputState>,
    _search_changed: Subscription,
    query: String,
    busy: Option<&'static str>,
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
            search,
            _search_changed,
            query: String::new(),
            busy: None,
            error,
            notice: None,
            show_warnings: false,
        }
    }

    fn refresh_results(&mut self) {
        if let Some(work) = &mut self.workspace {
            work.results = work.game.search(&self.query, work.category);
            work.result_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    fn add_game(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            starting_directory: None,
            prompt: Some("Choose the PAL4 installation".into()),
        });
        self.busy = Some("Choose a game folder...");
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let response =
                async { Ok::<_, anyhow::Error>(prompt.await.context("folder picker closed")??) }
                    .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match response {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.open_game(path, Some(settings), cx);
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

    fn open_game(&mut self, path: PathBuf, save_to: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some("Mounting archives and indexing assets...");
        self.error = None;
        cx.notify();
        let mut games = self.games.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                let (game, reader) = AssetReader::open(path).await?;
                if let Some(settings) = save_to
                    && !games.contains(&game.root)
                {
                    games.push(game.root.clone());
                    let saved = games.clone();
                    cx.background_executor()
                        .spawn(async move { game_library::save_games(&settings, &saved) })
                        .await?;
                }
                Ok::<_, anyhow::Error>((game, reader, games))
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok((game, reader, games)) => {
                        this.games = games;
                        this.workspace = Some(Workspace::new(game, reader, &this.query));
                        this.show_warnings = false;
                        this.notice = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_document(&mut self, id: usize, pinned: bool, reveal: bool, cx: &mut Context<Self>) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        work.select(id, reveal);
        if let Some(document) = work.documents.iter_mut().find(|doc| doc.asset == id) {
            document.pinned |= pinned;
        } else {
            let mut document = Document::new(id, pinned);
            let path = work.game.assets[id].path.clone();
            let texture = asset_documents::texture_format(&path);
            let dff = std::path::Path::new(&path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dff"));
            if texture.is_some() || dff {
                document.preview = Preview::Loading;
                let reader = work.reader.clone();
                document.task = Some(cx.spawn(async move |this, cx| {
                    let result = if let Some(format) = texture {
                        reader
                            .run(move |vfs| asset_documents::preview_texture(vfs, &path, format))
                            .await
                            .map(Preview::Texture)
                    } else {
                        reader
                            .run(move |vfs| ModelData::load(vfs, &path))
                            .await
                            .map(|model| {
                                let view =
                                    std::rc::Rc::new(std::cell::RefCell::new(ModelView::default()));
                                let surface = radiance_viewport::model_surface(model, view.clone());
                                Preview::Model { surface, view }
                            })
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

    fn close_document(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(work) = &mut self.workspace else {
            return;
        };
        if let Some(index) = work.documents.iter().position(|doc| doc.asset == id) {
            work.documents.remove(index);
            if work.selected == Some(id) {
                work.selected = None;
                if let Some(doc) = work
                    .documents
                    .get(index.min(work.documents.len().saturating_sub(1)))
                {
                    work.select(doc.asset, true);
                }
                work.reveal_selected_document();
            }
            cx.notify();
        }
    }

    fn export_selected(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(work) = &self.workspace else { return };
        let Some(asset) = work.selected.and_then(|id| work.game.assets.get(id)) else {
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
        let prompt = cx.prompt_for_new_path(&directory, Some(&asset.name));
        let path = asset.path.clone();
        let reader = work.reader.clone();
        let mut roots = self.games.clone();
        if !roots.contains(&work.game.root) {
            roots.push(work.game.root.clone());
        }
        self.error = None;
        self.notice = None;
        self.busy = Some("Exporting original...");
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                let Some(output) = prompt.await.context("export dialog closed")?? else {
                    return Ok(None);
                };
                let label = output.display().to_string();
                reader
                    .run(move |vfs| asset_documents::export_original(vfs, &path, &output, &roots))
                    .await?;
                Ok::<_, anyhow::Error>(Some(label))
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(Some(path)) => this.notice = Some(format!("Exported original to {path}")),
                    Ok(None) => {}
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn documents(&self, work: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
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
                            let name = work.game.assets[id].name.clone();
                            Tab::new()
                                .aria_label(format!(
                                    "{}: {name}",
                                    if doc.pinned { "Pinned" } else { "Preview" }
                                ))
                                .when(!doc.pinned, |tab| tab.italic())
                                .label(name.clone())
                                .on_click(cx.listener(
                                    move |this, event: &gpui::ClickEvent, _, cx| {
                                        this.open_document(id, event.click_count() >= 2, true, cx);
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.close_document(id, cx);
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
                    Preview::Metadata => panel.child(empty_state(
                        "No preview available",
                        "Use the inspector to export the original file.",
                    )),
                    Preview::Model { surface, view } => {
                        if let Some(error) = &view.borrow().error {
                            panel.child(Alert::error("model-error", error.clone()))
                        } else {
                            let surface = surface.clone();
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
                                .child(
                                    gpui::canvas(|_, _, _| (), {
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
                                    .w_full(),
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
            .child(div().text_xl().child("Game Library"))
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Open a PAL4 installation to explore it. No project required."),
            )
            .when(self.settings.is_some(), |panel| {
                panel.child(
                    Button::new("add-game")
                        .primary()
                        .disabled(self.busy.is_some())
                        .label("Add PAL4 installation…")
                        .on_click(cx.listener(|this, _, _, cx| this.add_game(cx))),
                )
            })
            .when(self.games.is_empty(), |panel| {
                panel.child(empty_state(
                    "No installations registered",
                    "Add a PAL4 installation to browse its original assets.",
                ))
            })
            .children(self.games.iter().enumerate().map(|(index, path)| {
                let path = path.clone();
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
                        div().flex_1().min_w_0().child(div().child(PAL4)).child(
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
                            .accessibility_label(format!("Open {PAL4} at {}", path.display()))
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_game(path.clone(), None, cx);
                            })),
                    )
            }))
    }

    fn file_tree(&self, work: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        uniform_list(
            "file-tree",
            work.tree.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let Some(work) = &this.workspace else {
                    return Vec::new();
                };
                range
                    .filter_map(|row| {
                        let (depth, dir, index) = work.tree.get(row)?;
                        Some(match &work.game.folders[dir][*index] {
                            Entry::Folder { path, name } => {
                                let path = path.clone();
                                let prefix = if work.expanded.contains(&path) {
                                    "▾"
                                } else {
                                    "▸"
                                };
                                row_button(row, format!("{prefix} {name}"), false, cx)
                                    .pl(px(8. + *depth as f32 * 14.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(work) = &mut this.workspace {
                                            if !work.expanded.remove(&path) {
                                                work.expanded.insert(path.clone());
                                            }
                                            work.refresh_tree();
                                            cx.notify();
                                        }
                                    }))
                            }
                            Entry::File(id) => asset_row(
                                row,
                                work.game.assets[*id].name.clone(),
                                *id,
                                work.selected,
                                false,
                                cx,
                            )
                            .pl(px(22. + *depth as f32 * 14.)),
                        })
                    })
                    .collect()
            }),
        )
        .track_scroll(&work.tree_scroll)
        .flex_1()
        .min_h_0()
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
                        let asset = &work.game.assets[id];
                        Some(
                            asset_row(row, asset.name.clone(), id, work.selected, true, cx)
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

    fn explorer(&self, work: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = work.selected.and_then(|id| work.game.assets.get(id));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_center()
                    .px_3()
                    .py_2()
                    .bg(cx.theme().muted)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("back")
                            .small()
                            .ghost()
                            .label("Game Library")
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.busy.is_none() {
                                    this.workspace = None;
                                    this.error = None;
                                    this.notice = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().truncate().child(PAL4)),
            )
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
                                            TabBar::new("explorer-tabs")
                                                .underline()
                                                .child(Tab::new().label("Files"))
                                                .child(Tab::new().label("Search"))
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
                                        .child(self.documents(work, cx)),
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
                                                            Button::new("export-original")
                                                                .small()
                                                                .outline()
                                                                .label("Export Original…")
                                                                .disabled(self.busy.is_some())
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.export_selected(cx)
                                                                    },
                                                                )),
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
                    .left(format!("{} assets · Read only", work.game.assets.len()))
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when_some(self.error.clone(), |view, error| {
                view.child(Alert::error("workbench-error", error))
            })
            .when_some(self.notice.clone(), |view, notice| {
                view.child(Alert::success("workbench-notice", notice))
            })
            .when_some(self.busy, |view, busy| view.child(loading(busy)))
            .map(|view| match &self.workspace {
                Some(work) => view.child(self.explorer(work, cx)),
                None => view.child(self.library(cx)),
            })
    }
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
        .px_2()
        .flex()
        .items_center()
        .cursor_pointer()
        .when(selected, |row| row.bg(cx.theme().list_active))
        .hover(move |row| row.bg(hover))
        .child(div().min_w_0().truncate().child(label))
}

fn asset_row(
    row: usize,
    label: String,
    id: usize,
    selected: Option<usize>,
    reveal: bool,
    cx: &mut Context<Workbench>,
) -> Stateful<gpui::Div> {
    row_button(row, label, selected == Some(id), cx).on_click(cx.listener(
        move |this, event: &gpui::ClickEvent, _, cx| {
            this.open_document(id, event.click_count() >= 2, reveal, cx);
        },
    ))
}
