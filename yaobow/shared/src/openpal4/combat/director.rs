//! `Pal4BattleDirector` — game-mode director owning a live PAL4 battle.
//!
//! Lifecycle:
//! - Pushes a fresh combat scene onto `ISceneManager` on `activate()`
//!   (leaving the underlying world scene intact on the stack).
//! - Advances `BattleSimulation` each `update(delta_sec)`, handles
//!   player keyboard/UI commands, and computes + applies `BattleSettlement`
//!   to `Pal4PersistentState` when the battle concludes.
//! - On battle close, bumps `session.combat_generation()` via
//!   `session.finish_battle(...)` (unblocking any yielded `giStartCombat`
//!   AngelScript continuation) and returns `Some(return_director)` to
//!   resume `OpenPAL4Director`.
//! - Pops the combat scene on `deactivate()`, restoring the world scene.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    audio::{AudioChannel, AudioEngine, AudioMemorySource, Codec, create_mixed_source},
    comdef::{IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::{InputEngine, Key},
    radiance::UiManager,
};

use crate::{
    openpal4::{
        asset_loader::AssetLoader,
        comdef::IPal4BattleDirectorImpl,
        native_dialog::{DialogKind, NativeDialogPresenter},
        scene::Pal4Scene,
        session::{Pal4Session, PendingBattleRequest},
        vm_context::BgmVoice,
    },
    ui::dialog_box::DialogBox,
};

use super::{
    BattleOutcome, BattlePhase, BattleSettlement, BattleSimulation, CombatCommand, CombatEvent,
    CombatSide, CombatantId,
    presentation::CombatPresentation,
    ui::{CombatFrameInput, CombatHudState, CombatUiAction, prepare_combat_frame},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleDirectorPhase {
    AwaitingEntryChoice,
    Fighting,
    Ending,
    GameOverScreen,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BattleEntry {
    Ask,
    Automatic,
    Manual,
}

impl BattleEntry {
    fn from_option(option: i32, force_manual: bool) -> Self {
        match (option, force_manual) {
            (1, false) => Self::Automatic,
            (2, false) => Self::Ask,
            _ => Self::Manual,
        }
    }
}

struct AutomaticEntryPrompt {
    ui: Rc<UiManager>,
    dialog: DialogBox,
    presenter: NativeDialogPresenter,
    primed: bool,
}

impl AutomaticEntryPrompt {
    fn new(loader: &AssetLoader, ui: Rc<UiManager>, text: &str) -> Option<Self> {
        loader.dialog_artwork()?;
        let presenter = NativeDialogPresenter::new(
            loader,
            DialogKind::Confirmation,
            vec!["是".into(), "否".into()],
            [0.4, 0.4],
        );
        let mut dialog = DialogBox::new(ui.clone());
        dialog.set_text_with_color(text, presenter.text_color(), false);
        Some(Self {
            ui,
            dialog,
            presenter,
            primed: false,
        })
    }

    fn render(&mut self, input: &dyn InputEngine, delta_sec: f32) -> Option<bool> {
        let ui = self.ui.ui();
        if !self.primed {
            self.presenter.prime_input(ui, input);
            self.primed = true;
        }
        match self
            .presenter
            .update(&self.dialog, &self.ui, input, delta_sec)
        {
            Some(1) => Some(true),
            Some(2) => Some(false),
            _ => None,
        }
    }
}

impl BattleDirectorPhase {
    fn runs_battle_presentation(self) -> bool {
        matches!(self, Self::Fighting | Self::Ending)
    }
}

const QUICK_COMBAT_OVERLAY_DURATION: f32 = 0.85;
const DEFEAT_CLOSE_DELAY: f32 = 4.0;
const DEFEAT_BANNER_DELAY: f32 = 2.0;
/// Native `CombatOver` state (`pal4_dump.exe` `0x58a4df`: `mov eax, 0x40a00000` = `5.0f`).
const GAME_OVER_SCREEN_DURATION: f32 = 5.0;

pub struct Pal4BattleDirector {
    loader: Rc<AssetLoader>,
    scene_manager: ComRc<ISceneManager>,
    input: Rc<RefCell<dyn InputEngine>>,
    audio: Rc<dyn AudioEngine>,
    session: Rc<RefCell<Pal4Session>>,
    return_director: ComRc<IDirector>,
    source_monster_names: Vec<String>,
    bgm_name: Option<String>,
    pause_field_bgm: RefCell<Option<Box<dyn FnOnce()>>>,
    field_scene: Option<Rc<RefCell<Pal4Scene>>>,
    entry: Cell<BattleEntry>,
    entry_prompt: RefCell<Option<AutomaticEntryPrompt>>,
    automatic_elapsed: Cell<f32>,

    sim: RefCell<BattleSimulation>,
    settlement: RefCell<Option<BattleSettlement>>,
    phase: Cell<BattleDirectorPhase>,
    ending_timer: Cell<f32>,
    defeat_banner_elapsed: Cell<f32>,
    ending_sfx_stage: Cell<u8>,
    game_over_timer: Cell<f32>,
    quick_combat_overlay_timer: Cell<f32>,
    pushed_scene: Cell<bool>,
    finished_notified: Cell<bool>,
    bgm_source: RefCell<Option<BgmVoice>>,
    bgm_fade_tail: RefCell<Option<BgmVoice>>,
    encounter_source: RefCell<Option<Box<dyn AudioMemorySource>>>,
    selected_target: Cell<Option<CombatantId>>,
    event_log: RefCell<Vec<CombatEvent>>,
    presentation: RefCell<Option<CombatPresentation>>,
    hud: RefCell<CombatHudState>,
    #[cfg(feature = "agent")]
    ui_inspection: RefCell<Option<crate::openpal4::agent_ui_inspection::AgentUiInspection>>,
}

ComObject_Pal4BattleDirector!(super::Pal4BattleDirector);

impl Pal4BattleDirector {
    fn prepare_effect_draws(&self) {
        if matches!(self.entry.get(), BattleEntry::Ask | BattleEntry::Automatic) {
            if matches!(
                self.phase.get(),
                BattleDirectorPhase::AwaitingEntryChoice
                    | BattleDirectorPhase::Fighting
                    | BattleDirectorPhase::Ending
            ) && let Some(field) = &self.field_scene
            {
                field.borrow().prepare_frozen_field_effect_draws();
            }
            return;
        }
        if self.phase.get().runs_battle_presentation()
            && let Some(presentation) = self.presentation.borrow_mut().as_mut()
        {
            presentation.prepare_effect_draws();
        }
    }

    pub fn new(
        loader: Rc<AssetLoader>,
        scene_manager: ComRc<ISceneManager>,
        input: Rc<RefCell<dyn InputEngine>>,
        audio: Rc<dyn AudioEngine>,
        session: Rc<RefCell<Pal4Session>>,
        return_director: ComRc<IDirector>,
        request: PendingBattleRequest,
    ) -> Self {
        let catalog = loader.combat_catalog().unwrap_or_else(|e| {
            log::warn!("Pal4BattleDirector: failed to load combat catalog ({e}); using defaults");
            Rc::new(super::catalog::CombatCatalog::default())
        });
        let gameplay = loader.gameplay_catalog().unwrap_or_else(|e| {
            log::warn!("Pal4BattleDirector: failed to load gameplay catalog ({e}); using defaults");
            Rc::new(crate::openpal4::gameplay::GameplayCatalog::default())
        });
        let bgm_name = request.config.bgm.clone().filter(|s| !s.is_empty());
        loader
            .crt_random()
            .set_seed_override(request.seed.map(|seed| seed as u32));
        let mut config = request.config;
        let mut monsters = request.monsters;
        if monsters.is_empty() {
            // Fallback to first monster in catalog if script called giStartCombat without monsters.
            if let Some(&first_id) = catalog.monsters.keys().next() {
                monsters.push(super::EncounterMonster::new(first_id, 1));
            } else {
                monsters.push(super::EncounterMonster::new(1, 1));
            }
        }
        let sim = {
            let sess = session.borrow();
            let state = sess.state();
            config.favor = std::array::from_fn(|role| state.player_favor(role as i32, role as i32));
            BattleSimulation::from_party_and_encounter_monsters_with_rng(
                gameplay,
                catalog,
                state,
                &monsters,
                config,
                loader.combat_random(request.seed),
            )
            .expect("Pal4BattleDirector: failed to construct BattleSimulation")
        };

        Self {
            loader,
            scene_manager,
            input,
            audio,
            session,
            return_director,
            source_monster_names: request.source_monster_names,
            bgm_name,
            pause_field_bgm: RefCell::new(None),
            field_scene: None,
            entry: Cell::new(BattleEntry::Manual),
            entry_prompt: RefCell::new(None),
            automatic_elapsed: Cell::new(0.0),
            sim: RefCell::new(sim),
            settlement: RefCell::new(None),
            phase: Cell::new(BattleDirectorPhase::Fighting),
            ending_timer: Cell::new(0.0),
            defeat_banner_elapsed: Cell::new(0.0),
            ending_sfx_stage: Cell::new(0),
            game_over_timer: Cell::new(0.0),
            quick_combat_overlay_timer: Cell::new(0.0),
            pushed_scene: Cell::new(false),
            finished_notified: Cell::new(false),
            bgm_source: RefCell::new(None),
            bgm_fade_tail: RefCell::new(None),
            encounter_source: RefCell::new(None),
            selected_target: Cell::new(None),
            event_log: RefCell::new(Vec::new()),
            presentation: RefCell::new(None),
            hud: RefCell::new(CombatHudState::default()),
            #[cfg(feature = "agent")]
            ui_inspection: RefCell::new(
                crate::openpal4::agent_ui_inspection::local_inspector_enabled()
                    .then(Default::default),
            ),
        }
    }

    #[cfg(feature = "agent")]
    pub(in crate::openpal4) fn enable_ui_inspection(&self) {
        self.ui_inspection.borrow_mut().get_or_insert_default();
    }

    #[cfg(feature = "agent")]
    pub(in crate::openpal4) fn inspect_ui(
        &self,
        command: agent_server::AgentCommand,
    ) -> agent_server::AgentResponse {
        use crate::openpal4::agent_ui_inspection::COMBAT_TAB;
        use agent_server::{AgentError, AgentResponse};

        match self.ui_inspection.borrow_mut().as_mut() {
            Some(agent) => agent.dispatch(command, COMBAT_TAB, false, false),
            None => AgentResponse::err(AgentError::conflict(
                "PAL4 combat UI inspection is unavailable",
            )),
        }
    }

    fn publish_ui_inspection(&self, _frame: super::ui::CombatInspection<'_>) {
        #[cfg(feature = "agent")]
        if let Some(agent) = self.ui_inspection.borrow_mut().as_mut() {
            _frame.publish(agent);
            agent.draw_local_inspector();
        }
    }

    pub(crate) fn with_field_entry(
        mut self,
        field: Rc<RefCell<Pal4Scene>>,
        ui: Option<Rc<UiManager>>,
        pause_field_bgm: impl FnOnce() + 'static,
    ) -> Self {
        *self.pause_field_bgm.get_mut() = Some(Box::new(pause_field_bgm));
        self.entry.set(BattleEntry::from_option(
            self.session.borrow().state().gameplay_setting(0),
            self.sim.borrow().config.force_manual_entry,
        ));
        if self.entry.get() == BattleEntry::Ask
            && let Some(ui) = ui
        {
            *self.entry_prompt.get_mut() = AutomaticEntryPrompt::new(
                &self.loader,
                ui,
                Self::entry_prompt_text(self.sim.get_mut()),
            );
        }
        self.field_scene = Some(field);
        self
    }

    fn entry_prompt_text(sim: &BattleSimulation) -> &str {
        sim.gameplay
            .game_strings
            .get(&110)
            .map_or("是否自动战斗？", String::as_str)
    }

    pub fn sim(&self) -> std::cell::Ref<'_, BattleSimulation> {
        self.sim.borrow()
    }

    pub fn sim_mut(&self) -> std::cell::RefMut<'_, BattleSimulation> {
        self.sim.borrow_mut()
    }

    pub fn phase(&self) -> BattleDirectorPhase {
        self.phase.get()
    }

    pub fn settlement(&self) -> Option<BattleSettlement> {
        self.settlement.borrow().clone()
    }

    pub fn submit_command(&self, actor_id: CombatantId, cmd: CombatCommand) -> bool {
        if self.phase.get() != BattleDirectorPhase::Fighting
            || self.entry.get() != BattleEntry::Manual
        {
            return false;
        }
        let res = self.sim.borrow_mut().submit_command(actor_id, cmd);
        match res {
            Ok(events) => {
                self.hud
                    .borrow_mut()
                    .input
                    .set_submenu(super::ui::CommandSubmenu::Root);
                if let Some(pres) = self.presentation.borrow_mut().as_mut() {
                    pres.set_highlighted_target(None);
                }
                self.push_events(events);
                true
            }
            Err(_) => false,
        }
    }

    pub fn dismiss_ending(&self) -> bool {
        match self.phase.get() {
            BattleDirectorPhase::Ending if !self.has_timed_defeat_banner() => {
                self.finish_ending();
                true
            }
            _ => false,
        }
    }

    fn finish_ending(&self) {
        let is_game_over = {
            let sim = self.sim.borrow();
            sim.outcome() == BattleOutcome::Defeat && !sim.config.allow_defeat_continue
        };
        if is_game_over {
            self.close_battle();
            self.game_over_timer.set(GAME_OVER_SCREEN_DURATION);
            self.phase.set(BattleDirectorPhase::GameOverScreen);
        } else {
            self.phase.set(BattleDirectorPhase::Done);
        }
    }

    fn has_timed_defeat_banner(&self) -> bool {
        self.entry.get() == BattleEntry::Manual
            && self.sim.borrow().outcome() == BattleOutcome::Defeat
    }

    fn push_events(&self, events: Vec<CombatEvent>) {
        if events.is_empty() {
            return;
        }
        if let Some(ref mut pres) = *self.presentation.borrow_mut() {
            let sim = self.sim.borrow();
            pres.on_events(&events, &sim, &sim.catalog);
        }
        self.log_events(events);
    }

    fn log_events(&self, events: Vec<CombatEvent>) {
        let mut log = self.event_log.borrow_mut();
        log.extend(events);
        if log.len() > 64 {
            let drain = log.len() - 64;
            log.drain(0..drain);
        }
    }

    pub fn run_quick_combat(&self) {
        if self.phase.get() != BattleDirectorPhase::Fighting
            || self.entry.get() != BattleEntry::Manual
        {
            return;
        }
        if self.sim.borrow().has_pending_action() {
            return;
        }
        if !self.sim.borrow().can_quick_combat() {
            if let Some(ref mut pres) = *self.presentation.borrow_mut() {
                pres.hint_toast = Some(("首领战无法使用速战".to_string(), 2.0));
                pres.play_ui_cancel_sfx();
            }
            return;
        }
        if self.quick_combat_overlay_timer.get() <= 0.0 {
            self.quick_combat_overlay_timer
                .set(QUICK_COMBAT_OVERLAY_DURATION);
        }
        // Original PAL4 (`cbQuickEnd`) resolves Quick Combat behind `quickCombat.xml`
        // without flooding the 3D scene with overlapping damage popups, spell circles,
        // or a premature victory banner. Record events in `event_log` only.
        if let Some(ref mut pres) = *self.presentation.borrow_mut() {
            pres.action_banner = None;
            pres.popups.clear();
        }
        let events = self.sim.borrow_mut().run_quick_combat(500);
        if !events.is_empty() {
            let mut log = self.event_log.borrow_mut();
            log.extend(events);
            if log.len() > 64 {
                let drain = log.len() - 64;
                log.drain(0..drain);
            }
        }
    }

    pub fn toggle_auto_fight(&self) {
        if self.phase.get() != BattleDirectorPhase::Fighting
            || self.entry.get() != BattleEntry::Manual
        {
            return;
        }
        let mut sim = self.sim.borrow_mut();
        sim.config.auto_fight = !sim.config.auto_fight;
        if sim.config.auto_fight {
            if let BattlePhase::AwaitingPlayerCommand(_) = sim.phase {
                sim.phase = BattlePhase::AtbRunning;
            }
        }
    }

    fn command_pick_target(&self, pending: super::ui::PendingTargetAction) -> Option<CombatantId> {
        super::ui::command_pick_target(
            &self.sim.borrow(),
            pending,
            self.hud.borrow().input.selector_target,
        )
    }

    fn active_target(&self) -> Option<CombatantId> {
        let sim = self.sim.borrow();
        if let Some(id) = self.selected_target.get() {
            if sim
                .combatant(id)
                .is_some_and(|c| c.side == CombatSide::Enemy && c.alive())
            {
                return Some(id);
            }
        }
        let first = sim.alive_ids(CombatSide::Enemy).into_iter().next();
        self.selected_target.set(first);
        first
    }

    fn resolve_area_combat_bgm(&self) -> Option<String> {
        let session = self.session.borrow();
        let state = session.state();
        resolve_area_combat_bgm_from_loader(
            &self.loader,
            state.scene_name(),
            state.gameplay_block_name(),
        )
    }

    fn play_encounter_sfx(&self) {
        // Original PAL4 plays `WA14.wav` on combat entry (`pal4_dump.exe` `0x00578eb9`).
        if let Ok(data) = self.loader.load_sound("WA14", "wav") {
            let mut src = self.create_audio_source(AudioChannel::Sound);
            src.set_data(data, Codec::Wav);
            src.play(false);
            *self.encounter_source.borrow_mut() = Some(src);
        }
    }

    fn start_bgm(&self) {
        // Retail bypasses area selection whenever an explicit track is configured.
        let Some(bgm) = self
            .bgm_name
            .clone()
            .or_else(|| self.resolve_area_combat_bgm())
        else {
            return;
        };
        let stem = crate::openpal4::vm_context::normalize_track_name(&bgm);
        let data = match self.loader.load_music(&stem) {
            Ok(data) => data,
            Err(error) => {
                log::warn!("PAL4 combat BGM: could not start track {bgm:?}: {error:#}");
                return;
            }
        };
        let mut src = self.create_audio_source(AudioChannel::Music);
        src.set_data(data, Codec::Mp3);
        *self.bgm_source.borrow_mut() = Some(BgmVoice::new(src, true, 0.));
    }

    fn play_ending_music(&self, outcome: BattleOutcome) {
        // Original PAL4 ending music (`pal4_dump.exe` `0x00578f70`):
        // Victory (result 1) and flee (result 2) → `wa15.mp3`,
        // Defeat (result 0) → `wa16.mp3` (`gamedata/Music/wa16.smp`),
        // other results → no ending track.
        let candidates: &[&str] = match outcome {
            BattleOutcome::Victory | BattleOutcome::Fled => &["wa15", "WA15"],
            BattleOutcome::Defeat => &["wa16", "WA16"],
            _ => return,
        };
        if let Some(mut voice) = self.bgm_source.borrow_mut().take()
            && voice.fade_out(1.)
        {
            *self.bgm_fade_tail.borrow_mut() = Some(voice);
        }
        for &name in candidates {
            if let Ok(data) = self.loader.load_music(name) {
                self.pause_field_bgm();
                let mut src = self.create_audio_source(AudioChannel::Music);
                src.set_data(data, Codec::Mp3);
                *self.bgm_source.borrow_mut() = Some(BgmVoice::new(src, false, 0.));
                return;
            }
        }
    }

    fn create_audio_source(&self, channel: AudioChannel) -> Box<dyn AudioMemorySource> {
        create_mixed_source(self.audio.as_ref(), &self.loader.audio_mix(), channel)
    }

    fn pause_field_bgm(&self) {
        if let Some(pause) = self.pause_field_bgm.borrow_mut().take() {
            pause();
        }
    }

    fn stop_bgm(&self) {
        if let Some(mut src) = self.bgm_source.borrow_mut().take() {
            src.stop();
        }
        if let Some(mut tail) = self.bgm_fade_tail.borrow_mut().take() {
            tail.stop();
        }
    }

    fn tick_bgm(&self, delta_sec: f32) {
        if let Some(voice) = self.bgm_source.borrow_mut().as_mut() {
            voice.update(delta_sec);
        }
        let mut tail = self.bgm_fade_tail.borrow_mut();
        if tail.as_mut().is_some_and(|voice| !voice.update(delta_sec)) {
            *tail = None;
        }
    }

    fn cancel_command_selection(&self) {
        self.hud
            .borrow_mut()
            .input
            .set_submenu(super::ui::CommandSubmenu::Root);
        if let Some(pres) = self.presentation.borrow_mut().as_mut() {
            pres.set_highlighted_target(None);
        }
    }

    fn handle_keyboard(&self) {
        let input = self.input.borrow();
        let confirm =
            input.get_key_state(Key::Space).pressed() || input.get_key_state(Key::Enter).pressed();
        let cancel = input.get_key_state(Key::Escape).pressed();
        let key_1 = input.get_key_state(Key::Num1).pressed();
        let key_2 = input.get_key_state(Key::Num2).pressed();
        let key_3 = input.get_key_state(Key::Num3).pressed();
        let key_4 = input.get_key_state(Key::Num4).pressed();
        let key_5 = input.get_key_state(Key::Num5).pressed();
        let key_6 = input.get_key_state(Key::Num6).pressed();
        let key_r = input.get_key_state(Key::R).pressed();
        let key_f1 = input.get_key_state(Key::F1).pressed();
        let key_f2 = input.get_key_state(Key::F2).pressed();
        let key_f3 = input.get_key_state(Key::F3).pressed();
        let key_left = input.get_key_state(Key::Left).pressed();
        let key_right = input.get_key_state(Key::Right).pressed();
        let key_up = input.get_key_state(Key::Up).pressed();
        let key_down = input.get_key_state(Key::Down).pressed();
        let target_prev = key_left || key_up;
        let target_next = key_right || key_down;
        let defend = input.get_key_state(Key::D).pressed();
        let flee = input.get_key_state(Key::F).pressed();
        let auto_toggle = input.get_key_state(Key::A).pressed();
        let quick = input.get_key_state(Key::Q).pressed();
        drop(input);

        match self.phase.get() {
            BattleDirectorPhase::Ending => {
                // Keep `CombatEndingWindow` visible long enough for the staged
                // score/grade/loot reveal (`WA46 -> WA44 -> WA45`) before accepting confirm.
                if confirm && self.ending_timer.get() >= 0.75 {
                    self.dismiss_ending();
                }
            }
            BattleDirectorPhase::Fighting => {
                if self.sim.borrow().active_dialogue.is_some() {
                    if confirm {
                        self.sim.borrow_mut().dismiss_dialogue();
                    }
                    return;
                }
                if self.entry.get() == BattleEntry::Automatic {
                    return;
                }
                if matches!(
                    self.hud.borrow().input.submenu,
                    super::ui::CommandSubmenu::Swap { .. }
                ) {
                    // Reserve rows are pointer-driven; don't forward keys to the command wheel.
                    if cancel {
                        self.cancel_command_selection();
                    }
                    return;
                }
                if auto_toggle {
                    let mut sim = self.sim.borrow_mut();
                    sim.config.auto_fight = !sim.config.auto_fight;
                    if sim.config.auto_fight {
                        if let BattlePhase::AwaitingPlayerCommand(_) = sim.phase {
                            sim.phase = BattlePhase::AtbRunning;
                        }
                    }
                    return;
                }
                if quick {
                    self.run_quick_combat();
                    return;
                }
                let action_busy = !self.sim.borrow().config.quick_combat
                    && self
                        .presentation
                        .borrow()
                        .as_ref()
                        .map(|p| p.is_action_busy())
                        .unwrap_or(false);
                let waiting = if action_busy {
                    None
                } else {
                    match self.sim.borrow().phase {
                        BattlePhase::AwaitingPlayerCommand(id) => Some(id),
                        _ => None,
                    }
                };
                if let Some(actor_id) = waiting {
                    if cancel {
                        self.cancel_command_selection();
                        return;
                    }
                    // `pal4_dump.exe` `CombatMagicSelectWindow` (`0x552920`),
                    // `CombatPropertySelectWindow` (`0x553780`), and `CombatStuntSelectWindow`
                    // (`0x554640`): Left/Right switch tabs, Up/Down move list cursor, Enter confirms.
                    let in_list_submenu = matches!(
                        self.hud.borrow().input.submenu,
                        super::ui::CommandSubmenu::Magic
                            | super::ui::CommandSubmenu::Item
                            | super::ui::CommandSubmenu::Stunt
                    );
                    if in_list_submenu {
                        let hud = &mut self.hud.borrow_mut().input;
                        if key_left {
                            hud.submenu_tab_delta = -1;
                            return;
                        }
                        if key_right {
                            hud.submenu_tab_delta = 1;
                            return;
                        }
                        if key_up {
                            hud.submenu_nav_delta = -1;
                            return;
                        }
                        if key_down {
                            hud.submenu_nav_delta = 1;
                            return;
                        }
                        if confirm {
                            hud.submenu_confirm = true;
                            return;
                        }
                    }
                    if target_prev || target_next {
                        let sim = self.sim.borrow();
                        let hud = &mut self.hud.borrow_mut().input;
                        if let super::ui::CommandSubmenu::SelectTarget(pending) = hud.submenu {
                            let direction = if key_left || key_up {
                                super::ui::SelectorDirection::Forward
                            } else if key_right {
                                super::ui::SelectorDirection::Right
                            } else {
                                super::ui::SelectorDirection::Down
                            };
                            hud.selector_target = super::ui::cycle_selector_target(
                                &sim,
                                pending,
                                hud.selector_target,
                                direction,
                            );
                        } else {
                            let candidates = sim.alive_ids(CombatSide::Enemy);
                            if !candidates.is_empty() {
                                let idx = self
                                    .selected_target
                                    .get()
                                    .and_then(|id| candidates.iter().position(|&e| e == id))
                                    .unwrap_or(0);
                                let next_idx = if target_prev {
                                    (idx + candidates.len() - 1) % candidates.len()
                                } else {
                                    (idx + 1) % candidates.len()
                                };
                                self.selected_target.set(Some(candidates[next_idx]));
                            }
                        }
                        return;
                    }
                    // `pal4_dump.exe` `0x5419c1..0x541b83`: F1/F2/F3 swap active party slots 0/1/2.
                    let swap_slot = if key_f1 {
                        Some(0usize)
                    } else if key_f2 {
                        Some(1usize)
                    } else if key_f3 {
                        Some(2usize)
                    } else {
                        None
                    };
                    if let Some(slot_idx) = swap_slot {
                        let swap_cmd = {
                            let sim = self.sim.borrow();
                            let out_id = sim
                                .combatants
                                .iter()
                                .find(|c| c.side == CombatSide::Player && c.slot == slot_idx)
                                .map(|c| c.id);
                            let in_role =
                                sim.reserve.iter().find(|r| r.hp > 0).map(|r| r.role_slot);
                            out_id.zip(in_role).map(|(out_actor, reserve_role_slot)| {
                                CombatCommand::Swap {
                                    reserve_role_slot,
                                    out_actor: Some(out_actor),
                                }
                            })
                        };
                        if let Some(cmd) = swap_cmd {
                            self.submit_command(actor_id, cmd);
                        }
                        return;
                    }
                    // `pal4_dump.exe` `0x54191f` -> `0x57bab0`: R repeats the actor's last action.
                    if key_r {
                        let repeat_cmd = {
                            let sess = self.session.borrow();
                            let state = sess.state();
                            self.sim.borrow().build_repeat_command(
                                actor_id,
                                |id| state.equipment_count(id),
                                state.money(),
                            )
                        };
                        if let Some(cmd) = repeat_cmd {
                            self.submit_command(actor_id, cmd);
                        }
                        return;
                    }
                    // `pal4_dump.exe` `0x54193d..0x5419b8`: 1=Attack, 2=Item, 3=Magic, 4=Stunt, 5=Defend, 6=Flee.
                    if key_1 {
                        let already_attack_pick = matches!(
                            self.hud.borrow().input.submenu,
                            super::ui::CommandSubmenu::SelectTarget(
                                super::ui::PendingTargetAction::Attack
                            )
                        );
                        if already_attack_pick {
                            let target =
                                self.command_pick_target(super::ui::PendingTargetAction::Attack);
                            if let Some(target) = target {
                                self.submit_command(actor_id, CombatCommand::Attack { target });
                            }
                        } else {
                            self.hud.borrow_mut().input.set_submenu(
                                super::ui::CommandSubmenu::SelectTarget(
                                    super::ui::PendingTargetAction::Attack,
                                ),
                            );
                        }
                    } else if key_2 {
                        self.hud
                            .borrow_mut()
                            .input
                            .set_submenu(super::ui::CommandSubmenu::Item);
                    } else if key_3 {
                        self.hud
                            .borrow_mut()
                            .input
                            .set_submenu(super::ui::CommandSubmenu::Magic);
                    } else if key_4 {
                        self.hud
                            .borrow_mut()
                            .input
                            .set_submenu(super::ui::CommandSubmenu::Stunt);
                    } else if key_5 || defend {
                        self.submit_command(actor_id, CombatCommand::Defend);
                    } else if key_6 || flee {
                        self.submit_command(actor_id, CombatCommand::Flee);
                    } else if confirm {
                        let pending_sel = match self.hud.borrow().input.submenu {
                            super::ui::CommandSubmenu::SelectTarget(pending) => Some(pending),
                            _ => None,
                        };
                        if let Some(pending) = pending_sel {
                            if let Some(target) = self.command_pick_target(pending) {
                                let cmd = super::ui::build_targeted_command(pending, target);
                                self.submit_command(actor_id, cmd);
                            }
                        } else if let Some(target) = self.active_target() {
                            self.submit_command(actor_id, CombatCommand::Attack { target });
                        }
                    }
                }
            }
            BattleDirectorPhase::AwaitingEntryChoice
            | BattleDirectorPhase::GameOverScreen
            | BattleDirectorPhase::Done => {}
        }
    }

    fn finalize_battle_settlement(&self) {
        if self.settlement.borrow().is_some() {
            return;
        }
        let gameplay = self
            .loader
            .gameplay_catalog()
            .unwrap_or_else(|_| Rc::new(crate::openpal4::gameplay::GameplayCatalog::default()));
        let mut sim = self.sim.borrow_mut();
        let mut settlement = BattleSettlement::compute(&mut sim);
        {
            let mut session = self.session.borrow_mut();
            settlement.apply_to_persistent_state(&sim, session.state_mut(), &gameplay);
        }
        if settlement.outcome == BattleOutcome::Victory {
            if let Some(ref mut pres) = *self.presentation.borrow_mut() {
                pres.play_settlement_open_sfx();
            }
        }
        if !settlement.level_ups.is_empty() {
            if let Some(ref mut pres) = *self.presentation.borrow_mut() {
                for &(role_slot, _, _) in &settlement.level_ups {
                    if let Some(c) = sim.combatants.iter().find(|c| {
                        c.side == CombatSide::Player && c.role_slot == Some(role_slot) && c.alive()
                    }) {
                        pres.play_level_up_effect(c.id);
                    }
                }
            }
        }
        log::info!(
            "PAL4 battle ended: outcome={:?} grade={} exp={:?} money=+{} items={}",
            settlement.outcome,
            settlement.grade.label(),
            settlement.exp_per_role,
            settlement.money_gained,
            settlement.items_gained.len(),
        );
        *self.settlement.borrow_mut() = Some(settlement);
    }

    fn notify_session_finished(&self) {
        if self.finished_notified.replace(true) {
            return;
        }
        let outcome = self.sim.borrow().outcome();
        let settlement = self
            .settlement
            .borrow()
            .clone()
            .unwrap_or_else(|| BattleSettlement::compute(&mut self.sim.borrow_mut()));
        self.session
            .borrow()
            .finish_battle(outcome, settlement, self.source_monster_names.clone());
    }

    fn close_battle(&self) {
        if !self.finished_notified.get() {
            self.release_battle_resources();
            self.notify_session_finished();
        }
    }

    fn release_battle_resources(&self) {
        self.loader.crt_random().set_seed_override(None);
        if let Some(mut src) = self.encounter_source.borrow_mut().take() {
            src.stop();
        }
        if let Some(mut presentation) = self.presentation.borrow_mut().take() {
            presentation.eft_player.release_group();
        }
        if self.pushed_scene.replace(false) {
            let _ = self.scene_manager.pop_scene();
        }
    }

    fn enter_battle(&self) {
        self.entry_prompt.borrow_mut().take();
        self.phase.set(BattleDirectorPhase::Fighting);
        if self.entry.get() == BattleEntry::Automatic {
            self.sim.borrow_mut().config.automatic_entry = true;
            self.play_encounter_sfx();
            return;
        }

        self.pause_field_bgm();
        let pres = CombatPresentation::build(
            &self.sim.borrow(),
            self.loader.clone(),
            self.loader.audio_engine(),
        );
        let scene = pres.scene();
        self.sim.borrow_mut().enable_timed_actions();
        *self.presentation.borrow_mut() = Some(pres);
        self.scene_manager.push_scene(scene);
        self.pushed_scene.set(true);
        self.play_encounter_sfx();
        self.start_bgm();
    }
}

impl IPal4BattleDirectorImpl for Pal4BattleDirector {}

impl IDirectorImpl for Pal4BattleDirector {
    fn activate(&self) {
        let enemy_count = self.sim.borrow().alive_ids(CombatSide::Enemy).len();
        log::info!(
            "Pal4BattleDirector::activate: scene='{}' monsters={}",
            self.sim.borrow().config.combat_scene,
            enemy_count
        );
        // Upload PAL4 combat portrait atlas (`zhangdouxiaotouxiang_0.imageset`)
        // when running with an active Imgui texture cache.
        if let Some(cache) = self.session.borrow().texture_cache() {
            self.hud
                .borrow_mut()
                .assets
                .init_portraits(self.loader.vfs(), &cache);
        }
        if self.entry.get() == BattleEntry::Ask {
            self.phase.set(BattleDirectorPhase::AwaitingEntryChoice);
        } else {
            self.enter_battle();
        }
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        self.tick_bgm(delta_sec);
        if self.phase.get() == BattleDirectorPhase::AwaitingEntryChoice {
            if self.entry.get() == BattleEntry::Ask {
                let input = self.input.borrow();
                if input.get_key_state(Key::Escape).pressed() {
                    self.entry.set(BattleEntry::Manual);
                } else if self.entry_prompt.borrow().is_none()
                    && (input.get_key_state(Key::Enter).pressed()
                        || input.get_key_state(Key::Space).pressed())
                {
                    self.entry.set(BattleEntry::Automatic);
                }
            }
            if self.entry.get() != BattleEntry::Ask {
                self.enter_battle();
            }
            self.prepare_effect_draws();
            return None;
        }
        self.handle_keyboard();

        if self.phase.get() == BattleDirectorPhase::GameOverScreen {
            let rem = (self.game_over_timer.get() - delta_sec.max(0.0)).max(0.0);
            self.game_over_timer.set(rem);
            if rem > 0.0 {
                return None;
            }
            self.phase.set(BattleDirectorPhase::Done);
        } else if self.phase.get() == BattleDirectorPhase::Ending {
            let dt = delta_sec.max(0.0);
            let elapsed = self.ending_timer.get() + dt;
            self.ending_timer.set(elapsed);
            if self.has_timed_defeat_banner() {
                // The stage timer dispatches the defeat close before the EFT update.
                if elapsed >= DEFEAT_CLOSE_DELAY {
                    self.finish_ending();
                    if self.phase.get() == BattleDirectorPhase::GameOverScreen {
                        return None;
                    }
                } else if elapsed > DEFEAT_BANNER_DELAY {
                    // The delayed banner consumes the entire crossing frame.
                    self.defeat_banner_elapsed
                        .set(self.defeat_banner_elapsed.get() + dt);
                }
            }
        }
        let phase = self.phase.get();
        let ending = phase == BattleDirectorPhase::Ending;
        let (time_scale, impact_events) =
            // Native close and CombatOver do not run the battle presentation/EFT tick.
            if phase.runs_battle_presentation()
                && let Some(ref mut pres) = *self.presentation.borrow_mut()
            {
                let in_target_select = matches!(
                    self.hud.borrow().input.submenu,
                    super::ui::CommandSubmenu::SelectTarget(_)
                );
                let waiting_ui_actor = if ending || pres.is_action_busy() || in_target_select {
                    None
                } else {
                    let sim = self.sim.borrow();
                    match sim.phase {
                        BattlePhase::AwaitingPlayerCommand(id) => sim
                            .combatant(id)
                            .and_then(|c| c.role_slot)
                            .map(|slot| (id, slot)),
                        _ => None,
                    }
                };
                pres.sync_ui_control_camera(waiting_ui_actor);
                pres.eft_player
                    .set_clip_distance(self.session.borrow().state().camera_clip_distance());
                pres.update_live(delta_sec, ending, &mut self.sim.borrow_mut())
            } else {
                (1.0, Vec::new())
            };
        if !impact_events.is_empty() {
            self.log_events(impact_events);
        }

        let next = match phase {
            BattleDirectorPhase::AwaitingEntryChoice => unreachable!("entry choice handled above"),
            BattleDirectorPhase::Fighting => {
                // While `quickCombat.xml` (`xiaoyouxikuang` + animated `tianhea`/`tianheb`)
                // is playing, hold the transition into `CombatEndingWindow` until it finishes.
                let qc_rem = self.quick_combat_overlay_timer.get();
                if qc_rem > 0.0 {
                    let next_rem = (qc_rem - delta_sec).max(0.0);
                    self.quick_combat_overlay_timer.set(next_rem);
                    if next_rem > 0.0 {
                        self.prepare_effect_draws();
                        return None;
                    }
                }
                // Original PAL4 (`cbActionSequence::updateActionState` 0x528200) pauses ATB
                // whenever any actor is still playing an action/dying clip or an `.eft` VFX
                // is active, resuming only once all actors return to `Prepare`/`Dead`/`Fleeed`.
                let quick_mode = self.sim.borrow().config.quick_combat;
                let action_busy = !quick_mode
                    && self
                        .presentation
                        .borrow()
                        .as_ref()
                        .is_some_and(|p| p.is_action_busy());
                if !action_busy {
                    let mut sim = self.sim.borrow_mut();
                    let mut events = Vec::new();
                    if self.entry.get() == BattleEntry::Automatic
                        && sim.outcome() == BattleOutcome::Ongoing
                    {
                        let elapsed = self.automatic_elapsed.get() + delta_sec.max(0.0);
                        self.automatic_elapsed.set(elapsed);
                        if elapsed >= 20.0 {
                            events.extend(sim.automatic_entry_timeout());
                        }
                    }
                    events.extend(sim.tick(delta_sec * time_scale * 1000.0));
                    drop(sim);
                    self.push_events(events);
                }
                let outcome = self.sim.borrow().outcome();
                let still_busy = !quick_mode
                    && self
                        .presentation
                        .borrow()
                        .as_ref()
                        .is_some_and(|p| p.is_action_busy());
                if outcome != BattleOutcome::Ongoing && !still_busy {
                    self.finalize_battle_settlement();
                    if outcome == BattleOutcome::Fled {
                        self.play_ending_music(outcome);
                        self.phase.set(BattleDirectorPhase::Done);
                    } else {
                        if let Some(ref mut pres) = *self.presentation.borrow_mut() {
                            pres.on_battle_ending(outcome, &mut self.sim.borrow_mut());
                        }
                        self.play_ending_music(outcome);
                        self.ending_timer.set(0.0);
                        self.defeat_banner_elapsed.set(0.0);
                        self.ending_sfx_stage.set(0);
                        self.phase.set(BattleDirectorPhase::Ending);
                        if self.entry.get() == BattleEntry::Automatic
                            && outcome == BattleOutcome::Defeat
                        {
                            // Automatic non-victory bypasses the normal settlement panel.
                            self.finish_ending();
                        }
                    }
                }
                None
            }
            BattleDirectorPhase::Ending => {
                let elapsed = self.ending_timer.get();
                // Staged native `CombatEndingWindow` SFX sequence (`pal4_dump.exe` `0x00547b32`..`0x005488d8`):
                // WA46 (score/panel) -> WA44 (grade stamp) -> WA45 (prize/loot) -> WA47 (level-up hint).
                if let Some(sett) = self.settlement.borrow().as_ref() {
                    if sett.outcome == BattleOutcome::Victory {
                        let mut stage = self.ending_sfx_stage.get();
                        if let Some(ref mut pres) = *self.presentation.borrow_mut() {
                            if stage == 0 && elapsed >= 0.15 {
                                pres.play_settlement_score_sfx();
                                stage = 1;
                            }
                            if stage == 1 && elapsed >= 0.45 {
                                pres.play_settlement_grade_sfx();
                                stage = 2;
                            }
                            if stage == 2 && elapsed >= 0.75 {
                                if sett.money_gained > 0
                                    || !sett.items_gained.is_empty()
                                    || !sett.grade_bonus_items.is_empty()
                                {
                                    pres.play_settlement_prize_sfx();
                                }
                                stage = 3;
                            }
                            if stage == 3 && elapsed >= 1.05 {
                                if !sett.level_ups.is_empty() {
                                    pres.play_settlement_levelup_hint_sfx();
                                }
                                stage = 4;
                            }
                        }
                        self.ending_sfx_stage.set(stage);
                    }
                }
                // Auto-dismiss after 2.5s in quick/auto mode so scripted
                // auto-battles don't stall waiting for a keypress.
                let auto_close = {
                    let sim = self.sim.borrow();
                    sim.outcome() == BattleOutcome::Victory
                        && (sim.config.auto_fight || sim.config.quick_combat)
                };
                if auto_close && elapsed >= 2.5 {
                    self.dismiss_ending();
                }
                None
            }
            BattleDirectorPhase::GameOverScreen => unreachable!("Game Over timer handled above"),
            BattleDirectorPhase::Done => {
                self.stop_bgm();
                self.close_battle();
                let is_game_over = {
                    let sim = self.sim.borrow();
                    sim.outcome() == BattleOutcome::Defeat && !sim.config.allow_defeat_continue
                };
                if is_game_over {
                    self.session.borrow().request_game_over_title();
                }
                Some(self.return_director.clone())
            }
        };
        if next.is_none() {
            self.prepare_effect_draws();
        }
        next
    }

    fn deactivate(&self) {
        self.stop_bgm();
        if !self.finished_notified.get() {
            self.release_battle_resources();
        }
    }
}

impl IUiLayerImpl for Pal4BattleDirector {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        #[cfg(feature = "agent")]
        let inspection_enabled = self.ui_inspection.borrow().is_some();
        #[cfg(not(feature = "agent"))]
        let inspection_enabled = false;
        let mut inspection = super::ui::CombatInspection::new(&ui, inspection_enabled);
        let input = CombatFrameInput::sample(&ui);
        if self.phase.get() == BattleDirectorPhase::GameOverScreen {
            let hud = self.hud.borrow();
            let frame = super::ui::prepare_game_over(
                input,
                &hud.assets,
                self.game_over_timer.get() / GAME_OVER_SCREEN_DURATION,
            );
            frame.paint(&ui);
            frame.inspect(&mut inspection);
            self.publish_ui_inspection(inspection);
            return;
        }
        if self.phase.get() == BattleDirectorPhase::AwaitingEntryChoice {
            let choice = if let Some(prompt) = self.entry_prompt.borrow_mut().as_mut() {
                prompt.render(&*self.input.borrow(), dt)
            } else {
                let (frame, choice) = super::ui::prepare_automatic_entry_prompt(
                    input,
                    Self::entry_prompt_text(&self.sim.borrow()),
                );
                frame.paint(&ui);
                frame.inspect(&mut inspection);
                choice
            };
            self.publish_ui_inspection(inspection);
            if let Some(automatic) = choice {
                self.entry.set(if automatic {
                    BattleEntry::Automatic
                } else {
                    BattleEntry::Manual
                });
            }
            return;
        }
        if self.entry.get() == BattleEntry::Automatic {
            let action = {
                let hud = self.hud.borrow();
                let (frame, action) = super::ui::prepare_automatic_battle_hud(
                    &ui,
                    &self.sim.borrow(),
                    &hud.assets,
                    self.settlement.borrow().as_ref(),
                    self.phase.get(),
                    self.ending_timer.get(),
                    input,
                );
                frame.paint(&ui);
                frame.inspect(&mut inspection);
                action
            };
            self.publish_ui_inspection(inspection);
            match action {
                Some(CombatUiAction::DismissDialogue) => self.sim.borrow_mut().dismiss_dialogue(),
                Some(CombatUiAction::DismissEnding) if self.ending_timer.get() >= 0.75 => {
                    self.dismiss_ending();
                }
                _ => {}
            }
            return;
        }
        let (commands, confirm_sound) = {
            let pres_guard = self.presentation.borrow();
            let Some(pres) = pres_guard.as_ref() else {
                self.publish_ui_inspection(inspection);
                return;
            };
            let sim = self.sim.borrow();
            let sess = self.session.borrow();
            let sett = self.settlement.borrow();
            let CombatHudState { input: hud, assets } = &mut *self.hud.borrow_mut();
            let prev_submenu = hud.submenu;
            let qc_rem = self.quick_combat_overlay_timer.get();
            let quick_combat_elapsed = if qc_rem > 0.0 {
                Some((QUICK_COMBAT_OVERLAY_DURATION - qc_rem).max(0.0))
            } else {
                None
            };
            let ending_elapsed = if sim.outcome() == BattleOutcome::Defeat {
                self.defeat_banner_elapsed.get()
            } else {
                self.ending_timer.get()
            };
            let (frame, commands) = prepare_combat_frame(
                &ui,
                &sim,
                pres,
                sess.state(),
                sett.as_ref(),
                self.phase.get() == BattleDirectorPhase::Ending,
                ending_elapsed,
                quick_combat_elapsed,
                assets,
                hud,
                input,
            );
            frame.paint(&ui);
            frame.inspect(&mut inspection);
            let confirm_sound = if commands.action.is_some() {
                Some(true)
            } else {
                (hud.submenu != prev_submenu)
                    .then_some(hud.submenu != super::ui::CommandSubmenu::Root)
            };
            (commands, confirm_sound)
        };
        self.publish_ui_inspection(inspection);

        for sound_id in commands.widget_sounds {
            radiance::ui::UiSurface::play_sound(&ui, sound_id);
        }
        if let Some(pres) = self.presentation.borrow_mut().as_mut() {
            pres.set_highlighted_target(commands.highlighted_target);
            match confirm_sound {
                Some(true) => pres.play_ui_confirm_sfx(),
                Some(false) => pres.play_ui_cancel_sfx(),
                None => {}
            }
        }
        if let Some(action) = commands.action {
            match action {
                CombatUiAction::SubmitCommand(actor_id, cmd) => {
                    self.submit_command(actor_id, cmd);
                }
                CombatUiAction::ToggleAuto => self.toggle_auto_fight(),
                CombatUiAction::RunQuickCombat => self.run_quick_combat(),
                CombatUiAction::DismissDialogue => self.sim.borrow_mut().dismiss_dialogue(),
                CombatUiAction::DismissEnding => {
                    if self.ending_timer.get() >= 0.75 {
                        self.dismiss_ending();
                    }
                }
            }
        }
    }
}

/// Evaluates `<SCENE>_COMBAT_MUSIC` inside `gamedata/script/Music.csb` on a
/// scratch AngelScript VM (`pal4_dump.exe` `0x00513c40`), returning the
/// authored combat BGM track name (e.g. `"P10"`).
pub(crate) fn resolve_area_combat_bgm_from_loader(
    loader: &AssetLoader,
    scene: &str,
    block: &str,
) -> Option<String> {
    if scene.is_empty() {
        return None;
    }
    let module = match loader.load_music_module() {
        Ok(module) => module,
        Err(error) => {
            log::warn!("PAL4 combat BGM: could not load Music.csb: {error:#}");
            return None;
        }
    };
    resolve_area_combat_bgm_from_module(module, scene, block, loader.crt_random())
}

fn resolve_area_combat_bgm_from_module(
    module: Rc<RefCell<crate::scripting::angelscript::ScriptModule>>,
    scene: &str,
    block: &str,
    random: Rc<crate::openpal4::random::Pal4CrtRandom>,
) -> Option<String> {
    if scene.is_empty() {
        return None;
    }
    let fn_name = format!("{}_COMBAT_MUSIC", scene.to_uppercase());
    let exists = module
        .borrow()
        .functions
        .iter()
        .any(|f| f.name.as_str() == fn_name);
    if !exists {
        return None;
    }
    let chosen = Rc::new(RefCell::new(None::<String>));
    let block_cmp = block.to_string();

    use crate::scripting::angelscript::{
        GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction, ScriptVm,
    };
    let native = crate::openpal4::scripting::create_context();
    let mut gctx = ScriptGlobalContext::<()>::new();
    for function in native.functions().iter().skip(gctx.functions().len()) {
        let chosen_set = chosen.clone();
        let block_cmp = block_cmp.clone();
        let random = random.clone();
        gctx.register_function(ScriptGlobalFunction::new(
            &function.name,
            Box::new(move |name: &str, vm: &mut ScriptVm<()>| {
                match name {
                    "giBGMConfigSetMusic" => {
                        crate::as_params!(vm, file_str: i32);
                        if let Some(track) = vm
                            .resolve_object_index(file_str as u32)
                            .and_then(|obj| vm.get_object(obj))
                        {
                            *chosen_set.borrow_mut() = (!track.is_empty()).then(|| track.clone());
                        }
                    }
                    "giBGMConfigIsInArea" => {
                        crate::as_params!(vm, area_str: i32);
                        let matches = vm
                            .resolve_object_index(area_str as u32)
                            .and_then(|obj| vm.get_object(obj))
                            .is_some_and(|area| block_cmp.eq_ignore_ascii_case(area));
                        vm.set_ret_value(if matches { 1 } else { 0 });
                    }
                    "giGetRandnum" => {
                        crate::as_params!(vm, min: i32, max: i32);
                        vm.set_ret_value(random.script_integer(min, max));
                    }
                    other => {
                        log::debug!("Music.csb combat BGM eval ignored syscall: {}", other);
                    }
                }
                GlobalFunctionState::Completed
            }),
        ));
    }

    let mut vm = ScriptVm::new_idle(Rc::new(RefCell::new(gctx)), ());
    vm.set_function_by_name2(module, &fn_name);
    // AngelScript emits cooperative `Suspend` opcodes inside `Music.csb`, so
    // drive the scratch VM across yields until the function returns.
    for _ in 0..256 {
        vm.execute(0.0);
        if vm.current_function_name().is_none() {
            break;
        }
    }
    chosen.borrow().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use radiance::{
        input::{Axis, AxisState, KeyState, SyntheticInputBridge},
        math::Vec3,
        scene::DefaultSceneManager,
    };

    struct ReturnDirector;
    ComObject_Pal4BattleDirector!(super::ReturnDirector);

    impl IPal4BattleDirectorImpl for ReturnDirector {}
    impl IDirectorImpl for ReturnDirector {
        fn activate(&self) {}
        fn update(&self, _: f32) -> Option<ComRc<IDirector>> {
            None
        }
        fn deactivate(&self) {}
    }

    impl IUiLayerImpl for ReturnDirector {
        fn render(&self, _: ComRc<IUiHost>, _: f32) {}
    }

    struct NoInput;

    impl InputEngine for NoInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }

        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    #[test]
    #[ignore = "requires original PAL4 monster data; set PAL4_ASSET_ROOT"]
    fn retained_ui_acceptance_pal4_stock_director_commits_one_defend_per_press() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let loader = battle_entry_fixture_loader(&[], None);
        let battle = Pal4BattleDirector::new(
            loader.clone(),
            ComRc::from_object(DefaultSceneManager::new()),
            Rc::new(RefCell::new(NoInput)),
            loader.audio_engine(),
            Rc::new(RefCell::new(Pal4Session::new())),
            ComRc::from_object(ReturnDirector),
            PendingBattleRequest {
                config: super::super::BattleConfig::default(),
                monsters: vec![super::super::EncounterMonster::new(2501, 0)],
                source_monster_names: vec![],
                seed: Some(1),
            },
        );
        let await_command = || {
            let mut sim = battle.sim_mut();
            let actor = sim.combatants.first_mut().unwrap();
            assert_eq!(actor.side, super::super::CombatSide::Player);
            actor.hp = 100;
            actor.defending = false;
            let actor_id = actor.id;
            sim.phase = BattlePhase::AwaitingPlayerCommand(actor_id);
            actor_id
        };
        let actor = await_command();
        let pres = CombatPresentation::build(&battle.sim(), loader.clone(), loader.audio_engine());
        *battle.presentation.borrow_mut() = Some(pres);
        let finish_presentation = || {
            let mut pres = battle.presentation.borrow_mut();
            let pres = pres.as_mut().unwrap();
            for _ in 0..200 {
                if !pres.is_action_busy() {
                    return;
                }
                pres.update(0.05, false, &battle.sim());
            }
            panic!("combat presentation never returned to input");
        };
        finish_presentation();
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        *recording.mouse_pos.borrow_mut() = (118., 516.);
        let draw = |clicked, down| {
            recording.calls.borrow_mut().clear();
            recording.mouse_clicked_buttons.borrow_mut()[0] = clicked;
            recording.set_mouse_down(down);
            battle.render(ui.clone(), 0.);
        };
        let defend_count = || {
            battle
                .event_log
                .borrow()
                .iter()
                .filter(|event| matches!(event, CombatEvent::DefendStarted { actor: id } if *id == actor))
                .count()
        };
        let console_painted = || {
            recording
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "防御 [D]"))
        };
        draw(false, false);
        assert!(
            console_painted(),
            "the actor must start at the command console"
        );
        assert_eq!(defend_count(), 0);
        draw(true, true);
        assert!(
            console_painted(),
            "the submission frame must still paint the outgoing command console: {:?}",
            *battle.event_log.borrow()
        );
        assert_eq!(defend_count(), 1);
        assert!(battle.sim().combatant(actor).unwrap().defending);

        // Make the next turn eligible while the old button is still held.
        assert_eq!(await_command(), actor);
        finish_presentation();
        draw(false, true);
        assert!(console_painted());
        draw(false, false);
        assert_eq!(defend_count(), 1);
        assert!(!battle.sim().combatant(actor).unwrap().defending);
        draw(true, true);
        assert_eq!(defend_count(), 2);
    }

    #[test]
    #[ignore = "requires original PAL4 monster data; set PAL4_ASSET_ROOT"]
    fn reserve_picker_consumes_combat_hotkeys_until_escape() {
        use super::super::ui::CommandSubmenu;

        let loader = battle_entry_fixture_loader(&[], None);
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let battle = Pal4BattleDirector::new(
            loader.clone(),
            ComRc::from_object(DefaultSceneManager::new()),
            input.clone(),
            loader.audio_engine(),
            Rc::new(RefCell::new(Pal4Session::new())),
            ComRc::from_object(ReturnDirector),
            PendingBattleRequest {
                config: super::super::BattleConfig::default(),
                monsters: vec![super::super::EncounterMonster::new(2501, 0)],
                source_monster_names: vec![],
                seed: Some(1),
            },
        );
        let actor_id = {
            let mut sim = battle.sim.borrow_mut();
            let actor = sim.combatants.first_mut().unwrap();
            actor.hp = 100;
            let actor_id = actor.id;
            sim.phase = BattlePhase::AwaitingPlayerCommand(actor_id);
            actor_id
        };
        assert!(battle.active_target().is_some());
        battle.selected_target.set(None);
        let swap = CommandSubmenu::Swap {
            out_actor: Some(actor_id),
        };
        battle.hud.borrow_mut().input.set_submenu(swap);
        let press = |key| {
            input.borrow_mut().tap(key);
            battle.handle_keyboard();
            input.borrow_mut().end_frame();
        };
        for key in [
            Key::Enter,
            Key::Space,
            Key::Right,
            Key::Num3,
            Key::Num5,
            Key::A,
            Key::Q,
        ] {
            press(key);
            assert_eq!(battle.hud.borrow().input.submenu, swap, "{key:?}");
            assert_eq!(
                battle.sim.borrow().phase,
                BattlePhase::AwaitingPlayerCommand(actor_id),
                "{key:?}"
            );
            assert!(!battle.sim.borrow().config.auto_fight);
            assert!(!battle.sim.borrow().config.quick_combat);
            assert_eq!(battle.selected_target.get(), None, "{key:?}");
        }
        press(Key::Escape);
        assert_eq!(battle.hud.borrow().input.submenu, CommandSubmenu::Root);
        press(Key::Enter);
        assert_ne!(
            battle.sim.borrow().phase,
            BattlePhase::AwaitingPlayerCommand(actor_id)
        );
    }

    fn battle_entry_fixture_loader(
        extra_music: &[&str],
        music_module: Option<Vec<u8>>,
    ) -> Rc<AssetLoader> {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let assets = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let stock = packfs::init_virtual_fs(&assets, None);
        let mut database = mini_fs::RamFs::new();
        database.touch(
            "Pal4db.db",
            stock.read_to_end("/gamedata/database/Pal4db.db").unwrap(),
        );
        let mut sounds = mini_fs::RamFs::new();
        sounds.touch(
            "WA14.wav",
            stock.read_to_end("/gamedata/PALSound/WA14.wav").unwrap(),
        );
        let mut music = mini_fs::RamFs::new();
        for track in ["wa15.smp", "wa16.smp"]
            .into_iter()
            .chain(extra_music.iter().copied())
        {
            music.touch(
                track,
                stock
                    .read_to_end(format!("/gamedata/Music/{}", track.to_ascii_lowercase()))
                    .unwrap(),
            );
        }
        let mut vfs = mini_fs::MiniFs::new(false)
            .mount("/gamedata/database", database)
            .mount(
                "/gamedata/effect/Effect",
                mini_fs::LocalFs::new(std::path::Path::new(&assets).join("gamedata/effect/Effect")),
            )
            .mount("/gamedata/PALSound", sounds)
            .mount("/gamedata/Music", music);
        if let Some(module) = music_module {
            let mut scripts = mini_fs::RamFs::new();
            scripts.touch("Music.csb", module);
            vfs = vfs.mount("/gamedata/script", scripts);
        }
        eft_fixture_loader(vfs)
    }

    #[test]
    #[ignore = "requires original PAL4 database, effects and audio; set PAL4_ASSET_ROOT"]
    fn automatic_entry_keeps_the_field_group_frozen_until_return() {
        use radiance::audio::SoftwareAudioEngine;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        for (option, param, answer, forced_outcome, expected_manual) in [
            (0, None, None, None, true),
            (1, Some(false), None, None, true),
            (2, Some(true), None, None, true),
            (1, None, None, Some(BattleOutcome::Defeat), false),
            (1, None, None, Some(BattleOutcome::Victory), false),
            (0, None, None, Some(BattleOutcome::Fled), true),
            (2, None, Some(Key::Escape), None, true),
            (2, None, Some(Key::Enter), None, false),
        ] {
            let loader = battle_entry_fixture_loader(&[], None);
            let field = Rc::new(RefCell::new(Pal4Scene::new_empty()));
            let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
                RefCell::new(NoInput),
            ))));
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            session
                .borrow_mut()
                .state_mut()
                .set_gameplay_setting(0, option);
            session.borrow().add_staged_combat_monster(2501, 0);
            if let Some(must_win) = param {
                session
                    .borrow()
                    .config_staged_combat_param(must_win, 0, 0, 1);
            }
            session.borrow().start_staged_combat("M01".into());
            let request = session.borrow().take_pending_battle().unwrap();
            let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
            let field_bgm_pauses = Rc::new(Cell::new(0));
            let pauses = field_bgm_pauses.clone();
            let battle = Pal4BattleDirector::new(
                loader.clone(),
                ComRc::from_object(DefaultSceneManager::new()),
                input.clone(),
                audio.clone(),
                session.clone(),
                ComRc::from_object(ReturnDirector),
                request,
            )
            .with_field_entry(field.clone(), None, move || pauses.set(pauses.get() + 1));

            let random = loader.crt_random();
            let thunder_seed = 0x18d70e33;
            let thunder_after_draw = answer.map(|_| {
                let field = field.borrow();
                field.play_script_effect(&loader, "HW_XS013", 1, Vec3::new_zeros());
                (0..20)
                    .find_map(|_| {
                        field.advance_field_effects(0.025, &session.borrow());
                        *random.state() = thunder_seed;
                        field.prepare_frozen_field_effect_draws();
                        let after = *random.state();
                        (after != thunder_seed).then_some(after)
                    })
                    .expect("stock Thunder must reach a draw-only refresh")
            });
            field
                .borrow()
                .play_script_effect(&loader, "H_190", 0, Vec3::new_zeros());
            battle.activate();
            let mut cue_pcm = vec![0.0; 44100 * 2];
            if let Some(key) = answer {
                assert_eq!(battle.phase(), BattleDirectorPhase::AwaitingEntryChoice);
                assert_eq!(field_bgm_pauses.get(), 0);
                audio.mixer().render_stereo_f32(&mut cue_pcm);
                assert!(cue_pcm.iter().all(|&sample| sample == 0.0));
                let message = battle.sim().gameplay.game_strings[&110].clone();
                let (recorder, ui) = RecordingUiHost::create();
                recorder.set_display_size(800, 600);
                battle.render(ui.clone(), 0.0);
                assert!(
                    recorder
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == &message))
                );
                *random.state() = thunder_seed;
                assert!(battle.update(21.0).is_none());
                assert_eq!(Some(*random.state()), thunder_after_draw);
                assert_eq!(battle.automatic_elapsed.get(), 0.0);
                assert!(!battle.pushed_scene.get());
                if key == Key::Enter {
                    *recorder.mouse_pos.borrow_mut() = (320.0, 384.0);
                    recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
                    battle.render(ui, 0.0);
                } else {
                    input.borrow().tap(key);
                }
                assert!(battle.update(0.5).is_none());
                input.borrow().end_frame();
            }
            assert_eq!(battle.phase(), BattleDirectorPhase::Fighting);
            assert_eq!(battle.pushed_scene.get(), expected_manual);
            assert_eq!(battle.sim().config.automatic_entry, !expected_manual);
            assert_eq!(field_bgm_pauses.get(), usize::from(expected_manual));
            audio.mixer().render_stereo_f32(&mut cue_pcm);
            assert!(cue_pcm.iter().any(|&sample| sample != 0.0));
            if expected_manual && forced_outcome == Some(BattleOutcome::Fled) {
                battle.stop_bgm();
                battle.sim_mut().phase = BattlePhase::Ended(BattleOutcome::Fled);
                for _ in 0..128 {
                    if battle.phase() != BattleDirectorPhase::Fighting {
                        break;
                    }
                    assert!(battle.update(0.0625).is_none());
                }
                assert_eq!(battle.phase(), BattleDirectorPhase::Done);
                assert!(battle.bgm_source.borrow().is_some(), "flee starts WA15");
                assert!(battle.update(0.0).is_some());
                assert_eq!(
                    session.borrow().last_battle_outcome(),
                    Some(BattleOutcome::Fled)
                );
            } else if !expected_manual {
                assert!(battle.bgm_source.borrow().is_none());
                battle.run_quick_combat();
                battle.toggle_auto_fight();
                assert!(!battle.sim().config.quick_combat);
                assert!(!battle.sim().config.auto_fight);
                assert!(battle.presentation.borrow().is_none());
                if answer.is_some() {
                    battle.automatic_elapsed.set(19.0);
                    battle.sim_mut().rng = super::super::rng::CombatRng::new(1);
                    assert!(battle.update(0.5).is_none());
                    assert_eq!(battle.sim().outcome(), BattleOutcome::Ongoing);
                    battle.sim_mut().rng = super::super::rng::CombatRng::new(1);
                    assert!(battle.update(0.5).is_none());
                    assert_eq!(battle.sim().outcome(), BattleOutcome::Fled);
                    assert_eq!(field_bgm_pauses.get(), 1);
                    assert!(battle.bgm_source.borrow().is_some());
                } else if let Some(outcome) = forced_outcome {
                    battle.sim_mut().phase = BattlePhase::Ended(outcome);
                    assert!(battle.update(0.0).is_none());
                    assert_eq!(field_bgm_pauses.get(), 1);
                    assert!(battle.bgm_source.borrow().is_some());
                    if outcome == BattleOutcome::Victory {
                        assert_eq!(battle.phase(), BattleDirectorPhase::Ending);
                        assert_eq!(
                            battle.settlement.borrow().as_ref().unwrap().grade,
                            super::super::settlement::CombatGrade::Fourth
                        );
                        assert!(battle.update(3.0).is_none());
                        assert_eq!(battle.phase(), BattleDirectorPhase::Ending);
                        assert_eq!(session.borrow().combat_generation(), 0);
                        battle.dismiss_ending();
                    } else {
                        assert_eq!(battle.phase(), BattleDirectorPhase::GameOverScreen);
                        assert_eq!(session.borrow().combat_generation(), 1);
                        assert!(battle.update(GAME_OVER_SCREEN_DURATION).is_some());
                    }
                }
                assert!(battle.update(0.0).is_some());
                assert_eq!(session.borrow().combat_generation(), 1);
                assert!(battle.bgm_source.borrow().is_none());
                assert!(battle.encounter_source.borrow().is_none());
            }
            assert!(!loader.released_effect_roots.borrow_mut().take("H_190"));
            battle.deactivate();
            drop(field);
            drop(battle);
            assert!(loader.released_effect_roots.borrow_mut().take("H_190"));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 database and H_190.eft; set PAL4_ASSET_ROOT"]
    fn closing_settlement_releases_the_group_before_adventure_return() {
        let loader = battle_entry_fixture_loader(&[], None);
        for (outcome, allow_defeat_continue) in [
            (BattleOutcome::Victory, false),
            (BattleOutcome::Defeat, false),
            (BattleOutcome::Defeat, true),
        ] {
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
                RefCell::new(NoInput),
            ))));
            let battle = Pal4BattleDirector::new(
                loader.clone(),
                ComRc::from_object(DefaultSceneManager::new()),
                input.clone(),
                loader.audio_engine(),
                session.clone(),
                ComRc::from_object(ReturnDirector),
                PendingBattleRequest {
                    config: super::super::BattleConfig::default(),
                    monsters: vec![super::super::EncounterMonster::new(2501, 0)],
                    source_monster_names: vec![],
                    seed: Some(1),
                },
            );
            {
                let mut sim = battle.sim.borrow_mut();
                sim.phase = BattlePhase::Ended(outcome);
                sim.config.allow_defeat_continue = allow_defeat_continue;
                sim.config.auto_fight = true;
            }
            battle.phase.set(BattleDirectorPhase::Ending);
            let pres = CombatPresentation::build(
                &battle.sim.borrow(),
                loader.clone(),
                loader.audio_engine(),
            );
            *battle.presentation.borrow_mut() = Some(pres);

            let play = || {
                let mut pres = battle.presentation.borrow_mut();
                let pres = pres.as_mut().unwrap();
                let scene = pres.scene();
                assert!(pres.eft_player.play_script_effect(
                    "H_190",
                    0,
                    Vec3::new_zeros(),
                    &scene,
                    &loader,
                ));
            };
            let returned_root = || loader.released_effect_roots.borrow_mut().take("H_190");
            play();
            assert!(battle.update(0.125).is_none());
            assert!(returned_root(), "settlement still ticks battle EFT");

            if outcome == BattleOutcome::Defeat {
                assert!(battle.update(1.875).is_none());
                assert_eq!(battle.defeat_banner_elapsed.get(), 0.0);
                assert!(battle.update(0.5).is_none());
                assert_eq!(battle.defeat_banner_elapsed.get(), 0.5);
                assert_eq!(battle.phase(), BattleDirectorPhase::Ending);
                assert!(!battle.dismiss_ending());
                input.borrow().tap(Key::Space);
                assert!(battle.update(1.375).is_none());
                input.borrow().end_frame();
                assert_eq!(battle.phase(), BattleDirectorPhase::Ending);
                assert!(!battle.dismiss_ending());
                play();
                assert_eq!(session.borrow().combat_generation(), 0);
                let next = battle.update(0.125);
                assert!(returned_root(), "defeat expiry releases battle EFT");
                if allow_defeat_continue {
                    assert!(next.is_some());
                } else {
                    assert!(next.is_none());
                    assert_eq!(battle.phase(), BattleDirectorPhase::GameOverScreen);
                    assert_eq!(battle.game_over_timer.get(), GAME_OVER_SCREEN_DURATION);
                    assert!(battle.presentation.borrow().is_none());
                    assert_eq!(session.borrow().combat_generation(), 1);
                    assert_eq!(session.borrow().last_battle_outcome(), Some(outcome));
                    assert!(!battle.dismiss_ending());
                    input.borrow().tap(Key::Space);
                    assert!(battle.update(4.875).is_none());
                    input.borrow().end_frame();
                    assert_eq!(battle.phase(), BattleDirectorPhase::GameOverScreen);
                    assert!(!session.borrow().has_pending_game_over_title());
                    assert!(battle.update(0.125).is_some());
                    assert!(session.borrow().has_pending_game_over_title());
                }
            } else {
                play();
                assert!(battle.dismiss_ending());
                assert!(!returned_root(), "dismissal does not release the group");
                assert_eq!(session.borrow().combat_generation(), 0);
                assert!(battle.update(0.1).is_some());
                assert!(returned_root(), "the close frame releases the battle group");
            }
            assert_eq!(session.borrow().combat_generation(), 1);
            assert!(battle.presentation.borrow().is_none());
            assert!(battle.update(0.1).is_some());
            assert_eq!(session.borrow().combat_generation(), 1);
            battle.deactivate();
            assert!(
                !returned_root(),
                "deactivation must not return the same root twice"
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 database and audio; set PAL4_ASSET_ROOT"]
    fn combat_streams_and_cues_use_independent_audio_buses() {
        use crate::openpal4::object_blend::tests::Factory;
        use radiance::audio::SoftwareAudioEngine;

        let assets = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let input = Rc::new(RefCell::new(NoInput));
        let loader = AssetLoader::new(
            Rc::new(Factory::default()),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&assets, None),
        );
        let mix = loader.audio_mix();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session.borrow().add_staged_combat_monster(2501, 0);
        session.borrow().config_staged_combat_bgm("P10.mp3".into());
        assert!(session.borrow().start_staged_combat("M01".into()));
        let request = session.borrow().take_pending_battle().unwrap();
        let battle = Pal4BattleDirector::new(
            loader,
            ComRc::from_object(DefaultSceneManager::new()),
            input,
            audio.clone(),
            session,
            ComRc::from_object(ReturnDirector),
            request,
        );
        let audible = || {
            (0..8).any(|_| {
                audio.update(0.);
                let mut samples = [0.; 2048];
                audio.mixer().render_stereo_f32(&mut samples);
                samples.iter().any(|sample| sample.abs() > 0.00001)
            })
        };

        mix.set_music_muted(true);
        battle.start_bgm();
        assert!(!audible());
        mix.set_music_muted(false);
        assert!(audible());

        mix.set_music_muted(true);
        battle.play_ending_music(BattleOutcome::Victory);
        assert!(!audible());
        mix.set_music_muted(false);
        assert!(audible());
        assert!(battle.bgm_fade_tail.borrow().is_some());
        battle.bgm_source.borrow_mut().take().unwrap().stop();
        battle.tick_bgm(0.5);
        assert!(
            audible(),
            "the outgoing battle track still plays during the fade"
        );
        battle.tick_bgm(0.5);
        assert!(battle.bgm_fade_tail.borrow().is_none());
        assert!(!audible());
        battle.stop_bgm();

        mix.set_music_muted(true);
        assert!(mix.set_sound(0.));
        battle.play_encounter_sfx();
        assert!(!audible());
        assert!(mix.set_sound(1.));
        assert!(audible());
        battle.encounter_source.borrow_mut().take().unwrap().stop();

        battle.enter_battle();
        battle.encounter_source.borrow_mut().take().unwrap().stop();
        let check_confirm = |volume, expected| {
            assert!(mix.set_sound(volume));
            battle
                .presentation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .play_ui_confirm_sfx();
            assert_eq!(audible(), expected);
        };
        check_confirm(0., false);
        check_confirm(1., true);
        battle.release_battle_resources();
        battle.stop_bgm();
    }

    #[test]
    #[ignore = "requires original PAL4 database and music; set PAL4_ASSET_ROOT"]
    fn combat_bgm_uses_only_explicit_or_authored_selection() {
        use crate::scripting::angelscript::ScriptModule;
        use radiance::audio::SoftwareAudioEngine;

        let assets = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let music_module = packfs::init_virtual_fs(&assets, None)
            .read_to_end("/gamedata/script/Music.csb")
            .unwrap();
        let module = ScriptModule::read_from_buffer(&music_module).unwrap();
        let track = resolve_area_combat_bgm_from_module(
            Rc::new(RefCell::new(module)),
            "M01",
            "1",
            Rc::new(crate::openpal4::random::Pal4CrtRandom::new()),
        )
        .unwrap();
        let authored = format!(
            "{}.smp",
            crate::openpal4::vm_context::normalize_track_name(&track)
        );
        let loader = battle_entry_fixture_loader(&["p10.smp", &authored], Some(music_module));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let input = Rc::new(RefCell::new(NoInput));
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        for (field, configured, should_play) in [
            ("M01", "no-such-track", false),
            ("M01", "P10.MP3", true),
            ("M01", "", true),
            ("NO_SUCH_FIELD", "", false),
        ] {
            session
                .borrow_mut()
                .state_mut()
                .set_scene(field.into(), "1".into());
            let state = session.borrow();
            state.add_staged_combat_monster(2501, 0);
            state.config_staged_combat_bgm(configured.into());
            assert!(state.start_staged_combat("M01".into()));
            let request = state.take_pending_battle().unwrap();
            drop(state);
            let battle = Pal4BattleDirector::new(
                loader.clone(),
                ComRc::from_object(DefaultSceneManager::new()),
                input.clone(),
                audio.clone(),
                session.clone(),
                ComRc::from_object(ReturnDirector),
                request,
            );
            battle.start_bgm();
            assert_eq!(
                battle.bgm_source.borrow().is_some(),
                should_play,
                "{configured}"
            );
        }
    }

    #[test]
    fn resolves_area_combat_bgm_from_music_csb() {
        let music_path = std::path::PathBuf::from(
            std::env::var("HOME").unwrap_or_else(|_| "/Users/dontpanic".into()),
        )
        .join("data/PAL4/gamedata/script/Music.csb");
        let Ok(bytes) = std::fs::read(&music_path) else {
            return;
        };
        let module = Rc::new(RefCell::new(
            crate::scripting::angelscript::ScriptModule::read_from_buffer(&bytes)
                .expect("Music.csb should parse"),
        ));
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        let m01 = resolve_area_combat_bgm_from_module(module.clone(), "M01", "", random.clone());
        assert!(
            m01.as_deref().is_some_and(|s| !s.is_empty()),
            "M01_COMBAT_MUSIC should resolve a combat BGM track, got {:?}",
            m01
        );
        let m04 = resolve_area_combat_bgm_from_module(module.clone(), "M04", "", random.clone());
        assert!(
            m04.as_deref().is_some_and(|s| !s.is_empty()),
            "M04_COMBAT_MUSIC should resolve a combat BGM track, got {:?}",
            m04
        );
        assert_eq!(
            resolve_area_combat_bgm_from_module(module, "NONEXISTENT_SCENE", "", random),
            None
        );
    }
}
