use std::io;
use std::path::{Path, PathBuf};
use radiance::platform_time::Instant;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::math::Vec3;
use serde::{Deserialize, Serialize};

use super::{
    appraisal_art::{AppraisalResultNote, AppraisalVerdictNote},
    comdef::{IPal3MinigameGallery, IPal3MinigameGalleryImpl},
};
use crate::scripting::sce::vm::ScriptInstanceId;
use crate::ydirs;

/// Native PAL3 cover minigame slots (`0xDBA250..=0xDBA252`, registry
/// `SOFTWARE\SOFTSTAR\PAL3_S_GAME` DWORDs `S_GAME_A`, `S_GAME_B`, `S_GAME_C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum MinigameKind {
    /// `0xDBA250` (`S_GAME_A`): Hide-and-Seek / 山道捉迷藏 (`0x406ff0`, global proc 99).
    Mountain = 0,
    /// `0xDBA251` (`S_GAME_B`): Appraisal / 鉴定 (game state 8, `0x527950`).
    Appraisal = 1,
    /// `0xDBA252` (`S_GAME_C`): Skiing / 滑雪 (game state 11, `0x52ec90`).
    Skiing = 2,
}

impl MinigameKind {
    pub const ALL: [Self; 3] = [Self::Mountain, Self::Appraisal, Self::Skiing];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// App-level PAL3 minigame unlock persistence (`minigames.json`), mirroring
/// native `HKLM\SOFTWARE\SOFTSTAR\PAL3_S_GAME` (`S_GAME_A`/`B`/`C`) and
/// parallel to `MovieUnlocks` (`movies.json`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MinigameUnlocks {
    #[serde(default)]
    unlocked: [bool; 3],
}

impl MinigameUnlocks {
    pub fn path() -> PathBuf {
        ydirs::save_dir()
            .join(crate::GameType::PAL3.app_name())
            .join("minigames.json")
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match crate::storage::read(path) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn is_unlocked(&self, kind: MinigameKind) -> bool {
        self.unlocked[kind.index()]
    }

    pub fn merge(&mut self, flags: [bool; 3]) {
        for (dst, src) in self.unlocked.iter_mut().zip(flags) {
            *dst |= src;
        }
    }

    pub fn record(path: &Path, kind: MinigameKind) -> anyhow::Result<()> {
        let mut progress = Self::load(path)?;
        if progress.is_unlocked(kind) {
            return Ok(());
        }
        progress.unlocked[kind.index()] = true;
        if let Some(parent) = path.parent() {
            crate::storage::create_dir_all(parent)?;
        }
        let temporary = path.with_extension(format!("json.{}.tmp", crate::storage::process_id()));
        crate::storage::write(&temporary, serde_json::to_vec_pretty(&progress)?)?;
        if let Err(error) = crate::storage::rename(&temporary, path) {
            let _ = crate::storage::remove_file(temporary);
            return Err(error.into());
        }
        Ok(())
    }
}

pub fn record_minigame_unlock(kind: MinigameKind) {
    if let Err(error) = MinigameUnlocks::record(&MinigameUnlocks::path(), kind) {
        log::warn!("Cannot save PAL3 minigame unlock ({kind:?}): {error}");
    }
}

pub struct Pal3MinigameGallery {
    unlocks: MinigameUnlocks,
    descriptions: [String; 3],
}

ComObject_Pal3MinigameGallery!(super::Pal3MinigameGallery);

impl Pal3MinigameGallery {
    pub fn snapshot(vfs: &MiniFs) -> ComRc<IPal3MinigameGallery> {
        let unlocks = MinigameUnlocks::load(&MinigameUnlocks::path()).unwrap_or_else(|error| {
            log::warn!("Cannot read PAL3 minigame unlocks: {error}");
            MinigameUnlocks::default()
        });
        let descriptions = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map(|text| minigame_descriptions(&text))
            .unwrap_or_else(|error| {
                log::warn!("Cannot read PAL3 minigame descriptions: {error}");
                [
                    "山道捉迷藏".to_string(),
                    "当铺鉴定".to_string(),
                    "冰风谷滑雪".to_string(),
                ]
            });
        ComRc::from_object(Self {
            unlocks,
            descriptions,
        })
    }
}

impl IPal3MinigameGalleryImpl for Pal3MinigameGallery {
    fn unlocked(&self, index: i32) -> bool {
        usize::try_from(index)
            .ok()
            .and_then(MinigameKind::from_index)
            .is_some_and(|kind| self.unlocks.is_unlocked(kind))
    }

    fn description(&self, index: i32) -> &str {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.descriptions.get(i))
            .map(String::as_str)
            .unwrap_or("")
    }
}

/// Parses native `AssisLang.lang` descriptions for the three BBTY minigames:
/// - Mountain (`S_GAME_A`): `Lang247..=Lang249`
/// - Appraisal (`S_GAME_B`): `Lang250..=Lang253`
/// - Skiing (`S_GAME_C`): `Lang254..=Lang257`
pub fn minigame_descriptions(text: &str) -> [String; 3] {
    let mut lines: [Option<String>; 11] = Default::default();
    for line in text.lines() {
        let Some((key, value)) = line.trim_start().split_once('$') else {
            continue;
        };
        let Some(offset) = key
            .trim()
            .strip_prefix("Lang")
            .and_then(|id| id.parse::<usize>().ok())
            .and_then(|id| id.checked_sub(247))
            .filter(|&i| i < lines.len())
        else {
            continue;
        };
        let Some((value, _)) = value.split_once('&') else {
            continue;
        };
        lines[offset] = Some(value.replace("\\n", "\n"));
    }
    let join = |range: std::ops::Range<usize>| {
        lines[range]
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    };
    [join(0..3), join(3..7), join(7..11)]
}

/// Native PAL3 `0x406ff0` / `0x405690` / `0x4071c0` / `0x406000` Minigame 1
/// (`S_GAME_A`, Hide-and-Seek / 山道捉迷藏) session state.
#[derive(Debug, Clone, PartialEq)]
pub struct HideAndSeekSession {
    /// Native `0xbfda2c`: true when launched from cover BBTY, false when launched by SCE opcode 112.
    pub is_cover: bool,
    /// Native `0xbfda58`: elapsed seconds since start (limit `60.0` at `0x56a6c0`).
    pub elapsed: f32,
    /// Native `0xbfda30`: ending script instance in cover mode (`96` win / `95` loss).
    pub end_script: Option<ScriptInstanceId>,
    /// True once `0x4071c0` end transition has fired.
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideAndSeekOutcome {
    /// Player caught visible party role `role_index` (`1..=4`) within `24.0` units.
    Caught(usize),
    /// 60-second timer expired (`-1` in native `0x4071c0`).
    Timeout,
}

impl HideAndSeekSession {
    /// Native `0x56a6c0`: 60.0 seconds.
    pub const DURATION_SECONDS: f32 = 60.0;
    /// Native `0x40578f` (`2.0 * [0x56a65c]` where `[0x56a65c] = 12.0`).
    pub const CATCH_DISTANCE: f32 = 24.0;
    /// Native `0x40703a`: global `init.sce` start procedure `99` (`0x63`).
    pub const START_PROC: u32 = 99;
    /// Native `0x4071fd` / `0x407210`: cover-mode win (`96`) and loss (`95`) procedures.
    pub const COVER_WIN_PROC: u32 = 96;
    pub const COVER_LOSE_PROC: u32 = 95;
    /// Native `0x40724c` / `0x4072a6`: story-mode win (`98`) and loss (`97`) procedures.
    pub const STORY_WIN_PROC: u32 = 98;
    pub const STORY_LOSE_PROC: u32 = 97;
    /// Native `0x40726f..0x407287`: story-mode win reward items indexed by `0xbfda44` (`0..4`).
    pub const STORY_REWARD_ITEMS: [u32; 4] = [0x1388f, 0x14444, 0x1fd9, 0x1fda];

    pub fn new(is_cover: bool) -> Self {
        Self {
            is_cover,
            elapsed: 0.0,
            end_script: None,
            ended: false,
        }
    }

    /// Native `0x40726a..0x407299`: returns the item ID awarded for the `win_count`-th story win.
    pub fn story_reward_item(win_count: u32) -> Option<u32> {
        Self::STORY_REWARD_ITEMS.get(win_count as usize).copied()
    }

    /// Native `0x4071f2..0x4072ba`: returns the global `init.sce` procedure ID for `outcome`.
    pub fn end_proc(&self, outcome: HideAndSeekOutcome) -> u32 {
        match (self.is_cover, outcome) {
            (true, HideAndSeekOutcome::Caught(_)) => Self::COVER_WIN_PROC,
            (true, HideAndSeekOutcome::Timeout) => Self::COVER_LOSE_PROC,
            (false, HideAndSeekOutcome::Caught(_)) => Self::STORY_WIN_PROC,
            (false, HideAndSeekOutcome::Timeout) => Self::STORY_LOSE_PROC,
        }
    }

    /// Native `0x406002..0x406017`: remaining integer seconds clamped at `>= 0`.
    pub fn remaining_seconds(&self) -> i32 {
        let rem = (Self::DURATION_SECONDS - self.elapsed) as i32;
        rem.max(0)
    }

    /// Native `0x406039..0x406055`: warning pulse activates strictly below 30 seconds.
    pub fn is_warning(&self) -> bool {
        self.remaining_seconds() < 30
    }

    /// Advances the timer (`0x405690..0x4056be`) and checks party-role catch distance
    /// (`0x405736..0x4057b5`) while the minigame is still active.
    pub fn step(
        &mut self,
        dt: f32,
        player_pos: Option<Vec3>,
        visible_targets: &[(usize, Vec3)],
    ) -> Option<HideAndSeekOutcome> {
        if dt.is_finite() && dt > 0.0 {
            self.elapsed += dt;
        }
        if self.ended {
            return None;
        }
        if self.elapsed >= Self::DURATION_SECONDS {
            self.ended = true;
            return Some(HideAndSeekOutcome::Timeout);
        }
        if let Some(player) = player_pos {
            for &(role_idx, pos) in visible_targets {
                let dx = player.x - pos.x;
                let dy = player.y - pos.y;
                let dz = player.z - pos.z;
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                if dist < Self::CATCH_DISTANCE {
                    self.ended = true;
                    return Some(HideAndSeekOutcome::Caught(role_idx));
                }
            }
        }
        None
    }
}

/// Native PAL3 Appraisal (`Appraise_Do` at `0x5294c4..0x52951e`) antique pairs:
/// `(genuine_item_id, fake_item_id)` looked up in `ItemTable` (`0x975ed8`).
pub const APPRAISAL_PAIRS: [(u32, u32); 5] = [
    (6025, 6301), // 0x1789, 0x189d
    (6021, 6302), // 0x1785, 0x189e
    (6023, 6303), // 0x1787, 0x189f
    (6010, 6304), // 0x177a, 0x18a0
    (6001, 6305), // 0x1771, 0x18a1
];

/// Native Appraisal timer (`0x52548f`: 1 minute, 0 seconds = 60 seconds total).
const APPRAISAL_TIME_LIMIT_SEC: u32 = 60;
/// Native Appraisal magnifier count (`0x525374`: `dword ptr [esi + 0x3aac] = 3`).
pub const APPRAISAL_MAX_MAGNIFIERS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppraisalPhase {
    /// Story-mode Yes/No entry prompt (`0x527ef6`); skipped in cover mode (`0x527ecc`).
    IntroPrompt,
    /// Exhibit study phase (`Appraise_Do` / `0x528650`): inspect the 5 genuine antiques and notes.
    Exhibit,
    /// Active appraisal phase (`Appraise_Show` / `0x5257b0`): 60s timer, 3 magnifiers, Left vs Right.
    Doing,
    /// The current verdict Note is opening or awaiting acknowledgment (`0x5273d0`).
    Verdict { correct: bool },
    /// Completed (`0x527610`), awaiting exit acknowledgment.
    Finished { won: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppraisalChoiceOutcome {
    CorrectNextRound(usize),
    WonAll,
    Wrong { round: usize },
}

#[derive(Debug, Clone)]
struct AppraisalResultLabels([String; 6]);

impl AppraisalResultLabels {
    // The four summary rows, then the story-only reward heading and empty value.
    const KEYS: [&str; 6] = [
        "Lang082", "Lang083", "Lang084", "Lang085", "Lang086", "Lang074",
    ];

    fn parse(language: &str) -> anyhow::Result<Self> {
        let mut labels = Self::default();
        for (label, key) in labels.0.iter_mut().zip(Self::KEYS) {
            *label = super::encampment::language_entry(language, key)
                .ok_or_else(|| anyhow::anyhow!("missing Appraisal result label {key}"))?
                .to_owned();
        }
        Ok(labels)
    }
}

impl Default for AppraisalResultLabels {
    fn default() -> Self {
        Self(
            [
                "剩余时间",
                "剩余放大镜",
                "鉴定成功",
                "总分数",
                "获得物品",
                "无",
            ]
            .map(str::to_owned),
        )
    }
}

/// Native PAL3 Minigame 2 (Appraisal / 鉴宝, state `8`, `0x5279d0..0x529576`) state machine.
#[derive(Debug, Clone)]
pub struct AppraisalSession {
    cover_mode: bool,
    phase: AppraisalPhase,
    selected_exhibit: usize,
    current_round: usize,
    /// Per-antique placement (`0x527130`: `0` = genuine on Left, `1` = genuine on Right).
    genuine_on_right: [bool; 5],
    /// Per-antique completed flag (`esi + 0x3aa5[i]`).
    completed: [bool; 5],
    /// Per-antique passed flag (`esi + 0x3ab0[i]`); rewarded on exit in story mode (`0x526e83`).
    passed: [bool; 5],
    /// Remaining magnifier uses (`esi + 0x3aac`, starts at 3).
    magnifiers_left: u32,
    /// Stock slot picked up by the cursor, before committing to either exhibit.
    armed_magnifier: Option<u32>,
    /// Side shown in the currently open magnifier preview.
    magnified_side: Option<bool>,
    /// The displayed minute/second pair, represented as whole seconds.
    remaining_sec: u32,
    /// Time since the current native timer interval was armed.
    clock_elapsed: Option<f64>,
    /// Selected side in the current round (`None`, `Some(false)` = Left, `Some(true)` = Right).
    selected_right: Option<bool>,
    /// Last feedback banner text.
    last_feedback: Option<String>,
    /// Whether story-mode `0xd92785` (`appraisal_attempted`) was accepted.
    accepted_entry: bool,
    /// Exhibit descriptions loaded from `SubGame/Appraise/Exhibit/Appraise.dft`.
    exhibit_notes: Vec<String>,
    /// Antique display info `(genuine_name, genuine_desc, fake_desc)` for the 5 pairs.
    antique_info: Vec<(String, String, String)>,
    result_labels: AppraisalResultLabels,
    verdict_labels: [String; 2],
    intro_prompt_text: String,
    study_note_text: String,
    pub(super) study_note: Option<AppraisalVerdictNote>,
    pub(super) verdict_note: AppraisalVerdictNote,
    pub(super) result_note: AppraisalResultNote,
}

impl AppraisalSession {
    pub fn new(
        cover_mode: bool,
        genuine_on_right: [bool; 5],
        exhibit_notes: Vec<String>,
        antique_info: Vec<(String, String, String)>,
    ) -> Self {
        let phase = if cover_mode {
            AppraisalPhase::Exhibit
        } else {
            AppraisalPhase::IntroPrompt
        };
        Self {
            cover_mode,
            phase,
            selected_exhibit: 0,
            current_round: 0,
            genuine_on_right,
            completed: [false; 5],
            passed: [false; 5],
            magnifiers_left: APPRAISAL_MAX_MAGNIFIERS,
            armed_magnifier: None,
            magnified_side: None,
            remaining_sec: APPRAISAL_TIME_LIMIT_SEC,
            clock_elapsed: None,
            selected_right: None,
            last_feedback: None,
            accepted_entry: cover_mode,
            exhibit_notes,
            antique_info,
            result_labels: AppraisalResultLabels::default(),
            verdict_labels: ["鉴定失败", "鉴定成功"].map(str::to_owned),
            intro_prompt_text: "是否要进入古董鉴定？".to_owned(),
            study_note_text: "点击展品可放大查看，右键返回，点击开始进入鉴定。".to_owned(),
            study_note: cover_mode.then(AppraisalVerdictNote::default),
            verdict_note: AppraisalVerdictNote::default(),
            result_note: AppraisalResultNote::default(),
        }
    }

    pub fn with_result_language(mut self, vfs: &MiniFs) -> Self {
        let language = match vfs.read_to_end_from_gbk("/basedata/basedata/AssisLang.lang") {
            Ok(language) => language,
            Err(error) => {
                log::warn!("Cannot read PAL3 Appraisal AssisLang.lang: {error}");
                return self;
            }
        };
        match AppraisalResultLabels::parse(&language) {
            Ok(labels) => self.result_labels = labels,
            Err(error) => log::warn!("Cannot load PAL3 Appraisal result labels: {error:#}"),
        }
        for (label, key) in self.verdict_labels.iter_mut().zip(["Lang195", "Lang084"]) {
            if let Some(text) =
                super::encampment::language_entry(&language, key).filter(|text| !text.is_empty())
            {
                *label = text.to_owned();
            } else {
                log::warn!("Missing PAL3 Appraisal verdict label {key}");
            }
        }
        if let Some(text) =
            super::encampment::language_entry(&language, "Lang081").filter(|text| !text.is_empty())
        {
            self.intro_prompt_text = text.to_owned();
        }
        if let Some(text) =
            super::encampment::language_entry(&language, "Lang379").filter(|text| !text.is_empty())
        {
            self.study_note_text = text.to_owned();
        }
        self
    }

    pub(super) fn verdict_text(&self, correct: bool) -> &str {
        &self.verdict_labels[usize::from(correct)]
    }

    pub(super) fn intro_prompt_text(&self) -> &str {
        &self.intro_prompt_text
    }

    pub(super) fn study_note_text(&self) -> &str {
        &self.study_note_text
    }

    pub fn is_cover_mode(&self) -> bool {
        self.cover_mode
    }

    pub fn phase(&self) -> AppraisalPhase {
        self.phase
    }

    pub fn accepted_entry(&self) -> bool {
        self.accepted_entry
    }

    pub fn selected_exhibit(&self) -> usize {
        self.selected_exhibit
    }

    pub fn select_exhibit(&mut self, idx: usize) {
        if idx < APPRAISAL_PAIRS.len() {
            self.selected_exhibit = idx;
        }
    }

    pub fn current_round(&self) -> usize {
        self.current_round
    }

    /// Retail reloads the chosen unfinished pair and draws its side placement
    /// again (`0x526c0a`–`0x526c55`, `0x527130`).
    pub fn select_round(&mut self, idx: usize, genuine_on_right: bool) -> bool {
        if self.phase != AppraisalPhase::Doing
            || self.armed_magnifier.is_some()
            || self.magnified_side.is_some()
            || self.completed.get(idx) != Some(&false)
        {
            return false;
        }
        self.current_round = idx;
        self.genuine_on_right[idx] = genuine_on_right;
        self.selected_right = None;
        self.last_feedback = None;
        true
    }

    pub fn genuine_on_right(&self, round: usize) -> bool {
        self.genuine_on_right.get(round).copied().unwrap_or(false)
    }

    pub fn completed(&self) -> [bool; 5] {
        self.completed
    }

    pub fn passed(&self) -> [bool; 5] {
        self.passed
    }

    pub fn magnifiers_left(&self) -> u32 {
        self.magnifiers_left
    }

    pub fn magnified_side(&self) -> Option<bool> {
        self.magnified_side
    }

    pub fn armed_magnifier(&self) -> Option<u32> {
        self.armed_magnifier
    }

    pub fn arm_magnifier(&mut self, slot: u32) -> bool {
        if self.phase != AppraisalPhase::Doing
            || self.armed_magnifier.is_some()
            || self.magnified_side.is_some()
            || slot >= self.magnifiers_left
        {
            return false;
        }
        self.armed_magnifier = Some(slot);
        true
    }

    pub fn cancel_magnifier_selection(&mut self) {
        self.armed_magnifier = None;
    }

    pub fn remaining_sec(&self) -> u32 {
        self.remaining_sec
    }

    pub fn selected_right(&self) -> Option<bool> {
        self.selected_right
    }

    pub fn set_selected_right(&mut self, right: bool) {
        if self.phase == AppraisalPhase::Doing
            && self.armed_magnifier.is_none()
            && self.magnified_side.is_none()
        {
            self.selected_right = Some(right);
        }
    }

    pub fn last_feedback(&self) -> Option<&str> {
        self.last_feedback.as_deref()
    }

    pub fn exhibit_note(&self, idx: usize) -> &str {
        self.exhibit_notes
            .get(idx)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn antique_info(&self, idx: usize) -> (&str, &str, &str) {
        self.antique_info
            .get(idx)
            .map(|(n, g, f)| (n.as_str(), g.as_str(), f.as_str()))
            .unwrap_or(("", "", ""))
    }

    /// Answer the story-mode intro Yes/No dialog (`0x527dc9..0x527dfb`).
    pub fn answer_intro(&mut self, accept: bool) {
        if self.phase != AppraisalPhase::IntroPrompt {
            return;
        }
        if accept {
            self.accepted_entry = true;
            self.phase = AppraisalPhase::Exhibit;
            self.study_note = Some(AppraisalVerdictNote::default());
        } else {
            self.accepted_entry = false;
            self.phase = AppraisalPhase::Finished { won: false };
        }
    }

    /// Transition from Exhibit study phase into active Appraisal (`0x527f50(2)`, `0x5291b5`).
    pub fn start_doing(&mut self) {
        if self.phase == AppraisalPhase::Exhibit {
            self.phase = AppraisalPhase::Doing;
            self.current_round = self.selected_exhibit;
            self.study_note = None;
            self.remaining_sec = APPRAISAL_TIME_LIMIT_SEC;
            self.clock_elapsed = None;
            self.magnifiers_left = APPRAISAL_MAX_MAGNIFIERS;
            self.armed_magnifier = None;
            self.magnified_side = None;
            self.selected_right = None;
            self.last_feedback = None;
        }
    }

    /// Commit the armed tool to the clicked exhibit (`0x526fae`, `0x527230`).
    pub fn use_magnifier(&mut self, right: bool) -> bool {
        if self.phase != AppraisalPhase::Doing || self.armed_magnifier.take().is_none() {
            return false;
        }
        self.magnifiers_left -= 1;
        self.magnified_side = Some(right);
        true
    }

    /// Close the magnifier without refunding the use (`0x527370`).
    pub fn close_magnifier(&mut self) {
        self.magnified_side = None;
    }

    /// Retail arms the interval on an eligible update and decrements once after
    /// more than 1,000 ms, discarding overshoot (`0x5267ad`–`0x526851`).
    pub fn tick(&mut self, delta_sec: f32) -> bool {
        if !matches!(
            self.phase,
            AppraisalPhase::Doing | AppraisalPhase::Verdict { .. }
        ) {
            return false;
        }
        if let Some(elapsed) = &mut self.clock_elapsed
            && delta_sec.is_finite()
            && delta_sec > 0.
        {
            *elapsed += f64::from(delta_sec);
        }
        if self.phase != AppraisalPhase::Doing || self.magnified_side.is_some() {
            return false;
        }
        let elapsed = self.clock_elapsed.get_or_insert(0.);
        if (*elapsed * 1000.).floor() <= 1000. {
            return false;
        }
        self.clock_elapsed = None;
        if self.remaining_sec == 0 {
            self.cancel_magnifier_selection();
            self.phase = AppraisalPhase::Finished { won: false };
            self.result_note = AppraisalResultNote::default();
            self.last_feedback = Some("时间已到，鉴定失败。".to_string());
            return true;
        }
        self.remaining_sec -= 1;
        false
    }

    /// Submit Left (`false`) or Right (`true`) to open the verdict (`0x5273d0`).
    pub fn submit_choice(&mut self, pick_right: bool) -> bool {
        if self.phase != AppraisalPhase::Doing
            || self.armed_magnifier.is_some()
            || self.magnified_side.is_some()
        {
            return false;
        }
        let round = self.current_round;
        let correct = pick_right == self.genuine_on_right[round];
        self.passed[round] = correct;
        self.selected_right = None;
        self.phase = AppraisalPhase::Verdict { correct };
        self.verdict_note = AppraisalVerdictNote::default();
        let note = self.exhibit_note(round);
        self.last_feedback = Some(if correct {
            "鉴定正确！".to_owned()
        } else if note.is_empty() {
            "鉴定失败！".to_owned()
        } else {
            format!("鉴定失败！真品特征：{note}")
        });
        true
    }

    /// Only the verdict acknowledgement advances the queue or opens the final result.
    pub fn acknowledge_verdict(
        &mut self,
        next_genuine_on_right: bool,
    ) -> Option<AppraisalChoiceOutcome> {
        let AppraisalPhase::Verdict { correct } = self.phase else {
            return None;
        };
        let round = self.current_round;

        if !correct {
            self.phase = AppraisalPhase::Finished { won: false };
            self.result_note = AppraisalResultNote::default();
            self.last_feedback = None;
            return Some(AppraisalChoiceOutcome::Wrong { round });
        }

        self.completed[round] = true;
        // Advance to next un-appraised antique (wrapping 0..5, matching `0x52756d..0x5275c3`).
        for step in 1..=APPRAISAL_PAIRS.len() {
            let next = (round + step) % APPRAISAL_PAIRS.len();
            if !self.completed[next] {
                self.current_round = next;
                self.genuine_on_right[next] = next_genuine_on_right;
                self.phase = AppraisalPhase::Doing;
                self.last_feedback = None;
                return Some(AppraisalChoiceOutcome::CorrectNextRound(next));
            }
        }

        self.phase = AppraisalPhase::Finished { won: true };
        self.result_note = AppraisalResultNote::default();
        self.last_feedback = Some("全部五件古董鉴定成功！".to_string());
        Some(AppraisalChoiceOutcome::WonAll)
    }

    /// Genuine item IDs awarded on exit in story mode (`0x526e83..0x526ed8`).
    /// Cover mode awards no inventory items (`parent + 0x6cc == 0`).
    pub fn earned_story_reward_items(&self) -> Vec<u32> {
        if self.cover_mode || !matches!(self.phase, AppraisalPhase::Finished { .. }) {
            return Vec::new();
        }
        APPRAISAL_PAIRS
            .iter()
            .enumerate()
            .filter_map(|(idx, (genuine_id, _))| self.passed[idx].then_some(*genuine_id))
            .collect()
    }

    /// Retail tallies completed passes in antique index order, not answer order
    /// (`0x527704`–`0x5277ab`). The clock is displayed but adds no score.
    pub fn result_score(&self) -> u32 {
        let subtotal = self.passed.iter().zip(self.completed).enumerate().fold(
            80,
            |score, (idx, (&passed, completed))| {
                if passed && completed {
                    2 * (score + 10 * idx as u32)
                } else {
                    score
                }
            },
        );
        subtotal + 40 * self.magnifiers_left
    }

    pub fn result_text(&self) -> String {
        use std::fmt::Write as _;

        let [time, stock, success, score, rewards, empty] = &self.result_labels.0;
        let seconds = self.remaining_sec % 60;
        let remaining = self.magnifiers_left;
        let passed = self.passed.iter().filter(|&&passed| passed).count();
        let total = self.result_score();
        // Native summary and story reward formatting at 0x52777d–0x52788b.
        let mut text = format!(
            "\n\n        {time}:   {seconds}\n        {stock}: {remaining}\n        {success}:   {passed}\n        {score}:     {total}\n"
        );
        if !self.cover_mode {
            if passed == 0 {
                write!(text, "\n\n        {rewards}:   {empty}").unwrap();
            } else {
                write!(text, "\n\n        {rewards}: \n\n").unwrap();
                for (idx, &passed) in self.passed.iter().enumerate() {
                    if passed {
                        writeln!(text, "        {}", self.antique_info(idx).0).unwrap();
                    }
                }
            }
        }
        text
    }
}

/// Parse exhibit notes from `SubGame/Appraise/Exhibit/Appraise.dft` (`0x529440`).
pub fn parse_appraise_dft(text: &str) -> Vec<String> {
    let mut notes = Vec::new();
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("//") {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN" || upper.starts_with("BEGIN,") || upper.starts_with("BEGIN ") {
            if upper == "BEGIN" || upper.contains("SEC1") {
                in_section = true;
            }
            continue;
        }
        if upper == "END" || upper.starts_with("END,") || upper.starts_with("END ") {
            if in_section {
                break;
            }
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((_, rest)) = line.split_once('$') {
            let cleaned = rest.trim().trim_end_matches('&').trim();
            if !cleaned.is_empty() {
                notes.push(cleaned.to_string());
            }
        } else {
            let cleaned = line.trim_end_matches('&').trim();
            if !cleaned.is_empty() {
                notes.push(cleaned.to_string());
            }
        }
    }
    notes
}

/// Native PAL3 Skiing countdown limit (`SkeeUI` `0x5322a2`: `mov dword ptr [esi + 0x11a0], 0x3b`).
pub const SKIING_TIME_LIMIT_SEC: f32 = 59.0;

/// Native PAL3 Skiing treasure item IDs (`0x52f90b..0x52f91f`):
/// `0x1783 = 6019`, `0x178d = 6029`, `0x1781 = 6017`.
pub const SKIING_TREASURE_IDS: [u32; 3] = [6019, 6029, 6017];

/// Native PAL3 Skiing obstacle count (`0x52fe3b`: `mov ebx, 0x6`).
pub const SKIING_OBSTACLE_COUNT: usize = 6;

pub const SKIING_COURSE_LENGTH: f32 = 1000.0;
const SKIING_TEXT_SNOWBALL_SPEED: f32 = 21.5;

#[derive(Debug, Clone, Copy)]
pub(super) struct SkiingSnowballPose {
    pub distance: f32,
    pub position: Vec3,
}

#[derive(Clone, Copy)]
pub(super) struct SkiingSnowballCatch {
    pub radius: f64,
    pub track_units_per_race_unit: f64,
}

#[derive(Debug, Clone, Copy)]
enum SkiingSnowballLaunch {
    BeforeHalfway,
    Pending {
        crossing: f32,
        armed_at: Option<Instant>,
    },
    Launched {
        pose: SkiingSnowballPose,
        visible: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkiingPhase {
    Running,
    Finished { won: bool, score: u32 },
}

#[derive(Debug, Clone, Copy)]
pub struct SkiingObstacle {
    pub distance: f32,
    pub lane: f32,
    pub hit: bool,
}

#[allow(dead_code)]
pub(super) enum SkiingContact {
    Obstacle(usize),
    Treasure(usize),
}

#[derive(Debug, Clone)]
pub struct SkiingTreasure {
    pub item_id: u32,
    pub name: String,
    pub distance: f32,
    pub lane: f32,
    pub collected: bool,
    pub already_owned: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SkiingInput {
    pub steer: f32, // -1.0 (left) .. +1.0 (right)
    pub accel: f32, // -1.0 (brake) .. +1.0 (accelerate)
    pub jump: bool,
}

/// Native PAL3 Minigame 3: Skiing / 滑雪 (`S_GAME_C`, `0xDBA252`, state `11`).
///
/// Mirrors `PAL3unpacked.exe` (`0x52f269..0x532680`):
/// - Unlocks `S_GAME_C` (`0xdba252 = 1`) on entry and persists it on exit.
/// - 59-second countdown (`0x5322a2`), 6 obstacles (`0x52fe3b`), 3 treasures
///   `[6019, 6029, 6017]` (`0x52f90b..0x52f91f`), and a chasing giant snowball.
/// - Score (`0x53244b..0x53246b`): `100 * collected_treasures + 30 * time_left_sec`
///   on win (`reached_finish && time_left_sec > 0`), `0` on fail (timeout or caught).
/// - Story mode (`!cover_mode`) grants collected treasures to inventory on win
///   (`0x5324ef..0x532510`) and runs `after_proc_id` (`0xdba254`, `0x52f3b6`) on exit.
#[derive(Debug, Clone)]
pub struct SkiingSession {
    cover_mode: bool,
    after_proc_id: Option<u32>,
    phase: SkiingPhase,
    remaining_sec: f32,
    player_distance: f32,
    player_lane: f32,
    player_speed: f32,
    jump_height: f32,
    jump_velocity: f32,
    stumble_sec: f32,
    snowball_distance: f32,
    snowball_launch: SkiingSnowballLaunch,
    obstacles: Vec<SkiingObstacle>,
    treasures: Vec<SkiingTreasure>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct NativeCourseStep {
    pub(super) route_distance: f32,
    pub(super) track_length: f32,
    pub(super) speed: f32,
    pub(super) jump_height: f32,
    pub(super) stumbling: bool,
    pub(super) collected_treasure: Option<usize>,
    pub(super) reached_finish: bool,
    pub(super) caught_by_snowball: bool,
}

impl SkiingSession {
    pub fn new(
        cover_mode: bool,
        after_proc_id: Option<u32>,
        treasure_names: [String; 3],
        already_owned: [bool; 3],
    ) -> Self {
        let obstacle_specs: [(f32, f32); SKIING_OBSTACLE_COUNT] = [
            (150.0, -0.35),
            (310.0, 0.30),
            (470.0, 0.0),
            (630.0, -0.45),
            (780.0, 0.40),
            (900.0, -0.10),
        ];
        let obstacles = obstacle_specs
            .into_iter()
            .map(|(distance, lane)| SkiingObstacle {
                distance,
                lane,
                hit: false,
            })
            .collect();

        let treasure_specs: [(f32, f32); 3] = [(240.0, 0.45), (550.0, -0.45), (840.0, 0.25)];
        let treasures = SKIING_TREASURE_IDS
            .into_iter()
            .enumerate()
            .map(|(i, item_id)| SkiingTreasure {
                item_id,
                name: treasure_names[i].clone(),
                distance: treasure_specs[i].0,
                lane: treasure_specs[i].1,
                collected: false,
                already_owned: !cover_mode && already_owned[i],
            })
            .collect();

        Self {
            cover_mode,
            after_proc_id,
            phase: SkiingPhase::Running,
            remaining_sec: SKIING_TIME_LIMIT_SEC,
            player_distance: 0.0,
            player_lane: 0.0,
            player_speed: 24.0,
            jump_height: 0.0,
            jump_velocity: 0.0,
            stumble_sec: 0.0,
            snowball_distance: -65.0,
            snowball_launch: SkiingSnowballLaunch::BeforeHalfway,
            obstacles,
            treasures,
        }
    }

    pub fn is_cover_mode(&self) -> bool {
        self.cover_mode
    }

    pub fn after_proc_id(&self) -> Option<u32> {
        self.after_proc_id
    }

    pub fn phase(&self) -> SkiingPhase {
        self.phase
    }

    pub fn remaining_sec(&self) -> f32 {
        self.remaining_sec.max(0.0)
    }

    pub fn remaining_whole_sec(&self) -> u32 {
        self.remaining_sec.max(0.0).floor() as u32
    }

    pub fn player_distance(&self) -> f32 {
        self.player_distance
    }

    pub fn progress(&self) -> f32 {
        (self.player_distance / SKIING_COURSE_LENGTH).clamp(0.0, 1.0)
    }

    pub fn player_lane(&self) -> f32 {
        self.player_lane
    }

    pub fn player_speed(&self) -> f32 {
        self.player_speed
    }

    pub fn jump_height(&self) -> f32 {
        self.jump_height
    }

    pub(super) fn is_stumbling(&self) -> bool {
        self.stumble_sec > 0.
    }

    pub fn snowball_gap(&self) -> f32 {
        (self.player_distance - self.snowball_distance).max(0.0)
    }

    pub(super) fn snowball_pose(&self) -> Option<SkiingSnowballPose> {
        match self.snowball_launch {
            SkiingSnowballLaunch::Launched {
                pose,
                visible: true,
            } => Some(pose),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn update_snowball(
        &mut self,
        now: Instant,
        seed: impl FnOnce(f32) -> SkiingSnowballPose,
        advance: impl FnOnce(SkiingSnowballPose) -> Option<SkiingSnowballPose>,
    ) {
        let pose = match &mut self.snowball_launch {
            SkiingSnowballLaunch::Launched {
                pose,
                visible: true,
            } => *pose,
            _ if self.phase != SkiingPhase::Running => return,
            SkiingSnowballLaunch::BeforeHalfway
                if self.player_distance >= SKIING_COURSE_LENGTH * 0.5 =>
            {
                self.snowball_launch = SkiingSnowballLaunch::Pending {
                    crossing: self.player_distance,
                    armed_at: None,
                };
                return;
            }
            SkiingSnowballLaunch::Pending { crossing, armed_at } => {
                // Crossing and arming are separate rider updates in retail.
                let start = *armed_at.get_or_insert(now);
                if now.duration_since(start).as_millis() <= 300 {
                    return;
                }
                seed(*crossing)
            }
            _ => return,
        };
        let advanced = advance(pose);
        self.snowball_launch = SkiingSnowballLaunch::Launched {
            pose: advanced.unwrap_or(pose),
            visible: advanced.is_some(),
        };
    }

    pub(super) fn hide_snowball(&mut self) {
        if let SkiingSnowballLaunch::Launched { visible, .. } = &mut self.snowball_launch {
            *visible = false;
        }
    }

    pub(super) fn update_snowball_native(
        &mut self,
        now: Instant,
        halfway_reached: bool,
        halfway_crossing: f32,
        seed: impl FnOnce(f32) -> SkiingSnowballPose,
        advance: impl FnOnce(SkiingSnowballPose) -> Option<SkiingSnowballPose>,
    ) {
        let pose = match &mut self.snowball_launch {
            SkiingSnowballLaunch::Launched {
                pose,
                visible: true,
            } => *pose,
            _ if self.phase != SkiingPhase::Running => return,
            SkiingSnowballLaunch::BeforeHalfway if halfway_reached => {
                self.snowball_launch = SkiingSnowballLaunch::Pending {
                    crossing: halfway_crossing,
                    armed_at: None,
                };
                return;
            }
            SkiingSnowballLaunch::Pending { crossing, armed_at } => {
                // Crossing and arming are separate rider updates in retail (`0x531b47`..`0x531c74`).
                let start = *armed_at.get_or_insert(now);
                if now.duration_since(start).as_millis() <= 300 {
                    return;
                }
                seed(*crossing)
            }
            _ => return,
        };
        let advanced = advance(pose);
        self.snowball_launch = SkiingSnowballLaunch::Launched {
            pose: advanced.unwrap_or(pose),
            visible: advanced.is_some(),
        };
    }

    pub(super) fn advance_countdown(&mut self, delta_sec: f32) -> bool {
        if self.phase != SkiingPhase::Running {
            return false;
        }
        let dt = delta_sec.max(0.0).min(0.25);
        self.remaining_sec = (self.remaining_sec - dt).max(0.0);
        if self.remaining_sec <= 0.0 {
            self.phase = SkiingPhase::Finished {
                won: false,
                score: 0,
            };
            return true;
        }
        false
    }

    pub(super) fn apply_native_step(&mut self, step: NativeCourseStep) -> SkiingPhase {
        let progress = if step.track_length > 0.0 {
            (step.route_distance / step.track_length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.player_distance = progress * SKIING_COURSE_LENGTH;
        self.player_lane = 0.0;
        self.player_speed = step.speed;
        self.jump_height = step.jump_height.max(0.0);
        self.jump_velocity = 0.0;
        self.stumble_sec = if step.stumbling { 1.0 } else { 0.0 };

        if let Some(index) = step.collected_treasure {
            if let Some(treasure) = self.treasures.get_mut(index) {
                if !treasure.already_owned && !treasure.collected {
                    treasure.collected = true;
                }
            }
        }

        if self.phase == SkiingPhase::Running {
            if step.caught_by_snowball {
                self.phase = SkiingPhase::Finished {
                    won: false,
                    score: 0,
                };
            } else if step.reached_finish {
                let won = self.remaining_whole_sec() > 0;
                let score = if won {
                    let collected = self.collected_count();
                    let time_left = self.remaining_whole_sec();
                    Self::compute_win_score(collected, time_left)
                } else {
                    0
                };
                self.phase = SkiingPhase::Finished { won, score };
            }
        }

        self.phase
    }

    pub fn obstacles(&self) -> &[SkiingObstacle] {
        &self.obstacles
    }

    pub fn treasures(&self) -> &[SkiingTreasure] {
        &self.treasures
    }

    pub fn collected_count(&self) -> usize {
        self.treasures.iter().filter(|t| t.collected).count()
    }

    /// Native PAL3 score formula (`0x53244b..0x53246b`):
    /// `100 * collected_treasures + 30 * time_left_sec`.
    pub fn compute_win_score(collected_treasures: usize, time_left_sec: u32) -> u32 {
        (collected_treasures as u32) * 100 + time_left_sec * 30
    }

    /// Story mode (`!cover_mode`) awards every collected treasure on win (`0x5324ef..0x532510`).
    pub fn earned_story_reward_items(&self) -> Vec<u32> {
        if self.cover_mode {
            return Vec::new();
        }
        match self.phase {
            SkiingPhase::Finished { won: true, .. } => self
                .treasures
                .iter()
                .filter(|t| t.collected)
                .map(|t| t.item_id)
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn tick(&mut self, delta_sec: f32, input: SkiingInput) -> SkiingPhase {
        self.tick_with_contacts(delta_sec, input, None, None)
    }

    pub(super) fn tick_with_contacts(
        &mut self,
        delta_sec: f32,
        input: SkiingInput,
        mut intersects: Option<&mut dyn FnMut(SkiingContact, [f32; 3]) -> bool>,
        snowball_catch: Option<SkiingSnowballCatch>,
    ) -> SkiingPhase {
        if self.phase != SkiingPhase::Running {
            return self.phase;
        }
        let dt = delta_sec.max(0.0).min(0.25);

        self.remaining_sec = (self.remaining_sec - dt).max(0.0);
        if self.remaining_sec <= 0.0 {
            self.phase = SkiingPhase::Finished {
                won: false,
                score: 0,
            };
            return self.phase;
        }

        // Lateral steering.
        self.player_lane =
            (self.player_lane + input.steer.clamp(-1.0, 1.0) * 1.65 * dt).clamp(-1.0, 1.0);

        // Jump physics.
        if input.jump && self.jump_height <= 0.001 && self.stumble_sec <= 0.0 {
            self.jump_velocity = 5.2;
        }
        if self.jump_height > 0.0 || self.jump_velocity > 0.0 {
            self.jump_height += self.jump_velocity * dt;
            self.jump_velocity -= 14.0 * dt;
            if self.jump_height <= 0.0 {
                self.jump_height = 0.0;
                self.jump_velocity = 0.0;
            }
        }

        // Forward speed with W/S accel/brake and obstacle stumble recovery.
        if self.stumble_sec > 0.0 {
            self.stumble_sec = (self.stumble_sec - dt).max(0.0);
            self.player_speed = 11.0;
        } else {
            let target_speed = 25.0 + input.accel.clamp(-1.0, 1.0) * 10.0;
            self.player_speed += (target_speed - self.player_speed) * (dt * 4.0).min(1.0);
        }

        self.player_distance += self.player_speed * dt;

        if snowball_catch.is_none() {
            self.snowball_distance += SKIING_TEXT_SNOWBALL_SPEED * dt;
        }

        let rider = [self.player_distance, self.player_lane, self.jump_height];
        let can_pick_up = !self.is_stumbling();
        for (index, obs) in self.obstacles.iter_mut().enumerate() {
            if obs.hit {
                continue;
            }
            let hit = match intersects.as_mut() {
                Some(intersects) => intersects(SkiingContact::Obstacle(index), rider),
                None => {
                    (rider[0] - obs.distance).abs() <= 14.0
                        && (rider[1] - obs.lane).abs() <= 0.24
                        && rider[2] < 0.45
                }
            };
            if hit {
                obs.hit = true;
                self.stumble_sec = 1.1;
                self.player_speed = 11.0;
            }
        }

        if let Some(intersects) = intersects {
            // Retail reuses the pre-hit rider box and stops at the first contact,
            // even if ownership prevents that prize from being collected.
            if can_pick_up
                && let Some((_, treasure)) = self
                    .treasures
                    .iter_mut()
                    .enumerate()
                    .find(|(i, _)| intersects(SkiingContact::Treasure(*i), rider))
                && !treasure.already_owned
                && !treasure.collected
            {
                treasure.collected = true;
            }
        } else {
            for tr in &mut self.treasures {
                if !tr.collected
                    && !tr.already_owned
                    && (rider[0] - tr.distance).abs() <= 18.0
                    && (rider[1] - tr.lane).abs() <= 0.28
                {
                    tr.collected = true;
                }
            }
        }

        let caught = match snowball_catch {
            Some(catch) => matches!(
                self.snowball_launch,
                SkiingSnowballLaunch::Launched { pose, .. }
                    if (f64::from(self.player_distance) * catch.track_units_per_race_unit
                        - f64::from(pose.distance))
                        .abs() < catch.radius
            ),
            None => self.snowball_distance >= self.player_distance,
        };
        if caught {
            self.phase = SkiingPhase::Finished {
                won: false,
                score: 0,
            };
            return self.phase;
        }

        // Finish line reached with time remaining -> win!
        if self.player_distance >= SKIING_COURSE_LENGTH {
            let time_left = self.remaining_whole_sec();
            let won = time_left > 0;
            let score = if won {
                Self::compute_win_score(self.collected_count(), time_left)
            } else {
                0
            };
            self.phase = SkiingPhase::Finished { won, score };
        }

        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minigame_unlocks_persist_atomically_and_reject_corrupt_files() {
        let dir = std::env::temp_dir().join(format!(
            "pal3-minigames-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("minigames.json");
        assert_eq!(
            MinigameUnlocks::load(&path).unwrap(),
            MinigameUnlocks::default()
        );

        MinigameUnlocks::record(&path, MinigameKind::Mountain).unwrap();
        MinigameUnlocks::record(&path, MinigameKind::Skiing).unwrap();
        let loaded = MinigameUnlocks::load(&path).unwrap();
        assert!(loaded.is_unlocked(MinigameKind::Mountain));
        assert!(!loaded.is_unlocked(MinigameKind::Appraisal));
        assert!(loaded.is_unlocked(MinigameKind::Skiing));

        let before = std::fs::read(&path).unwrap();
        MinigameUnlocks::record(&path, MinigameKind::Mountain).unwrap();
        assert_eq!(before, std::fs::read(&path).unwrap());

        std::fs::write(&path, b"corrupt json").unwrap();
        assert!(MinigameUnlocks::record(&path, MinigameKind::Appraisal).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt json");

        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn minigame_descriptions_parse_native_assis_lang_ranges() {
        let text = "\
Lang246 $ignored&\n\
Lang247 $m1&\n\
Lang248 $m2&\n\
Lang249 $m3&\n\
Lang250 $a1&\n\
Lang253 $a4\\nline2&\n\
Lang254 $s1&\n\
Lang257 $s4&\n\
Lang258 $outside&\n";
        let desc = minigame_descriptions(text);
        assert_eq!(desc[0], "m1\nm2\nm3");
        assert_eq!(desc[1], "a1\na4\nline2");
        assert_eq!(desc[2], "s1\ns4");
    }

    #[test]
    fn hide_and_seek_enforces_native_60s_limit_24u_catch_and_rewards() {
        let mut cover = HideAndSeekSession::new(true);
        assert_eq!(cover.remaining_seconds(), 60);
        assert!(!cover.is_warning());
        // Exactly at 24.0 is NOT strictly less than 24.0 (native `test ah, 0x41; je catch`).
        assert_eq!(
            cover.step(
                31.0,
                Some(Vec3::new(0.0, 0.0, 0.0)),
                &[(1, Vec3::new(24.0, 0.0, 0.0))]
            ),
            None
        );
        assert_eq!(cover.remaining_seconds(), 29);
        assert!(cover.is_warning());
        // Strictly inside 24.0 catches role 2.
        assert_eq!(
            cover.step(
                1.0,
                Some(Vec3::new(0.0, 0.0, 0.0)),
                &[
                    (1, Vec3::new(30.0, 0.0, 0.0)),
                    (2, Vec3::new(23.9, 0.0, 0.0))
                ]
            ),
            Some(HideAndSeekOutcome::Caught(2))
        );
        assert_eq!(
            cover.end_proc(HideAndSeekOutcome::Caught(2)),
            HideAndSeekSession::COVER_WIN_PROC
        );
        assert_eq!(
            cover.end_proc(HideAndSeekOutcome::Timeout),
            HideAndSeekSession::COVER_LOSE_PROC
        );

        let mut story = HideAndSeekSession::new(false);
        assert_eq!(
            story.step(60.0, Some(Vec3::new(0.0, 0.0, 0.0)), &[]),
            Some(HideAndSeekOutcome::Timeout)
        );
        assert_eq!(
            story.end_proc(HideAndSeekOutcome::Timeout),
            HideAndSeekSession::STORY_LOSE_PROC
        );
        assert_eq!(
            story.end_proc(HideAndSeekOutcome::Caught(1)),
            HideAndSeekSession::STORY_WIN_PROC
        );
        assert_eq!(HideAndSeekSession::story_reward_item(0), Some(80015));
        assert_eq!(HideAndSeekSession::story_reward_item(1), Some(83012));
        assert_eq!(HideAndSeekSession::story_reward_item(2), Some(8153));
        assert_eq!(HideAndSeekSession::story_reward_item(3), Some(8154));
        assert_eq!(HideAndSeekSession::story_reward_item(4), None);
    }

    #[test]
    fn persistent_state_round_trips_minigame_unlocks_and_hide_and_seek_wins() {
        let mut state =
            crate::openpal3::states::persistent_state::PersistentState::new("OpenPAL3".to_string());
        assert_eq!(state.minigame_unlocks(), [false, false, false]);
        assert_eq!(state.hide_and_seek_wins(), 0);

        state.unlock_minigame(MinigameKind::Mountain);
        state.unlock_minigame(MinigameKind::Skiing);
        state.increment_hide_and_seek_wins();
        state.increment_hide_and_seek_wins();

        let json = serde_json::to_string(&state).unwrap();
        let reloaded: crate::openpal3::states::persistent_state::PersistentState =
            serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded.minigame_unlocks(), [true, false, true]);
        assert!(reloaded.minigame_unlocked(MinigameKind::Mountain));
        assert!(!reloaded.minigame_unlocked(MinigameKind::Appraisal));
        assert!(reloaded.minigame_unlocked(MinigameKind::Skiing));
        assert_eq!(reloaded.hide_and_seek_wins(), 2);
    }

    #[test]
    #[ignore = "requires local PAL3_ASSET_PATH original assets"]
    fn shipped_assis_lang_and_init_sce_expose_native_minigame_metadata_and_procs() {
        use common::store_ext::StoreExt2;
        let root = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let vfs = packfs::init_virtual_fs(&root, None);
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .expect("AssisLang.lang");
        let desc = minigame_descriptions(&text);
        for (idx, d) in desc.iter().enumerate() {
            assert!(
                !d.is_empty(),
                "minigame {idx} description should not be empty"
            );
        }
        let init_sce = crate::openpal3::loaders::sce_loader::sce_load_from_file(
            &vfs,
            "/basedata/basedata/init.sce",
        );
        for proc_id in [95u32, 96, 97, 98, 99] {
            assert!(
                init_sce.procs.contains_key(&proc_id),
                "init.sce should contain global Hide-and-Seek proc {proc_id}"
            );
        }

        // Verify shipped Appraisal `Appraise.dft` and all 5 genuine/fake item pairs (`0x5294c4..51e`).
        let dft = vfs
            .read_to_end_from_gbk("/basedata/basedata/SubGame/Appraise/Exhibit/Appraise.dft")
            .or_else(|_| vfs.read_to_end_from_gbk("/SubGame/Appraise/Exhibit/Appraise.dft"))
            .expect("Appraise.dft");
        let notes = parse_appraise_dft(&dft);
        assert!(
            notes.len() >= APPRAISAL_PAIRS.len(),
            "Appraise.dft should provide notes for all 5 antiques, got {}",
            notes.len()
        );
        let db = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .expect("PAL3_Softstar.gdb");
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .expect("combat.ini");
        let stats =
            crate::openpal3::loaders::stats::StatsData::load(&db, &combat).expect("load StatsData");
        for &(genuine_id, fake_id) in &APPRAISAL_PAIRS {
            assert!(
                stats.item(genuine_id).is_some(),
                "ItemTable should contain genuine antique {genuine_id}"
            );
            assert!(
                stats.item(fake_id).is_some(),
                "ItemTable should contain fake antique {fake_id}"
            );
        }

        // Verify shipped Skiing treasure IDs (`0x52f90b..0x52f91f`).
        for &treasure_id in &SKIING_TREASURE_IDS {
            assert!(
                stats.item(treasure_id).is_some(),
                "ItemTable should contain Skiing treasure {treasure_id}"
            );
        }
    }

    #[test]
    fn skiing_session_enforces_native_59s_limit_score_formula_and_story_vs_cover_rewards() {
        let names = ["T1".to_string(), "T2".to_string(), "T3".to_string()];

        // Score formula (`0x53244b..0x53246b`): 100 * treasures + 30 * time_left_sec.
        assert_eq!(SkiingSession::compute_win_score(0, 20), 600);
        assert_eq!(SkiingSession::compute_win_score(3, 15), 750);

        // Story run that accelerates down the slope, jumps obstacles, and collects treasure 0.
        let mut story = SkiingSession::new(false, Some(4200), names.clone(), [false; 3]);
        assert_eq!(story.after_proc_id(), Some(4200));
        assert_eq!(story.remaining_whole_sec(), 59);
        for _ in 0..400 {
            if story.phase() != SkiingPhase::Running {
                break;
            }
            let steer = if story.player_distance() < 260.0 {
                (0.45 - story.player_lane()).signum()
            } else {
                0.0
            };
            story.tick(
                0.1,
                SkiingInput {
                    steer,
                    accel: 1.0,
                    jump: true,
                },
            );
        }
        match story.phase() {
            SkiingPhase::Finished { won: true, score } => {
                assert!(
                    score >= 100,
                    "winning run with treasure should score >= 100"
                );
                assert!(
                    story
                        .earned_story_reward_items()
                        .contains(&SKIING_TREASURE_IDS[0]),
                    "story win should award collected Skiing treasure"
                );
            }
            other => panic!("expected winning Skiing run, got {other:?}"),
        }

        // Cover mode never awards story inventory items even on win.
        let mut cover = SkiingSession::new(true, None, names.clone(), [false; 3]);
        for _ in 0..400 {
            if cover.phase() != SkiingPhase::Running {
                break;
            }
            cover.tick(
                0.1,
                SkiingInput {
                    steer: 0.0,
                    accel: 1.0,
                    jump: true,
                },
            );
        }
        assert!(matches!(
            cover.phase(),
            SkiingPhase::Finished { won: true, .. }
        ));
        assert!(cover.earned_story_reward_items().is_empty());

        // Timeout or snowball catch fails with score 0 and no rewards.
        let mut slowed = SkiingSession::new(false, None, names, [false; 3]);
        for _ in 0..300 {
            if slowed.phase() != SkiingPhase::Running {
                break;
            }
            slowed.tick(
                0.1,
                SkiingInput {
                    steer: 0.0,
                    accel: -1.0,
                    jump: false,
                },
            );
        }
        assert_eq!(
            slowed.phase(),
            SkiingPhase::Finished {
                won: false,
                score: 0
            }
        );
        assert!(slowed.earned_story_reward_items().is_empty());
    }

    #[test]
    fn skiing_snowball_catch_uses_strict_gap_after_launch_once() {
        let failed = SkiingPhase::Finished {
            won: false,
            score: 0,
        };
        let input = SkiingInput::default();
        let contact = Some(SkiingSnowballCatch {
            radius: 5.,
            track_units_per_race_unit: 1.,
        });
        let launched = |distance| SkiingSnowballLaunch::Launched {
            pose: SkiingSnowballPose {
                distance,
                position: Vec3::new(0., 0., 0.),
            },
            visible: true,
        };
        for (ball, expected) in [
            (545.0_f32.next_up(), failed),
            (545., SkiingPhase::Running),
            (545.0_f32.next_down(), SkiingPhase::Running),
            (555.0_f32.next_down(), failed),
            (555., SkiingPhase::Running),
        ] {
            let mut session = SkiingSession::new(false, None, Default::default(), [false; 3]);
            session.snowball_launch = launched(ball);
            session.player_distance = 550.;
            assert_eq!(
                session.tick_with_contacts(0., input, None, contact),
                expected
            );
            if expected == failed {
                let remaining = session.remaining_sec();
                let player = session.player_distance;
                let ball = session.snowball_pose().unwrap().distance;
                assert_eq!(
                    session.tick_with_contacts(0.25, input, None, contact),
                    failed
                );
                assert_eq!(
                    (
                        session.remaining_sec(),
                        session.player_distance,
                        session.snowball_pose().unwrap().distance,
                    ),
                    (remaining, player, ball)
                );
            }
        }

        let mut session = SkiingSession::new(false, None, Default::default(), [false; 3]);
        session.player_distance = 499.;
        assert_eq!(
            session.tick_with_contacts(0.1, input, None, contact),
            SkiingPhase::Running
        );
        assert!(session.progress() >= 0.5);
        assert_eq!(
            session.tick_with_contacts(0., input, None, contact),
            SkiingPhase::Running
        );

        let mut session = SkiingSession::new(false, None, Default::default(), [false; 3]);
        session.snowball_launch = launched(545.);
        session.player_distance = 550.;
        session.player_speed = 15.;
        let brake = SkiingInput {
            accel: -1.,
            ..input
        };
        assert_eq!(
            session.tick_with_contacts(0.25, brake, None, contact),
            SkiingPhase::Running
        );
        session.update_snowball(
            Instant::now(),
            |_| unreachable!(),
            |pose| {
                Some(SkiingSnowballPose {
                    distance: 550.375,
                    ..pose
                })
            },
        );
        assert_eq!(session.tick_with_contacts(0., brake, None, contact), failed);
    }

    #[test]
    fn appraisal_session_enforces_native_60s_timer_3_magnifiers_and_story_vs_cover_rewards() {
        let placement = [false, true, false, true, false];
        let notes = (0..5).map(|i| format!("note-{i}")).collect::<Vec<_>>();
        let info = (0..5)
            .map(|i| (format!("item-{i}"), format!("g-{i}"), format!("f-{i}")))
            .collect::<Vec<_>>();

        // Story mode starts at IntroPrompt; declining finishes immediately without rewards.
        let mut declined = AppraisalSession::new(false, placement, notes.clone(), info.clone());
        assert_eq!(declined.phase(), AppraisalPhase::IntroPrompt);
        declined.answer_intro(false);
        assert_eq!(declined.phase(), AppraisalPhase::Finished { won: false });
        assert!(!declined.accepted_entry());
        assert!(declined.earned_story_reward_items().is_empty());

        // Story mode full win: 5/5 correct -> WonAll + all 5 genuine item IDs awarded.
        let mut win = AppraisalSession::new(false, placement, notes.clone(), info.clone());
        win.answer_intro(true);
        assert_eq!(win.phase(), AppraisalPhase::Exhibit);
        assert!(win.accepted_entry());
        win.start_doing();
        assert_eq!(win.phase(), AppraisalPhase::Doing);
        assert_eq!(win.magnifiers_left(), 3);
        assert!(win.arm_magnifier(0));
        assert!(win.use_magnifier(true));
        assert_eq!(win.magnified_side(), Some(true));
        assert!(!win.use_magnifier(false)); // preview is still open
        assert_eq!(win.magnifiers_left(), 2);
        win.close_magnifier();

        for round in 0..4 {
            assert!(win.submit_choice(placement[round]));
            assert_eq!(
                win.acknowledge_verdict(placement[round + 1]),
                Some(AppraisalChoiceOutcome::CorrectNextRound(round + 1))
            );
            assert_eq!(win.magnified_side(), None);
        }

        assert!(win.submit_choice(placement[4]));
        assert_eq!(win.phase(), AppraisalPhase::Verdict { correct: true });
        assert!(win.earned_story_reward_items().is_empty());
        assert_eq!(
            win.acknowledge_verdict(false),
            Some(AppraisalChoiceOutcome::WonAll)
        );
        assert_eq!(win.phase(), AppraisalPhase::Finished { won: true });
        assert_eq!(
            win.earned_story_reward_items(),
            vec![6025, 6021, 6023, 6010, 6001]
        );
        assert_eq!(win.result_score(), 3160);

        // Partial story pass then wrong verdict awards only passed antiques (`0x526e83`).
        let mut partial = AppraisalSession::new(false, placement, notes.clone(), info.clone());
        partial.answer_intro(true);
        partial.start_doing();
        assert!(partial.submit_choice(placement[0]));
        assert_eq!(
            partial.acknowledge_verdict(placement[1]),
            Some(AppraisalChoiceOutcome::CorrectNextRound(1))
        );
        assert!(partial.submit_choice(!placement[1]));
        assert_eq!(partial.phase(), AppraisalPhase::Verdict { correct: false });
        assert!(partial.last_feedback().unwrap().contains("note-1"));
        assert!(partial.earned_story_reward_items().is_empty());
        assert_eq!(
            partial.acknowledge_verdict(false),
            Some(AppraisalChoiceOutcome::Wrong { round: 1 })
        );
        assert_eq!(partial.phase(), AppraisalPhase::Finished { won: false });
        assert_eq!(partial.earned_story_reward_items(), vec![6025]);
        assert_eq!(partial.result_score(), 280);

        // Cover mode skips IntroPrompt and never awards story inventory items.
        let mut cover = AppraisalSession::new(true, placement, notes, info);
        assert_eq!(cover.phase(), AppraisalPhase::Exhibit);
        cover.start_doing();
        assert!(cover.submit_choice(placement[0]));
        cover.acknowledge_verdict(placement[1]);
        assert!(cover.submit_choice(!placement[1]));
        cover.acknowledge_verdict(false);
        assert_eq!(cover.phase(), AppraisalPhase::Finished { won: false });
        assert!(cover.earned_story_reward_items().is_empty());
    }

    #[test]
    fn appraisal_clock_waits_past_1000_ms_and_expires_after_showing_zero() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        session.start_doing();
        assert_eq!(session.remaining_sec(), 60);
        assert!(!session.tick(5.)); // First eligible update arms the interval.
        assert!(!session.tick(1.));
        assert!(!session.tick(0.0005));
        assert_eq!(session.remaining_sec(), 60);
        assert!(!session.tick(0.001));
        assert_eq!(session.remaining_sec(), 59);

        assert!(!session.tick(25.)); // Rearms; neither this nor the previous overshoot carries.
        assert!(!session.tick(25.)); // Only one decrement even after a long frame.
        assert_eq!(session.remaining_sec(), 58);
        for seconds in (0..58).rev() {
            assert!(!session.tick(0.));
            assert!(!session.tick(1.001));
            assert_eq!(session.remaining_sec(), seconds);
        }
        assert_eq!(session.phase(), AppraisalPhase::Doing);
        assert!(!session.tick(0.));
        assert!(!session.tick(1.));
        assert!(session.tick(0.001));
        assert_eq!(session.phase(), AppraisalPhase::Finished { won: false });
    }

    #[test]
    fn appraisal_magnifier_pauses_timer_and_can_reopen_on_the_same_antique() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        assert!(!session.use_magnifier(false));
        session.start_doing();
        session.tick(0.);
        session.tick(0.25);
        session.set_selected_right(false);
        assert!(session.arm_magnifier(2));
        assert!(session.use_magnifier(true));
        assert!(!session.tick(75.));
        assert_eq!(session.remaining_sec(), 60);
        session.set_selected_right(true);
        assert_eq!(session.selected_right(), Some(false));
        assert!(!session.submit_choice(false));
        assert!(!session.use_magnifier(false));
        assert_eq!(session.magnified_side(), Some(true));
        session.close_magnifier();
        assert_eq!(session.magnified_side(), None);
        assert_eq!(session.magnifiers_left(), 2);
        // The armed Windows timestamp survives the popup, so only one tick is
        // applied when regular appraisal updates resume.
        session.tick(0.);
        assert_eq!(session.remaining_sec(), 59);

        assert!(session.arm_magnifier(1));
        assert!(session.use_magnifier(false));
        assert_eq!(session.magnified_side(), Some(false));
        session.close_magnifier();
        assert!(session.arm_magnifier(0));
        assert!(session.use_magnifier(true));
        session.close_magnifier();
        assert!(!session.use_magnifier(false));
        assert!(!session.arm_magnifier(0));
        assert_eq!(session.magnifiers_left(), 0);
        assert!(session.submit_choice(false));
        assert_eq!(
            session.acknowledge_verdict(false),
            Some(AppraisalChoiceOutcome::CorrectNextRound(1))
        );
        assert!(!session.use_magnifier(false));
    }

    #[test]
    fn appraisal_queue_switches_unfinished_pairs_and_never_resets_the_clock_or_stock() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        assert!(!session.select_round(4, true));
        session.start_doing();
        session.tick(0.);
        session.tick(1.002);
        session.set_selected_right(false);
        assert!(session.arm_magnifier(0));
        assert!(session.use_magnifier(false));
        assert!(!session.select_round(4, true));
        session.close_magnifier();
        assert!(!session.select_round(5, true));
        assert!(session.select_round(4, true));
        assert_eq!(session.current_round(), 4);
        assert!(session.genuine_on_right(4));
        assert_eq!(session.selected_right(), None);
        assert_eq!(session.remaining_sec(), 59);
        assert_eq!(session.magnifiers_left(), 2);

        assert!(session.select_round(4, false));
        assert!(!session.genuine_on_right(4));
        assert!(session.submit_choice(false));
        assert_eq!(
            session.acknowledge_verdict(true),
            Some(AppraisalChoiceOutcome::CorrectNextRound(0))
        );
        assert!(session.genuine_on_right(0));
        assert!(!session.select_round(4, false));
        assert_eq!(session.current_round(), 0);
    }

    #[test]
    fn appraisal_armed_magnifier_keeps_clock_running_and_can_be_put_back() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        assert!(!session.arm_magnifier(0));
        session.start_doing();
        assert!(!session.use_magnifier(true));
        assert!(!session.arm_magnifier(3));
        assert!(session.arm_magnifier(2));
        assert!(!session.arm_magnifier(1));
        assert_eq!(session.armed_magnifier(), Some(2));
        assert_eq!(session.magnifiers_left(), 3);
        assert!(!session.select_round(1, true));
        assert!(!session.submit_choice(false));
        session.tick(0.);
        session.tick(1.002);
        assert_eq!(session.remaining_sec(), 59);
        session.cancel_magnifier_selection();
        assert_eq!(session.magnifiers_left(), 3);
        assert!(session.select_round(1, true));
        assert!(session.arm_magnifier(2));
        assert!(session.use_magnifier(true));
        assert_eq!(session.armed_magnifier(), None);
        assert!(!session.arm_magnifier(0));
        session.close_magnifier();
        assert!(!session.arm_magnifier(2));
        assert_eq!(session.magnifiers_left(), 2);
    }

    #[test]
    fn appraisal_verdict_holds_the_antique_and_clock_until_acknowledged() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        session.start_doing();
        session.tick(0.);
        session.tick(0.75);
        assert_eq!(session.acknowledge_verdict(false), None);
        assert!(session.submit_choice(false));
        assert!(!session.tick(5.));
        assert_eq!(session.remaining_sec(), 60);
        assert_eq!(session.current_round(), 0);
        assert!(!session.completed()[0]);
        assert!(!session.select_round(3, false));
        assert!(!session.use_magnifier(false));
        assert!(!session.submit_choice(true));
        assert_eq!(
            session.acknowledge_verdict(true),
            Some(AppraisalChoiceOutcome::CorrectNextRound(1))
        );
        assert_eq!(session.acknowledge_verdict(false), None);
        assert!(session.completed()[0]);
        assert!(session.genuine_on_right(1));
        assert!(!session.tick(0.));
        assert_eq!(session.remaining_sec(), 59);
    }

    #[test]
    fn appraisal_verdict_note_animates_and_arms_fresh_for_each_answer() {
        use std::time::Duration;

        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        session.start_doing();
        let start = Instant::now();
        for (round, correct) in [(0, true), (1, false)] {
            let now = start + Duration::from_secs(round as u64);
            assert!(session.submit_choice(!correct));
            assert_eq!(session.phase(), AppraisalPhase::Verdict { correct });
            assert_eq!(
                session.verdict_note.panel(),
                ([384., 234., 32., 32.], false)
            );
            for (ms, dt, panel, show_text) in [
                (0, 0., [384., 234., 32., 32.], false),
                (125, 0.125, [371., 229., 57., 41.], false),
                (250, 0.125, [342., 217., 116., 66.], false),
                (375, 0.125, [312., 204., 175., 91.], false),
                (500, 0.125, [300., 200., 200., 100.], true),
                (600, 0., [300., 200., 200., 100.], true),
                (601, 0., [300., 200., 200., 100.], true),
            ] {
                assert!(
                    !session
                        .verdict_note
                        .update(dt, now + Duration::from_millis(ms))
                );
                assert_eq!(session.verdict_note.panel(), (panel, show_text));
                assert_eq!(session.current_round(), round);
            }
            assert!(
                session
                    .verdict_note
                    .update(0., now + Duration::from_millis(602))
            );
            let expected = if correct {
                AppraisalChoiceOutcome::CorrectNextRound(1)
            } else {
                AppraisalChoiceOutcome::Wrong { round }
            };
            assert_eq!(session.acknowledge_verdict(false), Some(expected));
        }
        assert_eq!(session.phase(), AppraisalPhase::Finished { won: false });
    }

    #[test]
    fn appraisal_result_scores_passed_slots_in_index_order() {
        let mut session = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        session.start_doing();
        assert!(session.select_round(4, false));
        assert!(session.submit_choice(false));
        session.acknowledge_verdict(false);
        assert!(session.submit_choice(false));
        session.acknowledge_verdict(false);
        assert!(session.submit_choice(true));
        session.acknowledge_verdict(false);
        assert_eq!(session.phase(), AppraisalPhase::Finished { won: false });
        assert_eq!(session.result_score(), 520);
    }

    #[test]
    fn appraisal_result_uses_retail_summary_order_and_story_reward_rows() {
        let mut session = AppraisalSession::new(
            false,
            [false; 5],
            vec![],
            (0..5)
                .map(|idx| (format!("Antique {idx}"), String::new(), String::new()))
                .collect(),
        );
        session.result_labels = AppraisalResultLabels::parse(
            "Lang074 $None&\nLang082 $Time&\nLang083 $Stock&\nLang084 $Passed&\n\
             Lang085 $Score&\nLang086 $Rewards&",
        )
        .unwrap();
        let summary = "\n\n        Time:   0\n        Stock: 3\n        Passed:   0\n        Score:     200\n";
        assert_eq!(
            session.result_text(),
            format!("{summary}\n\n        Rewards:   None")
        );
        session.answer_intro(true);
        session.start_doing();
        session.tick(0.);
        session.tick(1.002);
        assert!(session.select_round(4, false));
        assert!(session.submit_choice(false));
        session.acknowledge_verdict(false);
        assert!(session.submit_choice(false));
        session.acknowledge_verdict(false);
        assert!(session.submit_choice(true));
        session.acknowledge_verdict(false);
        let summary = "\n\n        Time:   59\n        Stock: 3\n        Passed:   2\n        Score:     520\n";
        assert_eq!(
            session.result_text(),
            format!("{summary}\n\n        Rewards: \n\n        Antique 0\n        Antique 4\n")
        );
        session.cover_mode = true;
        assert_eq!(session.result_text(), summary);
    }

    #[test]
    fn appraisal_study_note_and_selected_exhibit_handoff() {
        let mut story = AppraisalSession::new(false, [false; 5], vec![], vec![]);
        assert!(story.study_note.is_none());
        story.answer_intro(true);
        assert!(story.study_note.is_some());
        story.select_exhibit(3);
        story.start_doing();
        assert_eq!(story.current_round(), 3);
        assert!(story.study_note.is_none());

        let cover = AppraisalSession::new(true, [false; 5], vec![], vec![]);
        assert!(cover.study_note.is_some());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_result_and_verdict_language_matches_retail() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let session =
            AppraisalSession::new(true, [false; 5], vec![], vec![]).with_result_language(&vfs);
        assert_eq!(session.result_labels.0, AppraisalResultLabels::default().0);
        assert_eq!(session.verdict_text(true), "鉴定成功");
        assert_eq!(session.verdict_text(false), "鉴定失败");
        assert!(!session.intro_prompt_text().is_empty());
        assert!(!session.study_note_text().is_empty());
    }
}
