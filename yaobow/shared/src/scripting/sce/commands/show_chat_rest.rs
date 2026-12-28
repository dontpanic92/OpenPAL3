use std::collections::HashMap;

use crate::scripting::sce::{
    SceCommand, SceState,
    fade::{FadeController, FadeKind, FadeWait},
    vm::ScriptInstanceId,
};
use crate::{
    GameType,
    openpal3::{
        G_STORY,
        encampment::language_entry,
        states::persistent_state::PersistentState,
        ui::inn::{InnAction, InnUiState, InnView},
    },
};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandShowChatRest {
    config_file: String,
    enough_money_proc: u32,
    not_enough_money_proc: u32,
    after_rest_proc: u32,
}

impl SceCommand for SceCommandShowChatRest {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let assets = state.asset_mgr();
        let result = ChatRestConfig::load(assets.vfs(), &self.config_file).and_then(|config| {
            let language = config.load_language(assets.vfs())?;
            let mut rest = ChatRestState::new(
                config,
                self.enough_money_proc,
                self.not_enough_money_proc,
                self.after_rest_proc,
                language.price,
            );
            rest.labels = language.choices;
            Ok(rest)
        });
        match result {
            Ok(rest) => state.start_chat_rest(rest),
            Err(error) => log::warn!(
                "Cannot load PAL3 ShowChatRest {}: {error:#}",
                self.config_file
            ),
        }
        true
    }
}

impl SceCommandShowChatRest {
    pub fn new(
        config_file: String,
        enough_money_proc: u32,
        not_enough_money_proc: u32,
        after_rest_proc: u32,
    ) -> Self {
        Self {
            config_file,
            enough_money_proc,
            not_enough_money_proc,
            after_rest_proc,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChatRestConfig {
    chat_proc: u32,
    price: i32,
    rest: String,
}

impl ChatRestConfig {
    fn parse(text: &str) -> Self {
        let mut fields = HashMap::new();
        let mut section = false;
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if line.eq_ignore_ascii_case("end") {
                section = false;
                continue;
            }
            if let Some((key, value)) = line.split_once(',') {
                if key.eq_ignore_ascii_case("begin") {
                    section = value.trim().eq_ignore_ascii_case("sec1");
                }
                continue;
            }
            if !section || !line.contains('$') {
                continue;
            }
            let Some((key, value)) = line.split_once('$') else {
                continue;
            };
            let Some((value, _)) = value.rsplit_once('&') else {
                continue;
            };
            fields.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
        let value = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
        Self {
            chat_proc: value("m_id").parse::<u16>().unwrap_or(0).into(),
            price: value("m_restprice").parse().unwrap_or(0),
            rest: value("m_rest").replace("\\n", "\n"),
        }
    }

    fn load(vfs: &mini_fs::MiniFs, path: &str) -> anyhow::Result<Self> {
        let path = path.replace('\\', "/");
        anyhow::ensure!(
            !path.is_empty()
                && !path
                    .split('/')
                    .any(|part| part == ".." || part.contains(':')),
            "invalid rest config path"
        );
        let path = format!("/basedata/basedata/{}", path.trim_start_matches('/'));
        let text = vfs
            .read_to_end_from_gbk(path)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Self::parse(&text))
    }

    fn load_language(&self, vfs: &mini_fs::MiniFs) -> anyhow::Result<InnLanguage> {
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let entry = |key| {
            language_entry(&language, key).ok_or_else(|| anyhow::anyhow!("Missing inn text {key}"))
        };
        Ok(InnLanguage {
            price: format!("{}{}{}", entry("Lang346")?, self.price, entry("Lang347")?),
            choices: [entry("Lang348")?, entry("Lang349")?, entry("Lang350")?].map(str::to_owned),
        })
    }
}

struct InnLanguage {
    price: String,
    choices: [String; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Choice,
    RestDialogue,
    PriceDelay,
    ConfirmRest,
    Waiting,
    FadingOut,
    BlackHold,
    Revealing,
    AfterRest,
}

const PAL3A_REST_FADE: f32 = 2.5;

pub(crate) enum ChatRestEvent {
    BeginRestDialogue,
    OpenPricePrompt,
    Close,
    Declined,
    Chat(u32),
    ScriptedRest(u32),
    Enough(u32),
    NotEnough(u32),
    ComposeDonate,
    Settle(i32),
    AfterReveal(u32),
}

impl ChatRestEvent {
    pub(crate) fn sound(&self, game: GameType) -> Option<&'static str> {
        match self {
            Self::OpenPricePrompt if game == GameType::PAL3A => Some("wa003"),
            Self::Chat(_) | Self::Declined | Self::Enough(_) | Self::NotEnough(_) => Some("wa001"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ChatRestState {
    config: ChatRestConfig,
    enough: u32,
    not_enough: u32,
    after: u32,
    phase: Phase,
    price_prompt: String,
    labels: [String; 3],
    inn_ui: InnUiState,
    price_opened_at: Option<f64>,
    waiting: Option<ScriptInstanceId>,
    compose_checked: bool,
    elapsed: f32,
    black_since: Option<f64>,
    fade: FadeWait,
}

impl ChatRestState {
    fn new(
        config: ChatRestConfig,
        enough: u32,
        not_enough: u32,
        after: u32,
        price_prompt: String,
    ) -> Self {
        Self {
            config,
            enough,
            not_enough,
            after,
            phase: Phase::Choice,
            price_prompt,
            labels: Default::default(),
            inn_ui: Default::default(),
            price_opened_at: None,
            waiting: None,
            compose_checked: false,
            elapsed: 0.,
            black_since: None,
            fade: FadeWait::new(FadeKind::BlackOut),
        }
    }

    pub(crate) fn wait_for_enough(&mut self, instance: ScriptInstanceId) {
        self.waiting = Some(instance);
    }

    pub(crate) fn wait_for_after_rest(&mut self, instance: ScriptInstanceId) {
        self.waiting = Some(instance);
        self.phase = Phase::AfterRest;
    }

    pub(crate) fn start_reveal(&mut self, fades: &mut FadeController) {
        self.phase = Phase::Revealing;
        self.fade = FadeWait::new(FadeKind::BlackIn);
        self.fade.poll(fades);
    }

    fn request_rest(&mut self, game: GameType, state: &PersistentState) -> ChatRestEvent {
        if game == GameType::PAL3A
            && state.get_global(G_STORY) == Some(140300)
            && state
                .scene_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("Q10"))
            && state
                .sub_scene_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("N02"))
        {
            return ChatRestEvent::ScriptedRest(2007);
        }
        self.phase = Phase::RestDialogue;
        ChatRestEvent::BeginRestDialogue
    }

    pub(crate) fn rest_dialogue(&self) -> Option<&str> {
        (self.phase == Phase::RestDialogue).then_some(&self.config.rest)
    }

    pub(crate) fn advance_rest_dialogue(
        &mut self,
        ui: &Ui,
        pad_confirm: bool,
        advance_page: impl FnOnce() -> bool,
    ) {
        let left = imgui::MouseButton::Left;
        let advance = pad_confirm
            || ui.is_mouse_clicked(left)
            || ui.is_key_pressed_no_repeat(imgui::Key::Space);
        if advance && !advance_page() {
            self.phase = Phase::PriceDelay;
        }
    }

    fn update_price_guard(&mut self, now: f64) -> Option<ChatRestEvent> {
        let Some(opened_at) = self.price_opened_at else {
            self.price_opened_at = Some(now);
            return Some(ChatRestEvent::OpenPricePrompt);
        };
        // The retail dialog arms on the first update strictly past 600 ms.
        if now > opened_at + 0.6 {
            self.phase = Phase::ConfirmRest;
        }
        None
    }

    fn confirm_rest(&mut self, accepted: bool, money: i32) -> ChatRestEvent {
        if !accepted {
            ChatRestEvent::Declined
        } else if money < self.config.price {
            ChatRestEvent::NotEnough(self.not_enough)
        } else {
            self.phase = Phase::Waiting;
            ChatRestEvent::Enough(self.enough)
        }
    }

    pub(crate) fn transitioning(&self) -> bool {
        matches!(
            self.phase,
            Phase::FadingOut | Phase::BlackHold | Phase::Revealing
        )
    }

    pub(crate) fn pal3a_curtain(&self) -> Option<f32> {
        match self.phase {
            Phase::FadingOut => {
                let alpha = (f64::from(self.elapsed) / f64::from(PAL3A_REST_FADE) * 255.) as u8;
                Some(f32::from(alpha) / 255.)
            }
            Phase::BlackHold => Some(1.),
            _ => None,
        }
    }

    pub(crate) fn render(
        &mut self,
        paint: impl FnOnce(InnView<'_>, &mut InnUiState) -> Option<InnAction>,
    ) -> Option<InnAction> {
        let view = match self.phase {
            Phase::Choice => InnView::Choice(&self.labels),
            Phase::PriceDelay | Phase::ConfirmRest => InnView::Price {
                text: &self.price_prompt,
                ready: self.phase == Phase::ConfirmRest,
            },
            _ => return None,
        };
        paint(view, &mut self.inn_ui)
    }

    pub(crate) fn advance_panel(
        &mut self,
        ui: &Ui,
        game: GameType,
        state: &PersistentState,
        action: Option<InnAction>,
    ) -> Option<ChatRestEvent> {
        match self.phase {
            Phase::Choice => match action {
                Some(InnAction::Chat) => Some(ChatRestEvent::Chat(self.config.chat_proc)),
                Some(InnAction::Rest) => Some(self.request_rest(game, state)),
                Some(InnAction::Leave) => Some(ChatRestEvent::Close),
                _ => None,
            },
            Phase::PriceDelay => self.update_price_guard(ui.time()),
            Phase::ConfirmRest => match action {
                Some(InnAction::Answer(accepted)) => {
                    Some(self.confirm_rest(accepted, state.money()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn advance_transition(
        &mut self,
        delta: f32,
        now: f64,
        fast_forward: bool,
        game: GameType,
        state: &PersistentState,
        fades: &mut FadeController,
        alive: impl FnOnce(ScriptInstanceId) -> bool,
    ) -> Option<ChatRestEvent> {
        if matches!(self.phase, Phase::Waiting | Phase::AfterRest) {
            let id = self.waiting?;
            if alive(id) {
                return None;
            }
            self.waiting = None;
            if self.phase == Phase::AfterRest {
                return Some(ChatRestEvent::Close);
            }
            self.phase = Phase::FadingOut;
        }
        let pal3a = game == GameType::PAL3A;
        if pal3a
            && matches!(self.phase, Phase::FadingOut | Phase::BlackHold)
            && !self.compose_checked
        {
            // Retail tests the already displayed alpha before advancing the fade.
            if fast_forward || self.elapsed >= PAL3A_REST_FADE * 0.5 {
                self.compose_checked = true;
                if crate::openpal3::compose_donate::Session::eligible(state) {
                    return Some(ChatRestEvent::ComposeDonate);
                }
            }
        }
        if self.phase == Phase::FadingOut {
            let black = if pal3a {
                if delta.is_finite() {
                    self.elapsed = (self.elapsed + delta.max(0.)).min(PAL3A_REST_FADE);
                }
                fast_forward || self.elapsed >= PAL3A_REST_FADE
            } else {
                self.fade.poll(fades)
            };
            if black {
                self.phase = Phase::BlackHold;
                self.black_since = Some(now);
            }
        }
        match self.phase {
            Phase::BlackHold => (fast_forward
                || self.black_since.is_some_and(|start| now > start + 1.))
            .then_some(ChatRestEvent::Settle(self.config.price)),
            Phase::Revealing if self.fade.poll(fades) => {
                Some(ChatRestEvent::AfterReveal(self.after))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::{sce_loader::sce_load_from_file, stats::test_data};

    fn price_keyboard_action(ui: &imgui::Ui, game: GameType) -> Option<InnAction> {
        crate::openpal3::ui::Pal3StatusRenderer::inn_keyboard(ui)
            .price_answer(game)
            .map(InnAction::Answer)
    }

    #[test]
    fn pal3a_pauses_at_the_displayed_alpha_and_resumes_through_the_shared_reveal() {
        use crate::openpal3::compose_donate::Session;

        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.party_mut().set_in_team(1, true);
        state.set_global(G_STORY, 60099);
        assert!(!Session::eligible(&state));
        state.set_global(G_STORY, 60100);
        assert!(Session::eligible(&state));
        let mut rest = accepted_rest();
        let mut fades = FadeController::default();
        let tick = |rest: &mut ChatRestState, fades: &mut FadeController, dt, now| {
            rest.advance_transition(dt, now, false, GameType::PAL3A, &state, fades, |_| false)
        };
        assert!(tick(&mut rest, &mut fades, 1., 1.).is_none());
        assert_eq!(rest.pal3a_curtain(), Some(102. / 255.));
        assert!(tick(&mut rest, &mut fades, 0.5, 1.5).is_none());
        assert_eq!(rest.pal3a_curtain(), Some(153. / 255.));
        assert!(matches!(
            tick(&mut rest, &mut fades, 0.5, 2.),
            Some(ChatRestEvent::ComposeDonate)
        ));
        assert_eq!(rest.pal3a_curtain(), Some(153. / 255.));
        assert!(!fades.has_pending_effects());
        assert!(tick(&mut rest, &mut fades, 1., 6.).is_none());
        assert_eq!(rest.pal3a_curtain(), Some(1.));
        assert!(tick(&mut rest, &mut fades, 0.1, 7.).is_none());
        assert!(matches!(
            tick(&mut rest, &mut fades, 0.01, 7.001),
            Some(ChatRestEvent::Settle(50))
        ));
        rest.start_reveal(&mut fades);
        assert_eq!(rest.pal3a_curtain(), None);
        assert_eq!(fades.frame(Some(0.25), true, false), Some(1.));
        assert_eq!(fades.frame(Some(2.5), true, false), Some(0.));
        assert!(tick(&mut rest, &mut fades, 0., 10.).is_none());
        fades.frame(Some(0.001), true, false);
        assert!(matches!(
            tick(&mut rest, &mut fades, 0., 10.001),
            Some(ChatRestEvent::AfterReveal(12))
        ));

        rest.wait_for_after_rest(ScriptInstanceId(2));
        assert!(
            rest.advance_transition(1., 11., false, GameType::PAL3A, &state, &mut fades, |id| {
                assert_eq!(id, ScriptInstanceId(2));
                true
            })
            .is_none()
        );
        assert!(matches!(
            tick(&mut rest, &mut fades, 0., 11.1),
            Some(ChatRestEvent::Close)
        ));

        state.party_mut().set_in_team(1, false);
        assert!(!Session::eligible(&state));
        let mut rest = accepted_rest();
        assert!(matches!(
            rest.advance_transition(0., 0., true, GameType::PAL3A, &state, &mut fades, |_| false),
            Some(ChatRestEvent::Settle(50))
        ));
        rest.start_reveal(&mut fades);
        fades.frame(Some(0.), true, true);
        assert!(matches!(
            rest.advance_transition(0., 0., true, GameType::PAL3A, &state, &mut fades, |_| false),
            Some(ChatRestEvent::AfterReveal(12))
        ));

        let mut pal3 = PersistentState::new(GameType::PAL3.app_name().into());
        pal3.party_mut().set_in_team(1, true);
        pal3.set_global(G_STORY, 60100);
        assert!(!Session::eligible(&pal3));
    }

    fn accepted_rest() -> ChatRestState {
        let mut rest = ChatRestState::new(
            ChatRestConfig {
                price: 50,
                ..Default::default()
            },
            10,
            11,
            12,
            String::new(),
        );
        assert!(matches!(
            rest.confirm_rest(true, 50),
            ChatRestEvent::Enough(10)
        ));
        rest.wait_for_enough(ScriptInstanceId(1));
        rest
    }

    #[test]
    fn pal3a_still_checks_compose_when_one_frame_reaches_full_black() {
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.party_mut().set_in_team(1, true);
        state.set_global(G_STORY, 60100);
        let mut rest = accepted_rest();
        let mut fades = FadeController::default();
        let mut tick = |dt, now| {
            rest.advance_transition(dt, now, false, GameType::PAL3A, &state, &mut fades, |_| {
                false
            })
        };
        assert!(tick(3., 3.).is_none());
        assert!(matches!(tick(0.1, 4.1), Some(ChatRestEvent::ComposeDonate)));
        assert!(matches!(tick(0.1, 6.), Some(ChatRestEvent::Settle(50))));
    }

    #[test]
    fn pal3_waits_for_enough_script_then_two_native_fades_and_black_hold() {
        let state = PersistentState::new(GameType::PAL3.app_name().into());
        let mut rest = accepted_rest();
        let mut fades = FadeController::default();
        let tick = |rest: &mut ChatRestState, fades: &mut FadeController, now, active| {
            rest.advance_transition(0., now, false, GameType::PAL3, &state, fades, |id| {
                assert_eq!(id, ScriptInstanceId(1));
                active
            })
        };
        assert!(tick(&mut rest, &mut fades, 0., true).is_none());
        assert_eq!(fades.frame(Some(1.), true, false), None);
        assert!(tick(&mut rest, &mut fades, 1., false).is_none());
        assert_eq!(fades.frame(Some(1.25), true, false), Some(0.5));
        assert_eq!(fades.frame(Some(1.25), true, false), Some(1.));
        assert!(tick(&mut rest, &mut fades, 3.5, false).is_none());
        assert_eq!(rest.phase, Phase::FadingOut);
        fades.frame(Some(0.001), true, false);
        assert!(tick(&mut rest, &mut fades, 4., false).is_none());
        assert_eq!(rest.phase, Phase::BlackHold);
        assert!(tick(&mut rest, &mut fades, 5., false).is_none());
        assert!(matches!(
            tick(&mut rest, &mut fades, 5.001, false),
            Some(ChatRestEvent::Settle(50))
        ));
        rest.start_reveal(&mut fades);
        assert_eq!(fades.frame(Some(0.25), true, false), Some(1.));
        assert_eq!(fades.frame(Some(1.25), true, false), Some(0.5));
        assert!(tick(&mut rest, &mut fades, 6.5, false).is_none());
        fades.frame(Some(1.251), true, false);
        assert!(matches!(
            tick(&mut rest, &mut fades, 8., false),
            Some(ChatRestEvent::AfterReveal(12))
        ));
    }

    #[test]
    fn rest_config_parses_native_fields_and_invalid_price_defaults_to_zero() {
        let config = ChatRestConfig::parse(
            "Begin,sec1\nM_ID $5032&\nM_Name $客栈&\nM_RestPrice $invalid&\nM_Rest $hello\\nworld&\nend",
        );
        assert_eq!(config.chat_proc, 5032);
        assert_eq!(config.price, 0);
        assert_eq!(config.rest, "hello\nworld");
    }

    #[test]
    fn rest_requires_confirmation_and_enough_money_without_charging_on_admission() {
        use crate::openpal3::states::stats::Resource;
        let mut persistent = PersistentState::new(GameType::PAL3.config_key().into());
        let data = test_data();
        persistent.add_money(49 - persistent.money());
        persistent.set_global(G_STORY, 11101);
        for resource in [Resource::Hp, Resource::Mp, Resource::Qi] {
            persistent.stats_mut().set_resource(0, resource, 1, &data);
        }
        let resources = persistent.stats().character(0).unwrap().current();
        let config = ChatRestConfig {
            chat_proc: 8,
            price: 50,
            rest: String::new(),
        };
        let mut state = ChatRestState::new(config, 10, 11, 12, "50".into());
        assert!(matches!(
            state.request_rest(GameType::PAL3, &persistent),
            ChatRestEvent::BeginRestDialogue
        ));
        assert_eq!(state.phase, Phase::RestDialogue);
        state.phase = Phase::PriceDelay;
        assert!(matches!(
            state.update_price_guard(0.),
            Some(ChatRestEvent::OpenPricePrompt)
        ));
        assert!(state.update_price_guard(0.6).is_none());
        assert_eq!(state.phase, Phase::PriceDelay);
        assert!(state.update_price_guard(0.601).is_none());
        assert_eq!(state.phase, Phase::ConfirmRest);
        assert!(matches!(
            state.confirm_rest(false, persistent.money()),
            ChatRestEvent::Declined
        ));
        assert_eq!(state.phase, Phase::ConfirmRest);
        let mut fades = FadeController::default();
        let tick = |state: &mut ChatRestState,
                    fades: &mut FadeController,
                    persistent: &PersistentState| {
            state.advance_transition(3., 3., true, GameType::PAL3, persistent, fades, |_| {
                panic!("No script handle was registered")
            })
        };
        assert!(tick(&mut state, &mut fades, &persistent).is_none());
        assert!(matches!(
            state.confirm_rest(true, persistent.money()),
            ChatRestEvent::NotEnough(11)
        ));
        assert_eq!(state.phase, Phase::ConfirmRest);
        assert!(tick(&mut state, &mut fades, &persistent).is_none());
        assert_eq!(persistent.money(), 49);
        assert_eq!(persistent.get_global(G_STORY), Some(11101));
        assert_eq!(
            persistent.stats().character(0).unwrap().current(),
            resources
        );

        persistent.add_money(1);
        assert!(matches!(
            state.confirm_rest(true, persistent.money()),
            ChatRestEvent::Enough(10)
        ));
        assert_eq!(state.phase, Phase::Waiting);
        assert!(tick(&mut state, &mut fades, &persistent).is_none());
        assert!(!fades.has_pending_effects());
        assert_eq!(persistent.money(), 50);
    }

    #[test]
    fn pal3_rest_intro_and_price_consume_separate_input_edges() {
        use imgui::Key;

        let game = GameType::PAL3;
        let mut persistent = PersistentState::new(game.config_key().into());
        persistent.add_money(50 - persistent.money());
        let mut rest = ChatRestState::new(
            ChatRestConfig {
                chat_proc: 0,
                price: 50,
                rest: "Innkeeper".into(),
            },
            10,
            11,
            12,
            "Price 50".into(),
        );
        assert!(matches!(
            rest.request_rest(game, &persistent),
            ChatRestEvent::BeginRestDialogue
        ));

        let mut imgui = crate::test_imgui::context();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.io_mut().delta_time = 0.25;
        imgui.fonts().build_rgba32_texture();

        let mut pages = 0;
        for (key, down, expected_pages) in [
            (Key::Enter, true, 0),
            (Key::Enter, false, 0),
            (Key::Space, true, 1),
            (Key::Space, false, 1),
        ] {
            imgui.io_mut().add_key_event(key, down);
            rest.advance_rest_dialogue(imgui.frame(), false, || {
                pages += 1;
                pages == 1
            });
            imgui.render();
            assert_eq!(pages, expected_pages);
        }
        imgui
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, true);
        rest.advance_rest_dialogue(imgui.frame(), true, || {
            pages += 1;
            false
        });
        imgui.render();
        assert_eq!(pages, 2);
        assert_eq!(rest.phase, Phase::PriceDelay);
        imgui
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, false);

        for (frame, key) in [
            None,
            Some((Key::Escape, true)),
            Some((Key::Escape, false)),
            Some((Key::Enter, true)), // The arming update still consumes no answer.
            None,                     // Held Enter is not a new answer.
            Some((Key::Enter, false)),
            Some((Key::Space, true)), // Space advances dialogue, but cannot select Yes.
            Some((Key::Space, false)),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some((key, down)) = key {
                imgui.io_mut().add_key_event(key, down);
            }
            let ui = imgui.frame();
            let action = price_keyboard_action(ui, game);
            let event = rest.advance_panel(ui, game, &persistent, action);
            if frame == 0 {
                let event = event.unwrap();
                assert!(matches!(event, ChatRestEvent::OpenPricePrompt));
                assert_eq!(event.sound(game), None);
            } else {
                assert!(event.is_none());
            }
            imgui.render();
        }
        assert_eq!(rest.phase, Phase::ConfirmRest);
        imgui.io_mut().add_key_event(Key::Enter, true);
        let ui = imgui.frame();
        let action = price_keyboard_action(ui, game);
        assert!(matches!(
            rest.advance_panel(ui, game, &persistent, action),
            Some(ChatRestEvent::Enough(10))
        ));
        imgui.render();
        assert_eq!(persistent.money(), 50);
        assert!(
            rest.advance_panel(imgui.frame(), game, &persistent, None)
                .is_none()
        );
        imgui.render();
    }

    #[test]
    fn pal3a_rest_plays_one_open_cue_and_requires_a_fresh_price_answer() {
        use imgui::Key;

        let game = GameType::PAL3A;
        let persistent = PersistentState::new(game.config_key().into());
        let mut rest = ChatRestState::new(
            ChatRestConfig {
                chat_proc: 0,
                price: persistent.money(),
                rest: "Innkeeper".into(),
            },
            10,
            11,
            12,
            "Price".into(),
        );
        assert!(matches!(
            rest.request_rest(game, &persistent),
            ChatRestEvent::BeginRestDialogue
        ));
        let mut imgui = crate::test_imgui::context();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.io_mut().delta_time = 0.25;
        imgui.fonts().build_rgba32_texture();

        imgui.io_mut().add_key_event(Key::Space, true);
        rest.advance_rest_dialogue(imgui.frame(), false, || false);
        imgui.render();
        assert_eq!(rest.phase, Phase::PriceDelay);
        let mut advance = |rest: &mut ChatRestState, key| {
            if let Some((key, down)) = key {
                imgui.io_mut().add_key_event(key, down);
            }
            let ui = imgui.frame();
            let action = price_keyboard_action(ui, game);
            let event = rest.advance_panel(ui, game, &persistent, action);
            imgui.render();
            event
        };
        let opened = advance(&mut rest, None).unwrap();
        assert!(matches!(opened, ChatRestEvent::OpenPricePrompt));
        assert_eq!(opened.sound(game), Some("wa003"));
        for _ in 0..4 {
            assert!(advance(&mut rest, None).is_none());
        }
        assert_eq!(rest.phase, Phase::ConfirmRest);
        assert!(advance(&mut rest, Some((Key::Space, false))).is_none());
        let decline = advance(&mut rest.clone(), Some((Key::Escape, true))).unwrap();
        assert!(matches!(decline, ChatRestEvent::Declined));
        assert_eq!(decline.sound(game), Some("wa001"));

        let answer = advance(&mut rest, Some((Key::Space, true))).unwrap();
        assert!(matches!(answer, ChatRestEvent::Enough(10)));
        assert_eq!(answer.sound(game), Some("wa001"));
        assert!(advance(&mut rest, None).is_none());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_q09_rest_uses_authored_price_and_continuations() {
        const CONFIG: &str = "DealScript\\rest\\q09rest.txt";
        for (variable, sce_path, chat, [enough, not_enough, after]) in [
            (
                "PAL3_ASSET_PATH",
                "/scene/Q09/Q09.sce",
                1408,
                [1409u32, 1410, 1411],
            ),
            (
                "PAL3A_ASSET_PATH",
                "/scene/sce/Sce/q09.sce",
                4018,
                [5032, 5033, 5034],
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let config = ChatRestConfig::load(&vfs, CONFIG).unwrap();
            assert_eq!(config.chat_proc, chat);
            assert_eq!(config.price, 50);
            assert!(config.rest.contains('\n'));

            let sce = sce_load_from_file(&vfs, sce_path);
            let mut opcode = vec![119, 0, 0, 0];
            for proc in [after, not_enough, enough] {
                assert!(!sce.procs[&proc].inst.is_empty());
                opcode.extend(proc.to_le_bytes());
            }
            opcode.extend((CONFIG.len() as u16 + 1).to_le_bytes());
            opcode.extend(CONFIG.bytes());
            opcode.push(0);
            assert!(
                sce.procs
                    .values()
                    .any(|proc| proc.inst.windows(opcode.len()).any(|bytes| bytes == opcode))
            );

            let game = if variable == "PAL3A_ASSET_PATH" {
                GameType::PAL3A
            } else {
                GameType::PAL3
            };
            let persistent = PersistentState::new(game.config_key().into());
            let language = config.load_language(&vfs).unwrap();
            assert_eq!(
                language
                    .choices
                    .each_ref()
                    .map(|label| label.replace(' ', "")),
                ["聊天", "住宿", "退出"]
            );
            let price_prompt = language.price;
            let mut rest = ChatRestState::new(config, enough, not_enough, after, price_prompt);
            assert!(matches!(
                rest.request_rest(game, &persistent),
                ChatRestEvent::BeginRestDialogue
            ));
            assert_eq!(rest.rest_dialogue(), Some(rest.config.rest.as_str()));
            assert_eq!(rest.price_prompt, "住宿共需50文钱");
            rest.phase = Phase::PriceDelay;
            assert!(matches!(
                rest.update_price_guard(0.),
                Some(ChatRestEvent::OpenPricePrompt)
            ));
            assert!(rest.update_price_guard(0.601).is_none());
            assert_eq!(rest.phase, Phase::ConfirmRest);
            assert!(
                matches!(rest.confirm_rest(true, 50), ChatRestEvent::Enough(id) if id == enough)
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_q09_chat_uses_scene_story_and_a_shipped_click_cue() {
        for (variable, sce_path, chat, first_story_threshold) in [
            ("PAL3_ASSET_PATH", "/scene/Q09/Q09.sce", 1408, 70100i32),
            ("PAL3A_ASSET_PATH", "/scene/sce/Sce/q09.sce", 4018, 101500),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let config = ChatRestConfig::load(&vfs, "DealScript\\rest\\q09rest.txt").unwrap();
            assert_eq!(config.chat_proc, chat);
            let sce = sce_load_from_file(&vfs, sce_path);
            let body = &sce.procs[&chat].inst;
            let comparison = [
                &[10, 0, 1, 0][..],
                &first_story_threshold.to_le_bytes(),
                &G_STORY.to_le_bytes(),
            ]
            .concat();
            assert!(
                body.windows(comparison.len())
                    .any(|bytes| bytes == comparison)
            );
            assert!(body.windows(4).any(|bytes| bytes == [62, 0, 0, 0]));

            let cue = vfs.read_to_end("/snd/wa001.wav").unwrap();
            assert_eq!((&cue[..4], &cue[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_story_scripts_observe_inn_settlement_values() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let scs = vfs.read_to_end("/basedata/basedata/init.scs").unwrap();
        assert!(scs[7..].starts_with(b"g_story\0"));
        let data = test_data();
        for (scene, setter, reader, before, after) in [
            ("Q01", 1009, 398, 11101i32, 11200i32),
            ("Q13", 117, 1002, 120301i32, 120302i32),
        ] {
            let sce = sce_load_from_file(&vfs, format!("/scene/{scene}/{scene}.sce"));
            let command = |opcode, value: i32| {
                [
                    vec![opcode, 0, 1, 0],
                    value.to_le_bytes().to_vec(),
                    G_STORY.to_le_bytes().to_vec(),
                ]
                .concat()
            };
            let write = command(13, before);
            assert!(
                sce.procs[&setter]
                    .inst
                    .windows(write.len())
                    .any(|bytes| bytes == write)
            );
            let read = command(8, after);
            assert!(
                sce.procs[&reader]
                    .inst
                    .windows(read.len())
                    .any(|bytes| bytes == read)
            );

            let mut persistent = PersistentState::new(GameType::PAL3.config_key().into());
            persistent.set_global(G_STORY, before);
            persistent.settle_inn_rest(&data, 0);
            assert_eq!(persistent.get_global(G_STORY), Some(after));
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_q10_rest_bypasses_the_confirmation_only_at_the_authored_story_gate() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = sce_load_from_file(&vfs, "/scene/sce/Sce/q10.sce");
        assert!(sce.procs[&5031].inst.starts_with(&[119, 0, 0, 0]));
        assert!(sce.procs[&2007].inst[8..].starts_with(&[8, 0, 1, 0, 0x0c, 0x24, 2, 0, 0, 0x80]));
        let config = ChatRestConfig::load(&vfs, "DealScript\\rest\\q10rest.txt").unwrap();
        for (game, scene, block, story, bypass) in [
            (GameType::PAL3A, "q10", "n02", 140300, true),
            (GameType::PAL3A, "Q10", "N02", 140299, false),
            (GameType::PAL3A, "Q10", "N02", 140301, false),
            (GameType::PAL3A, "Q10", "N01", 140300, false),
            (GameType::PAL3A, "Q09", "N02", 140300, false),
            (GameType::PAL3, "Q10", "N02", 140300, false),
        ] {
            let mut persistent = PersistentState::new(game.config_key().into());
            persistent.set_scene_name(scene.into(), block.into());
            persistent.set_global(G_STORY, story);
            persistent.add_money(-persistent.money());
            let price_prompt = config.load_language(&vfs).unwrap().price;
            let mut rest = ChatRestState::new(config.clone(), 5032, 5033, 5034, price_prompt);
            let event = rest.request_rest(game, &persistent);
            if bypass {
                assert!(matches!(event, ChatRestEvent::ScriptedRest(2007)));
                assert_eq!(event.sound(game), None);
                assert_eq!(rest.phase, Phase::Choice);
            } else {
                assert!(matches!(event, ChatRestEvent::BeginRestDialogue));
                assert_eq!(rest.phase, Phase::RestDialogue);
            }
            assert_eq!(persistent.money(), 0);
            assert_eq!(persistent.get_global(G_STORY), Some(story));
        }
    }
}
