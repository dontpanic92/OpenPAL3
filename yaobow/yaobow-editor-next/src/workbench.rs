use std::{collections::BTreeSet, ops::Range, path::PathBuf};

use anyhow::Context as _;
use gpui::{
    Context, Entity, ObjectFit, PathPromptOptions, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, Window, div, img, prelude::*, px, rgb, uniform_list,
};

use crate::{
    asset_documents::{self, AssetReader, Document, Preview},
    game_library::{self, AssetKind, Entry, GameSession, PAL4, ROOT},
    model_preview::ModelData,
    radiance_viewport::{self, ModelView, Orbit},
    search_field::SearchField,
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
}

pub struct Workbench {
    settings: Option<PathBuf>,
    games: Vec<PathBuf>,
    workspace: Option<Workspace>,
    search: Entity<SearchField>,
    _search_changed: Subscription,
    query: String,
    busy: Option<&'static str>,
    error: Option<String>,
    notice: Option<String>,
    show_warnings: bool,
}

impl Workbench {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let saved = game_library::settings_path().and_then(|path| {
            let games = game_library::load_games(&path)?;
            Ok((path, games))
        });
        let (settings, games, error) = match saved {
            Ok((path, games)) => (Some(path), games, None),
            Err(error) => (None, Vec::new(), Some(format!("{error:#}"))),
        };
        let search = cx.new(SearchField::new);
        let _search_changed = cx.observe(&search, |this, search, cx| {
            let query = search.read(cx).query();
            if query != this.query {
                this.query = query.to_owned();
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
            .find(|doc| Some(doc.asset) == work.selected);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(rgb(0x34445a))
            .child(
                div()
                    .id("asset-tabs")
                    .flex()
                    .gap_1()
                    .overflow_x_scroll()
                    .bg(rgb(0x243040))
                    .children(work.documents.iter().map(|doc| {
                        let id = doc.asset;
                        let name = work.game.assets[id].name.clone();
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .when(work.selected == Some(id), |tab| tab.bg(rgb(0x385376)))
                            .child(
                                button(("asset-tab", id), name)
                                    .when(!doc.pinned, |tab| tab.italic())
                                    .on_click(cx.listener(
                                        move |this, event: &gpui::ClickEvent, _, cx| {
                                            this.open_document(
                                                id,
                                                event.click_count() >= 2,
                                                true,
                                                cx,
                                            );
                                        },
                                    )),
                            )
                            .child(button(("close-tab", id), "×").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.close_document(id, cx);
                                },
                            )))
                    })),
            )
            .map(|panel| match active {
                Some(doc) => match &doc.preview {
                    Preview::Texture(texture) => {
                        let id = doc.asset;
                        let width = px(texture.width as f32 * doc.zoom as f32 / 100.);
                        let height = px(texture.height as f32 * doc.zoom as f32 / 100.);
                        panel
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .p_2()
                                    .child(format!("{} × {} px", texture.width, texture.height))
                                    .children([(-25, "−"), (25, "+")].map(|(delta, label)| {
                                        button(("zoom", (delta > 0) as usize), label).on_click(
                                            cx.listener(move |this, _, _, cx| {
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
                                            }),
                                        )
                                    }))
                                    .child(format!("{}%", doc.zoom)),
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
                    Preview::Metadata => {
                        panel.child(heading("Preview unavailable for this asset type."))
                    }
                    Preview::Model { surface, view } => {
                        if let Some(error) = &view.borrow().error {
                            panel.child(heading(error.clone()))
                        } else {
                            let surface = surface.clone();
                            let controls: [(&str, fn(&mut Orbit)); 7] = [
                                ("←", |orbit| orbit.yaw -= 0.25),
                                ("→", |orbit| orbit.yaw += 0.25),
                                ("↑", |orbit| orbit.pitch = (orbit.pitch + 0.2).min(1.45)),
                                ("↓", |orbit| orbit.pitch = (orbit.pitch - 0.2).max(-1.45)),
                                ("+", |orbit| orbit.zoom = (orbit.zoom / 1.2).max(0.4)),
                                ("−", |orbit| orbit.zoom = (orbit.zoom * 1.2).min(4.)),
                                ("Reset", |orbit| *orbit = Orbit::default()),
                            ];
                            panel
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .p_2()
                                        .child("Orbit")
                                        .children(controls.into_iter().enumerate().map(
                                            |(index, (label, adjust))| {
                                                let view = view.clone();
                                                button(("model-camera", index), label).on_click(
                                                    cx.listener(move |_, _, _, cx| {
                                                        view.borrow_mut().adjust(adjust);
                                                        cx.notify();
                                                    }),
                                                )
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
                    Preview::Loading => panel.child(heading("Loading asset preview...")),
                    Preview::Failed(error) => panel.child(heading(error.clone())),
                },
                None => panel.child(heading("Select an asset to open a preview tab.")),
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
            .child(div().text_xl().child("Game Library"))
            .child(
                div()
                    .text_color(rgb(0xa4b5c8))
                    .child("Open a PAL4 installation to explore it. No project required."),
            )
            .when(self.settings.is_some() && self.busy.is_none(), |panel| {
                panel.child(
                    button("add-game", "+ Add PAL4 installation")
                        .on_click(cx.listener(|this, _, _, cx| this.add_game(cx))),
                )
            })
            .children(self.games.iter().enumerate().map(|(index, path)| {
                let path = path.clone();
                button(("game", index), PAL4)
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa4b5c8))
                            .child(path.display().to_string()),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_game(path.clone(), None, cx)),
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
                                row_button(row, format!("{prefix} {name}"), false)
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
                                        .text_color(rgb(0xa4b5c8))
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
                div()
                    .flex()
                    .flex_shrink_0()
                    .px_2()
                    .pt_2()
                    .child(self.search.clone()),
            )
            .child(
                div().flex().flex_wrap().gap_1().px_2().py_2().children(
                    std::iter::once(None)
                        .chain(AssetKind::ALL.map(Some))
                        .enumerate()
                        .map(|(index, kind)| {
                            button(("category", index), kind.map_or("All", AssetKind::label))
                                .text_sm()
                                .when(work.category == kind, |button| button.bg(rgb(0x385376)))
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
            .child(heading(format!("Search results · {}", work.results.len())))
            .map(|panel| {
                if work.results.is_empty() {
                    panel.child(div().p_3().child("No matching assets."))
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
                    .bg(rgb(0x243040))
                    .child(button("back", "Game Library").on_click(cx.listener(
                        |this, _, _, cx| {
                            if this.busy.is_none() {
                                this.workspace = None;
                                this.error = None;
                                this.notice = None;
                                cx.notify();
                            }
                        },
                    )))
                    .child(PAL4),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(255.))
                            .flex_none()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .bg(rgb(0x202b39))
                            .child(div().flex().gap_1().p_2().children(
                                [(SidebarTab::Files, "Files"), (SidebarTab::Search, "Search")].map(
                                    |(tab, label)| {
                                        button(("sidebar-tab", tab as usize), label)
                                            .when(work.sidebar_tab == tab, |tab| {
                                                tab.bg(rgb(0x385376))
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(work) = &mut this.workspace {
                                                    work.sidebar_tab = tab;
                                                    cx.notify();
                                                }
                                            }))
                                    },
                                ),
                            ))
                            .map(|sidebar| match work.sidebar_tab {
                                SidebarTab::Files => sidebar.child(self.file_tree(work, cx)),
                                SidebarTab::Search => sidebar.child(self.search_panel(work, cx)),
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(self.documents(work, cx)),
                    )
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .bg(rgb(0x202b39))
                            .child(heading("Inspector"))
                            .child(div().p_3().flex().flex_col().gap_2().overflow_hidden().map(
                                |panel| {
                                    match selected {
                                        Some(asset) => panel
                                            .child(div().truncate().child(asset.name.clone()))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(rgb(0xa4b5c8))
                                                    .child(asset.kind.label()),
                                            )
                                            .child(div().text_sm().child("Original game asset"))
                                            .child(
                                                button("export-original", "Export Original…")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.export_selected(cx)
                                                    })),
                                            ),
                                        None => panel.child("Select a file to inspect it."),
                                    }
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x243040))
                    .child(div().min_w_0().truncate().child(selected.map_or_else(
                        || format!("{} assets · Read only", work.game.assets.len()),
                        |asset| asset.path.clone(),
                    )))
                    .when(!work.game.warnings.is_empty(), |bar| {
                        bar.child(
                            button(
                                "warnings",
                                format!("{} indexing warnings", work.game.warnings.len()),
                            )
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
            .bg(rgb(0x19212c))
            .text_color(rgb(0xe2e8f0))
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_3().py_2().bg(rgb(0x65343c)).child(error))
            })
            .when_some(self.notice.clone(), |view, notice| {
                view.child(div().px_3().py_2().bg(rgb(0x28463c)).child(notice))
            })
            .when_some(self.busy, |view, busy| {
                view.child(div().px_3().py_2().bg(rgb(0x243040)).child(busy))
            })
            .map(|view| match &self.workspace {
                Some(work) => view.child(self.explorer(work, cx)),
                None => view.child(self.library(cx)),
            })
    }
}

fn heading(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .px_3()
        .py_2()
        .text_sm()
        .text_color(rgb(0xa4b5c8))
        .child(label.into())
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(0x2b3a4c))
        .hover(|style| style.bg(rgb(0x385376)))
        .cursor_pointer()
        .child(label.into())
}

fn row_button(row: usize, label: String, selected: bool) -> Stateful<gpui::Div> {
    div()
        .id(row)
        .h(px(27.))
        .px_2()
        .flex()
        .items_center()
        .cursor_pointer()
        .when(selected, |row| row.bg(rgb(0x385376)))
        .hover(|row| row.bg(rgb(0x314764)))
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
    row_button(row, label, selected == Some(id)).on_click(cx.listener(
        move |this, event: &gpui::ClickEvent, _, cx| {
            this.open_document(id, event.click_count() >= 2, reveal, cx);
        },
    ))
}
