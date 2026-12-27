use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPointer, UiTree},
};
use serde::Deserialize;

use crate::{
    loaders::cegui::{ui_layout_handle::UiLayoutHandle, ui_tree::build_ui_tree},
    scripting::angelscript::ContinuationState,
};

use super::{
    native_ui::{NativeLayout, Rect},
    vm_context::Pal4VmContext,
};

const CATALOG: &str = "/pal4-puzzles.json";
const ATLAS: &str = "youshang0";
const GUIDE_IMAGES: [&str; 4] = ["shang", "xia", "zuo", "you"];
const RESULT_SECONDS: f32 = 4.;
type Cell = [i32; 2];

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Puzzle,
    Jigsaw,
}

impl Kind {
    fn index(self, id: i32) -> Option<usize> {
        match self {
            Self::Puzzle if (0..6).contains(&id) => Some(id as usize),
            Self::Jigsaw if (0..12).contains(&id) => Some(6 + id as usize),
            _ => None,
        }
    }

    fn layout(self) -> &'static str {
        match self {
            Self::Puzzle => "/gamedata/ui/layouts/puzzleWindow.xml",
            Self::Jigsaw => "/gamedata/ui/layouts/jigsawWindow.xml",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum TileArt {
    Glyph(u32),
    Image(String),
}

#[derive(Clone, Deserialize)]
struct Tile(i32, i32, i32, i32, i32, TileArt);

impl Tile {
    fn pos(&self) -> Cell {
        [self.1, self.2]
    }

    fn size(&self) -> Cell {
        [self.3, self.4]
    }

    fn cells_at(&self, [x, y]: Cell) -> impl Iterator<Item = Cell> + use<> {
        let [w, h] = self.size();
        (x..x + w).flat_map(move |x| (y..y + h).map(move |y| [x, y]))
    }

    fn image(&self, selected: bool) -> &str {
        match &self.5 {
            TileArt::Image(name) => name,
            TileArt::Glyph(_) => match (self.size(), selected) {
                ([2, 2], false) => "fang",
                ([2, 2], true) => "fang2",
                ([2, 1], false) => "heng",
                ([2, 1], true) => "heng2",
                ([1, 2], false) => "shu",
                ([1, 2], true) => "shu2",
                (_, false) => "fangxiao",
                (_, true) => "fangxiao2",
            },
        }
    }

    fn frame(&self, selected: bool, focused: bool) -> Option<&'static str> {
        match (&self.5, selected, focused) {
            (TileArt::Image(_), true, _) => Some("xuanzhekuang2"),
            (TileArt::Image(_), false, true) => Some("xuanzhekuang3"),
            (TileArt::Glyph(_), _, true) => Some(match self.size() {
                [2, 2] => "fang3",
                [2, 1] => "heng3",
                [1, 2] => "shu3",
                _ => "fangxiao3",
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Goal {
    Exit([i32; 5]),
    Classes(Vec<[i32; 3]>),
}

#[derive(Clone, Deserialize)]
struct Descriptor {
    size: Cell,
    tile_size: [f32; 2],
    tile_offset: [f32; 2],
    cells: Vec<[i32; 3]>,
    pieces: Vec<Tile>,
    goals: Goal,
    flash: Vec<[i32; 4]>,
    focus: i32,
    limit: u32,
    move_limited: bool,
    intro_string: Option<i32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Running,
    Result { won: bool, remaining: f32 },
    Closed(bool),
}

#[derive(Clone)]
struct Board {
    data: Descriptor,
    occupied: Vec<i32>,
    focus: usize,
    selected: Option<usize>,
    count: u32,
    second: f32,
    phase: Phase,
}

impl Board {
    fn new(data: Descriptor) -> Result<Self> {
        let [w, h] = data.size;
        ensure!(
            (1..=16).contains(&w) && (1..=16).contains(&h),
            "invalid board size"
        );
        ensure!(
            data.tile_size.into_iter().all(|s| s.is_finite() && s > 0.),
            "invalid tile pitch"
        );
        ensure!(
            data.tile_offset.into_iter().all(f32::is_finite),
            "invalid tile offset"
        );
        ensure!(data.limit > 0, "empty board limit");
        let focus = data
            .pieces
            .iter()
            .position(|tile| tile.0 == data.focus)
            .context("initial focus references a missing tile")?;
        let mut board = Self {
            occupied: vec![0; (w * h) as usize],
            focus,
            selected: None,
            count: data.limit,
            second: 0.,
            phase: Phase::Running,
            data,
        };
        for &[x, y, value] in &board.data.cells {
            let i = board.index([x, y]).context("special cell outside board")?;
            ensure!(
                matches!(value, -2 | -1) && board.occupied[i] == 0,
                "invalid special cell"
            );
            board.occupied[i] = value;
        }
        for (index, tile) in board.data.pieces.iter().enumerate() {
            let [x, y] = tile.pos();
            ensure!(
                tile.0 > 0
                    && !board.data.pieces[..index].iter().any(|p| p.0 == tile.0)
                    && board.index([x, y]).is_some(),
                "invalid tile ID or origin"
            );
            ensure!(
                match &tile.5 {
                    TileArt::Glyph(code) =>
                        !board.data.move_limited
                            && char::from_u32(*code).is_some()
                            && matches!(tile.size(), [1 | 2, 1 | 2]),
                    TileArt::Image(name) =>
                        board.data.move_limited && !name.is_empty() && tile.size() == [1, 1],
                },
                "invalid tile art or footprint"
            );
            for cell in tile.cells_at(tile.pos()) {
                let i = board.index(cell).context("tile outside board")?;
                ensure!(board.occupied[i] == 0, "overlapping tile");
                board.occupied[i] = tile.0;
            }
        }
        let valid_target = |id, x, y| {
            board.index([x, y]).is_some() && board.data.pieces.iter().any(|tile| tile.0 == id)
        };
        ensure!(
            match &board.data.goals {
                Goal::Exit([id, x, y, x2, y2]) =>
                    !board.data.move_limited
                        && valid_target(*id, *x, *y)
                        && valid_target(*id, *x2, *y2),
                Goal::Classes(goals) =>
                    board.data.move_limited
                        && !goals.is_empty()
                        && goals.iter().all(|&[id, x, y]| valid_target(id, x, y)),
            },
            "invalid board goals"
        );
        ensure!(
            board.data.flash.iter().all(|&[x, y, direction, offset]| {
                board.index([x, y]).is_some()
                    && (0..=3).contains(&direction)
                    && (0..=2).contains(&offset)
            }),
            "invalid guide"
        );
        Ok(board)
    }

    fn index(&self, [x, y]: Cell) -> Option<usize> {
        let [w, h] = self.data.size;
        ((0..w).contains(&x) && (0..h).contains(&y)).then(|| (y * w + x) as usize)
    }

    fn at(&self, cell: Cell) -> i32 {
        self.index(cell).map_or(-2, |index| self.occupied[index])
    }

    fn piece(&self, id: i32) -> Option<usize> {
        self.data.pieces.iter().position(|tile| tile.0 == id)
    }

    fn solved(&self) -> bool {
        match &self.data.goals {
            Goal::Exit([id, x, y, x2, y2]) => {
                self.at([*x, *y]) == *id || self.at([*x2, *y2]) == *id
            }
            Goal::Classes(goals) => goals.iter().all(|&[id, x, y]| {
                self.piece(self.at([x, y])).is_some_and(|i| {
                    self.data.pieces[i].image(false)
                        == self.data.pieces[self.piece(id).unwrap()].image(false)
                })
            }),
        }
    }

    fn slide(&mut self, index: usize, dest: Cell) -> bool {
        if self.phase != Phase::Running || self.count == 0 || self.index(dest).is_none() {
            return false;
        }
        let tile = &self.data.pieces[index];
        let [x, y] = tile.pos();
        let use_exit = matches!(self.data.goals, Goal::Exit([id, ..]) if id == tile.0);
        if x.abs_diff(dest[0]) + y.abs_diff(dest[1]) > 1
            || tile.cells_at(dest).any(|cell| {
                let value = self.at(cell);
                value != 0 && value != tile.0 && (value != -1 || !use_exit)
            })
        {
            return false;
        }
        for cell in tile.cells_at(tile.pos()) {
            let i = self.index(cell).unwrap();
            self.occupied[i] = 0;
        }
        for cell in tile.cells_at(dest) {
            let i = self.index(cell).unwrap();
            self.occupied[i] = tile.0;
        }
        [self.data.pieces[index].1, self.data.pieces[index].2] = dest;
        if self.data.move_limited {
            self.count -= 1;
        }
        self.evaluate();
        true
    }

    fn evaluate(&mut self) {
        if self.solved() {
            self.finish(true);
        } else if self.count == 0 {
            self.finish(false);
        }
    }

    fn finish(&mut self, won: bool) {
        self.phase = Phase::Result {
            won,
            remaining: RESULT_SECONDS,
        };
    }

    fn tick(&mut self, delta: f32) {
        match self.phase {
            Phase::Running if !self.data.move_limited => {
                self.second += delta;
                let seconds = self.second.trunc();
                self.second -= seconds;
                self.count = self.count.saturating_sub(seconds as u32);
                if self.count == 0 {
                    self.finish(false);
                }
            }
            Phase::Result { won, remaining } => {
                self.phase = if delta >= remaining {
                    Phase::Closed(won)
                } else {
                    Phase::Result {
                        won,
                        remaining: remaining - delta,
                    }
                };
            }
            _ => {}
        }
    }

    fn click(&mut self, cell: Cell) {
        if self.phase != Phase::Running {
            return;
        }
        if let Some(index) = self.piece(self.at(cell)) {
            self.selected = Some(index);
            self.evaluate();
        } else if let Some(index) = self.selected {
            let tile = &self.data.pieces[index];
            let [x, y] = tile.pos();
            let [w, h] = tile.size();
            self.slide(
                index,
                [
                    if cell[0] > x {
                        cell[0] - w + 1
                    } else {
                        cell[0]
                    },
                    if cell[1] > y {
                        cell[1] - h + 1
                    } else {
                        cell[1]
                    },
                ],
            );
        }
    }

    fn arrow(&mut self, axis: usize, step: i32) {
        if self.phase != Phase::Running {
            return;
        }
        if let Some(index) = self.selected {
            let mut dest = self.data.pieces[index].pos();
            dest[axis] += step;
            self.slide(index, dest);
            return;
        }
        let other = 1 - axis;
        let tile = &self.data.pieces[self.focus];
        let origin = tile.pos();
        let first = origin[axis] + if step > 0 { tile.size()[axis] } else { -1 };
        for distance in 0..self.data.size[other] {
            for offset in [distance, -distance] {
                let mut pos = origin;
                pos[axis] = first;
                pos[other] += offset;
                while self.index(pos).is_some() {
                    if let Some(index) = self.piece(self.at(pos)) {
                        self.focus = index;
                        return;
                    }
                    pos[axis] += step;
                }
            }
        }
    }

    fn enter(&mut self) {
        if self.phase == Phase::Running {
            if let Some(index) = self.selected {
                self.focus = index;
            }
            self.selected = Some(self.focus);
            self.evaluate();
        }
    }

    fn escape(&mut self) {
        if self.phase == Phase::Running {
            if let Some(index) = self.selected.take() {
                self.focus = index;
            } else {
                self.close();
            }
        }
    }

    fn close(&mut self) {
        if self.phase == Phase::Running {
            self.phase = Phase::Closed(false);
        }
    }

    fn result(&self) -> bool {
        matches!(
            self.phase,
            Phase::Result { won: true, .. } | Phase::Closed(true)
        )
    }

    fn closed(&self) -> bool {
        matches!(self.phase, Phase::Closed(_))
    }
}

pub(super) struct PuzzleWindow {
    board: Board,
    art: NativeLayout,
    tree: UiTree,
    bounds: Rect,
    count_template: String,
    intro: Option<String>,
    board_pressed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        collections::{HashSet, VecDeque},
        rc::Rc,
    };

    fn example(move_limited: bool) -> Board {
        let art = |name: &str| {
            if move_limited {
                TileArt::Image(name.into())
            } else {
                TileArt::Glyph('A' as u32)
            }
        };
        Board::new(Descriptor {
            size: [4, 3],
            tile_size: [10., 10.],
            tile_offset: [0., 0.],
            cells: if move_limited {
                vec![]
            } else {
                vec![[2, 1, -1], [3, 1, -2]]
            },
            pieces: vec![
                Tile(1, 2, 0, 1, 1, art("other")),
                Tile(2, 0, 1, 1, 1, art("target")),
                Tile(3, 1, 0, 1, 1, art("target")),
            ],
            goals: if move_limited {
                Goal::Classes(vec![[2, 1, 1]])
            } else {
                Goal::Exit([2, 2, 1, 2, 2])
            },
            flash: vec![],
            focus: 1,
            limit: 1,
            move_limited,
            intro_string: None,
        })
        .unwrap()
    }

    #[test]
    fn puzzle_rejects_blocked_cells_and_times_out_on_the_second_boundary() {
        let mut board = example(false);
        board.enter();
        board.arrow(1, 1);
        assert_eq!((board.at([2, 0]), board.at([2, 1])), (1, -1));
        board.escape();
        assert!(!board.closed());
        board.click([0, 1]);
        board.click([2, 1]);
        assert_eq!(board.at([0, 1]), 2);
        board.click([1, 1]);
        board.tick(0.75);
        assert_eq!(board.count, 1);
        board.click([2, 1]);
        assert!(board.result());
        board.close();
        board.escape();
        assert!(!board.closed());
        board.tick(3.75);
        assert!(!board.closed());
        board.tick(0.25);
        assert!(board.closed() && board.result());

        let mut timeout = example(false);
        timeout.tick(0.75);
        timeout.tick(0.25);
        assert_eq!(timeout.count, 0);
        assert!(!timeout.slide(1, [1, 1]));
        timeout.tick(4.);
        assert!(timeout.closed() && !timeout.result());
    }

    #[test]
    fn jigsaw_accepts_equivalent_class_on_the_last_move_but_not_the_wrong_class() {
        let mut board = example(true);
        board.arrow(0, -1);
        assert_eq!(board.focus, 2);
        board.enter();
        board.arrow(0, 1);
        assert_eq!(board.count, 1, "collision does not spend a move");
        board.arrow(1, 1);
        assert_eq!(board.at([1, 1]), 3);
        assert_eq!(board.count, 0);
        assert!(board.result());

        let mut failed = example(true);
        failed.enter();
        failed.arrow(1, 1);
        assert_eq!(failed.count, 0);
        assert!(!failed.result() && !failed.closed());
        failed.tick(4.);
        assert!(failed.closed() && !failed.result());

        let mut cancelled = example(true);
        cancelled.enter();
        cancelled.escape();
        assert!(!cancelled.closed());
        cancelled.escape();
        assert!(cancelled.closed() && !cancelled.result());
    }

    fn shortest_solution(board: Board, move_bound: u32) -> Option<(u32, Board)> {
        let positions = |board: &Board| board.data.pieces.iter().map(Tile::pos).collect::<Vec<_>>();
        let group = |tile: &Tile| {
            let exit = matches!(board.data.goals, Goal::Exit([id, ..]) if id == tile.0);
            let class = match &tile.5 {
                TileArt::Image(name) => name.clone(),
                TileArt::Glyph(_) => String::new(),
            };
            (tile.size(), exit, class)
        };
        let mut groups = std::collections::BTreeMap::<_, Vec<usize>>::new();
        for (index, tile) in board.data.pieces.iter().enumerate() {
            groups.entry(group(tile)).or_default().push(index);
        }
        // Equivalent tiles can swap IDs without changing a reachable goal.
        let key = |board: &Board| {
            let mut result = Vec::with_capacity(board.data.pieces.len());
            for group in groups.values() {
                let start = result.len();
                result.extend(group.iter().map(|&index| board.data.pieces[index].pos()));
                result[start..].sort_unstable();
            }
            result
        };
        let mut seen = HashSet::from([key(&board)]);
        let mut queue = VecDeque::from([(board, 0)]);
        while let Some((board, moves)) = queue.pop_front() {
            if moves == move_bound || board.count == 0 {
                continue;
            }
            for (index, [x, y]) in positions(&board).into_iter().enumerate() {
                for dest in [[x - 1, y], [x + 1, y], [x, y - 1], [x, y + 1]] {
                    let mut next = board.clone();
                    if !next.slide(index, dest) {
                        continue;
                    }
                    if next.result() {
                        return Some((moves + 1, next));
                    }
                    if seen.insert(key(&next)) {
                        queue.push_back((next, moves + 1));
                    }
                }
            }
        }
        None
    }

    #[test]
    #[ignore = "requires local PAL4 assets and imported boards; set PAL4_ASSET_ROOT and PAL4_PUZZLE_CATALOG"]
    fn original_puzzle_boards_load_their_assets_and_match_native_solution_lengths() {
        use crate::openpal4::{gameplay::GameplayCatalog, object_blend::tests::Factory};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let catalog = std::env::var_os("PAL4_PUZZLE_CATALOG")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::Path::new(&root).join("pal4-puzzles.json"));
        let data: Vec<Descriptor> =
            serde_json::from_slice(&std::fs::read(catalog).unwrap()).unwrap();
        assert_eq!(data.len(), 18);
        let vfs = packfs::init_virtual_fs(root, None);
        let strings = GameplayCatalog::load(&vfs).unwrap().game_strings;
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            Factory::default(),
        ))));
        let layouts = [Kind::Puzzle, Kind::Jigsaw].map(|kind| {
            UiLayoutHandle::try_create_with_imagesets(&vfs, kind.layout(), cache.clone(), &["zi0"])
                .unwrap()
        });
        // Shortest move counts independently found and replayed in both retail builds.
        let native = [17, 16, 23, 19, 23, 28, 3, 3, 3, 3, 4, 4, 4, 4, 4, 3, 4, 5];
        for (index, (data, moves)) in data.into_iter().zip(native).enumerate() {
            let layout = layouts[usize::from(index >= 6)].clone();
            let board = Board::new(data).unwrap();
            assert!(!board.solved());
            let (steps, solved) = shortest_solution(board.clone(), moves)
                .unwrap_or_else(|| panic!("variant {index} exceeded the native move count"));
            assert_eq!(steps, moves, "variant {index}");
            let window = PuzzleWindow::with_layout(board, layout, &strings).unwrap();
            assert!(window.count_template.contains("%d"));
            assert!(window.bounds.x > 140. && window.bounds.y > 40.);
            if index == 6 {
                let mut window = Some(window);
                let mut result = false;
                let pending = PuzzleWindow::poll(&mut window, &mut result);
                assert!(matches!(pending, ContinuationState::Loop));
                assert!(!window.as_ref().unwrap().result());
                window.as_mut().unwrap().board = solved;
                assert!(window.as_ref().unwrap().result());
                window.as_mut().unwrap().tick(3.5);
                let pending = PuzzleWindow::poll(&mut window, &mut result);
                assert!(matches!(pending, ContinuationState::Loop));
                window.as_mut().unwrap().tick(0.5);
                let done = PuzzleWindow::poll(&mut window, &mut result);
                assert!(matches!(done, ContinuationState::Completed));
                assert!(window.is_none() && result);
            }
        }
    }
}

impl PuzzleWindow {
    pub(super) fn open(context: &Pal4VmContext, kind: Kind, id: i32) -> Result<Self> {
        let index = kind.index(id).context("unknown board variant")?;
        let vfs = context.loader.vfs();
        let bytes = vfs
            .read_to_end(CATALOG)
            .context("loading pal4-puzzles.json")?;
        let descriptors: Vec<Descriptor> =
            serde_json::from_slice(&bytes).context("invalid PAL4 board catalog")?;
        ensure!(descriptors.len() == 18, "incomplete PAL4 board catalog");
        let data = descriptors.into_iter().nth(index).unwrap();
        ensure!(
            data.move_limited == matches!(kind, Kind::Jigsaw),
            "board kind does not match its slot"
        );
        let cache = context
            .session()
            .texture_cache()
            .context("no puzzle texture cache")?;
        let layout = UiLayoutHandle::try_create_with_imagesets(vfs, kind.layout(), cache, &["zi0"])
            .context("missing puzzle layout")?;
        let strings = context.loader.gameplay_catalog()?;
        Self::with_layout(Board::new(data)?, layout, &strings.game_strings)
    }

    fn with_layout(
        board: Board,
        layout: ComRc<radiance_scripting::comdef::services::IUiLayoutHandle>,
        strings: &std::collections::BTreeMap<i32, String>,
    ) -> Result<Self> {
        let mut tree = build_ui_tree(&layout);
        let art = NativeLayout(Some(layout));
        let bounds = art.rect("StaticBoard");
        ensure!(
            bounds.w > 0. && bounds.h > 0.,
            "missing puzzle board control"
        );
        ensure!(
            tree.node_by_name_mut("BtnClose").is_some(),
            "missing puzzle close control"
        );
        ensure!(
            art.find("StaticStep").is_some(),
            "missing puzzle counter control"
        );
        let intro = board
            .data
            .intro_string
            .map(|id| {
                ensure!(
                    art.find("StaticText").is_some(),
                    "missing puzzle text control"
                );
                strings
                    .get(&id)
                    .cloned()
                    .with_context(|| format!("missing puzzle text {id}"))
            })
            .transpose()?;
        let format_id = if board.data.move_limited { 245 } else { 233 };
        let count_template = strings
            .get(&format_id)
            .with_context(|| format!("missing puzzle counter text {format_id}"))?
            .clone();
        for tile in &board.data.pieces {
            let images = [
                Some(tile.image(false)),
                Some(tile.image(true)),
                tile.frame(true, false),
                tile.frame(false, true),
            ];
            for name in images.into_iter().flatten() {
                ensure!(
                    art.sprite(ATLAS, name).texture() != 0,
                    "missing puzzle tile image {name}"
                );
            }
        }
        for &[_, _, direction, _] in &board.data.flash {
            let name = GUIDE_IMAGES[direction as usize];
            ensure!(
                art.sprite(ATLAS, name).texture() != 0,
                "missing puzzle guide image {name}"
            );
        }
        for name in ["gamewin", "gamelose"] {
            ensure!(
                art.sprite("zi0", name).texture() != 0,
                "missing puzzle result image {name}"
            );
        }
        Ok(Self {
            board,
            art,
            tree,
            bounds,
            count_template,
            intro,
            board_pressed: false,
        })
    }

    pub(super) fn result(&self) -> bool {
        self.board.result()
    }

    pub(super) fn closed(&self) -> bool {
        self.board.closed()
    }

    pub(super) fn poll(window: &mut Option<Self>, result: &mut bool) -> ContinuationState {
        if window.as_ref().is_some_and(|window| !window.closed()) {
            return ContinuationState::Loop;
        }
        if let Some(window) = window.take() {
            *result = window.result();
        }
        ContinuationState::Completed
    }

    pub(super) fn tick(&mut self, delta: f32) {
        self.board.tick(delta);
    }

    pub(super) fn draw(&mut self, ui: &ComRc<IUiHost>, imgui: &imgui::Ui) {
        use imgui::{Key, MouseButton::Left};
        let (screen, scale) = Rect::viewport(ui).fit(800., 600.);
        if scale <= 0. {
            return;
        }
        let [x, y] = imgui.io().mouse_pos;
        let pointer = UiPointer {
            x,
            y,
            clicked: imgui.is_mouse_clicked(Left),
            down: imgui.is_mouse_down(Left),
            released: imgui.is_mouse_released(Left),
            ..Default::default()
        };
        let [dx, dy] = self.board.data.tile_offset;
        let [w, h] = self.board.data.tile_size;
        let origin = [self.bounds.x + dx, self.bounds.y + dy];
        let px = (x - screen.x) / scale;
        let py = (y - screen.y) / scale;
        let on_board = self.bounds.contains(px, py);
        if pointer.clicked {
            self.board_pressed = on_board;
        }
        if pointer.released && std::mem::take(&mut self.board_pressed) && on_board {
            self.board.click([
                ((px - origin[0]) / w).floor() as i32,
                ((py - origin[1]) / h).floor() as i32,
            ]);
        }
        for (key, axis, step) in [
            (Key::LeftArrow, 0, -1),
            (Key::RightArrow, 0, 1),
            (Key::UpArrow, 1, -1),
            (Key::DownArrow, 1, 1),
        ] {
            if imgui.is_key_pressed(key) {
                self.board.arrow(axis, step);
            }
        }
        if imgui.is_key_pressed_no_repeat(Key::Enter)
            || imgui.is_key_pressed_no_repeat(Key::KeypadEnter)
        {
            self.board.enter();
        }
        if imgui.is_key_pressed_no_repeat(Key::Escape) {
            self.board.escape();
        }
        let counter = self
            .count_template
            .replacen("%d", &self.board.count.to_string(), 1);
        let events = self.tree.render(ui, [screen.x, screen.y], scale, pointer);
        if events
            .iter()
            .any(|e| matches!(e, UiEvent::Clicked { name, .. } if name == "BtnClose"))
        {
            self.board.close();
        }
        let draw_caption = |name, text: &str, warning| {
            let rect = self.art.rect(name);
            let [r, g, b, a] = if warning {
                [1., 0., 0., 1.]
            } else {
                [0, 1, 2, 3].map(|component| self.art.color(name, component))
            };
            ui.text_at_size_wrapped(
                screen.x + rect.x * scale,
                screen.y + rect.y * scale,
                16. * scale,
                rect.w * scale,
                r,
                g,
                b,
                a,
                text,
            );
        };
        draw_caption(
            "StaticStep",
            &counter,
            !self.board.data.move_limited && self.board.count <= 10,
        );
        if let Some(intro) = &self.intro {
            draw_caption("StaticText", intro, false);
        }
        for (index, tile) in self.board.data.pieces.iter().enumerate() {
            let [x, y] = tile.pos();
            let [tw, th] = tile.size();
            let rect = Rect {
                x: origin[0] + x as f32 * w,
                y: origin[1] + y as f32 * h,
                w: tw as f32 * w,
                h: th as f32 * h,
            };
            let selected = self.board.selected == Some(index);
            let focused = self.board.selected.is_none() && self.board.focus == index;
            self.art
                .sprite(ATLAS, tile.image(selected))
                .draw(ui, rect, screen.x, screen.y, scale);
            if let Some(frame) = tile.frame(selected, focused) {
                self.art
                    .sprite(ATLAS, frame)
                    .draw(ui, rect, screen.x, screen.y, scale);
            }
            if let TileArt::Glyph(code) = tile.5 {
                let glyph = char::from_u32(code).unwrap().to_string();
                let size = 22. * scale;
                let x = screen.x + (rect.x + rect.w * 0.5) * scale
                    - ui.text_width_size(size, &glyph) * 0.5;
                let y = screen.y + (rect.y + rect.h * 0.5) * scale
                    - ui.text_height_size(size, 0., &glyph) * 0.5;
                ui.text_at_size(x, y, size, 1., 1., 1., 1., &glyph);
            }
        }
        for &[x, y, direction, offset] in &self.board.data.flash {
            let mut x = x as f32 * w;
            let mut y = y as f32 * h;
            let nudge = match offset {
                1 => w * 0.6,
                2 => w * 0.3,
                _ => 0.,
            };
            let edge = |start, extent| start + if start == 0. { 0. } else { extent } - 19.;
            if direction < 2 {
                y = edge(y, h);
                x += nudge;
            } else {
                x = edge(x, w);
                y += nudge;
            }
            let rect = Rect {
                x: origin[0] + x,
                y: origin[1] + y,
                w: 38.,
                h: 38.,
            };
            self.art
                .sprite(ATLAS, GUIDE_IMAGES[direction as usize])
                .draw(ui, rect, screen.x, screen.y, scale);
        }
        if let Phase::Result { won, .. } = self.board.phase {
            self.art
                .sprite("zi0", if won { "gamewin" } else { "gamelose" })
                .draw(
                    ui,
                    Rect {
                        x: 323.,
                        y: 223.,
                        w: 154.,
                        h: 154.,
                    },
                    screen.x,
                    screen.y,
                    scale,
                );
        }
    }
}
