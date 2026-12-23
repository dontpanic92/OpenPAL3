use std::collections::HashMap;

use crate::scripting::sce::{SceCommand, SceState, vm::ScriptInstanceId};
use crate::{
    GameType,
    openpal3::{G_STORY, encampment::language_entry, states::persistent_state::PersistentState},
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
            let price_prompt = config.load_price_prompt(assets.vfs())?;
            Ok(ChatRestState::new(
                config,
                self.enough_money_proc,
                self.not_enough_money_proc,
                self.after_rest_proc,
                price_prompt,
            ))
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

    fn load_price_prompt(&self, vfs: &mini_fs::MiniFs) -> anyhow::Result<String> {
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let entry = |key| {
            language_entry(&language, key).ok_or_else(|| anyhow::anyhow!("Missing inn text {key}"))
        };
        Ok(format!(
            "{}{}{}",
            entry("Lang346")?,
            self.price,
            entry("Lang347")?
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Choice,
    RestDialogue,
    PriceDelay,
    ConfirmRest,
    Waiting,
    Resting,
    BlackHold,
    Revealing,
}

const PAL3A_REST_FADE: f32 = 2.5;
const PAL3A_REST_BLACK_HOLD: f32 = 1.;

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
    Finish(u32, i32),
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
    price_opened_at: Option<f64>,
    waiting: Option<ScriptInstanceId>,
    compose_checked: bool,
    elapsed: f32,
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
            price_opened_at: None,
            waiting: None,
            compose_checked: false,
            elapsed: 0.,
        }
    }

    pub(crate) fn set_wait(&mut self, waiting: Option<ScriptInstanceId>) {
        self.waiting = waiting;
        if waiting.is_none() {
            self.phase = Phase::Resting;
        }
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

    pub(crate) fn advance_rest_dialogue(&mut self, ui: &Ui, advance_page: impl FnOnce() -> bool) {
        let left = imgui::MouseButton::Left;
        let advance = ui.is_mouse_clicked(left) || ui.is_key_pressed_no_repeat(imgui::Key::Space);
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

    fn finish_rest(&mut self, delta: f32, fast_forward: bool) -> Option<ChatRestEvent> {
        if delta.is_finite() && delta > 0. {
            self.elapsed += delta;
        }
        if fast_forward || self.elapsed > 1. {
            Some(ChatRestEvent::Finish(self.after, self.config.price))
        } else {
            None
        }
    }

    pub(crate) fn pal3a_curtain(&self) -> Option<f32> {
        match self.phase {
            Phase::Resting => Some((self.elapsed / PAL3A_REST_FADE).min(1.)),
            Phase::BlackHold => Some(1.),
            Phase::Revealing => Some((1. - self.elapsed / PAL3A_REST_FADE).max(0.)),
            _ => None,
        }
    }

    pub(crate) fn advance(
        &mut self,
        ui: &Ui,
        delta: f32,
        fast_forward: bool,
        game: GameType,
        state: &PersistentState,
        mut alive: impl FnMut(ScriptInstanceId) -> bool,
    ) -> Option<ChatRestEvent> {
        let delta = if delta.is_finite() { delta.max(0.) } else { 0. };
        match self.phase {
            Phase::Choice | Phase::PriceDelay | Phase::ConfirmRest => {
                let mut event = None;
                let size = ui.io().display_size;
                ui.window("客栈")
                    .position(
                        [
                            ((size[0] - 360.).max(0.)) * 0.5,
                            ((size[1] - 180.).max(0.)) * 0.5,
                        ],
                        imgui::Condition::Always,
                    )
                    .size([360., 180.], imgui::Condition::Always)
                    .build(|| match self.phase {
                        Phase::Choice => {
                            if ui.button("聊天") {
                                event = Some(ChatRestEvent::Chat(self.config.chat_proc));
                            }
                            ui.same_line();
                            if ui.button("住宿") {
                                event = Some(self.request_rest(game, state));
                            }
                            ui.same_line();
                            if ui.button("离开") {
                                event = Some(ChatRestEvent::Close);
                            }
                        }
                        Phase::PriceDelay | Phase::ConfirmRest => {
                            ui.text_wrapped(&self.price_prompt);
                            let ready = self.phase == Phase::ConfirmRest;
                            let _disabled = ui.begin_disabled(!ready);
                            let yes = ui.button("是");
                            ui.same_line();
                            let no = ui.button("否");
                            if !ready {
                                event = self.update_price_guard(ui.time());
                            } else if yes
                                || ui.is_key_pressed_no_repeat(imgui::Key::Enter)
                                || (game == GameType::PAL3A
                                    && ui.is_key_pressed_no_repeat(imgui::Key::Space))
                            {
                                event = Some(self.confirm_rest(true, state.money()));
                            } else if no || ui.is_key_pressed_no_repeat(imgui::Key::Escape) {
                                event = Some(self.confirm_rest(false, state.money()));
                            }
                        }
                        _ => unreachable!(),
                    });
                event
            }
            Phase::RestDialogue => None,
            Phase::Waiting => {
                if self.waiting.is_none_or(|id| !alive(id)) {
                    self.phase = Phase::Resting;
                }
                None
            }
            Phase::Resting if game == GameType::PAL3A => {
                self.elapsed += delta;
                if (fast_forward || self.elapsed >= PAL3A_REST_FADE * 0.5) && !self.compose_checked
                {
                    self.compose_checked = true;
                    if crate::openpal3::compose_donate::Session::eligible(state) {
                        self.elapsed = PAL3A_REST_FADE * 0.5;
                        return Some(ChatRestEvent::ComposeDonate);
                    }
                }
                if fast_forward {
                    self.phase = Phase::Revealing;
                    self.elapsed = 0.;
                    Some(ChatRestEvent::Settle(self.config.price))
                } else {
                    if self.elapsed >= PAL3A_REST_FADE {
                        self.phase = Phase::BlackHold;
                        self.elapsed = 0.;
                    }
                    None
                }
            }
            Phase::Resting => self.finish_rest(delta, fast_forward),
            Phase::BlackHold => {
                self.elapsed += delta;
                if fast_forward || self.elapsed > PAL3A_REST_BLACK_HOLD {
                    self.phase = Phase::Revealing;
                    self.elapsed = 0.;
                    Some(ChatRestEvent::Settle(self.config.price))
                } else {
                    None
                }
            }
            Phase::Revealing => {
                self.elapsed += delta;
                (fast_forward || self.elapsed >= PAL3A_REST_FADE)
                    .then_some(ChatRestEvent::AfterReveal(self.after))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::{sce_loader::sce_load_from_file, stats::test_data};

    #[test]
    fn compose_donate_requires_the_pal3a_rest_gate() {
        use crate::openpal3::compose_donate::Session;

        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.party_mut().set_in_team(1, true);
        state.set_global(G_STORY, 60099);
        assert!(!Session::eligible(&state));
        state.set_global(G_STORY, 60100);
        assert!(Session::eligible(&state));
        let mut rest = ChatRestState::new(ChatRestConfig::default(), 0, 0, 12, String::new());
        rest.set_wait(None);
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.fonts().build_rgba32_texture();
        let ui = imgui.frame();
        assert!(
            rest.advance(ui, 1., false, GameType::PAL3A, &state, |_| false)
                .is_none()
        );
        assert_eq!(rest.pal3a_curtain(), Some(0.4));
        assert!(matches!(
            rest.advance(ui, 0.25, false, GameType::PAL3A, &state, |_| false),
            Some(ChatRestEvent::ComposeDonate)
        ));
        assert_eq!(rest.pal3a_curtain(), Some(0.5));
        assert!(
            rest.advance(ui, 1.25, false, GameType::PAL3A, &state, |_| false)
                .is_none()
        );
        assert_eq!(rest.pal3a_curtain(), Some(1.));
        assert!(
            rest.advance(ui, 1., false, GameType::PAL3A, &state, |_| false)
                .is_none()
        );
        assert!(matches!(
            rest.advance(ui, 0.01, false, GameType::PAL3A, &state, |_| false),
            Some(ChatRestEvent::Settle(0))
        ));
        assert_eq!(rest.pal3a_curtain(), Some(1.));
        assert!(
            rest.advance(ui, 1.25, false, GameType::PAL3A, &state, |_| false)
                .is_none()
        );
        assert_eq!(rest.pal3a_curtain(), Some(0.5));
        assert!(matches!(
            rest.advance(ui, 1.25, false, GameType::PAL3A, &state, |_| false),
            Some(ChatRestEvent::AfterReveal(12))
        ));

        state.party_mut().set_in_team(1, false);
        assert!(!Session::eligible(&state));
        let mut rest = ChatRestState::new(ChatRestConfig::default(), 0, 0, 12, String::new());
        rest.set_wait(None);
        assert!(matches!(
            rest.advance(ui, 0., true, GameType::PAL3A, &state, |_| false),
            Some(ChatRestEvent::Settle(0))
        ));
        assert!(matches!(
            rest.advance(ui, 0., true, GameType::PAL3A, &state, |_| false),
            Some(ChatRestEvent::AfterReveal(12))
        ));

        let mut pal3 = PersistentState::new(GameType::PAL3.app_name().into());
        pal3.party_mut().set_in_team(1, true);
        pal3.set_global(G_STORY, 60100);
        assert!(!Session::eligible(&pal3));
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
    fn rest_requires_confirmation_and_finishes_after_the_native_second() {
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
        assert!(matches!(
            state.confirm_rest(true, persistent.money()),
            ChatRestEvent::NotEnough(11)
        ));
        assert_eq!(state.phase, Phase::ConfirmRest);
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
        state.set_wait(None);
        assert!(state.finish_rest(1., false).is_none());
        assert!(matches!(
            state.finish_rest(0.01, false),
            Some(ChatRestEvent::Finish(12, 50))
        ));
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

        let mut imgui = imgui::Context::create();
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
            rest.advance_rest_dialogue(imgui.frame(), || {
                pages += 1;
                pages == 1
            });
            imgui.render();
            assert_eq!(pages, expected_pages);
        }
        imgui
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, true);
        rest.advance_rest_dialogue(imgui.frame(), || {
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
            let event = rest.advance(imgui.frame(), 0.25, false, game, &persistent, |_| false);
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
        assert!(matches!(
            rest.advance(imgui.frame(), 0.25, false, game, &persistent, |_| false),
            Some(ChatRestEvent::Enough(10))
        ));
        imgui.render();
        assert_eq!(persistent.money(), 50);
        assert!(
            rest.advance(imgui.frame(), 0.25, false, game, &persistent, |_| false)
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
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.io_mut().delta_time = 0.25;
        imgui.fonts().build_rgba32_texture();

        imgui.io_mut().add_key_event(Key::Space, true);
        rest.advance_rest_dialogue(imgui.frame(), || false);
        imgui.render();
        assert_eq!(rest.phase, Phase::PriceDelay);
        let mut advance = |rest: &mut ChatRestState, key| {
            if let Some((key, down)) = key {
                imgui.io_mut().add_key_event(key, down);
            }
            let event = rest.advance(imgui.frame(), 0.25, false, game, &persistent, |_| false);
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
            let price_prompt = config.load_price_prompt(&vfs).unwrap();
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
            rest.set_wait(None);
            assert!(
                matches!(rest.finish_rest(1.01, false), Some(ChatRestEvent::Finish(id, 50)) if id == after)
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
            let price_prompt = config.load_price_prompt(&vfs).unwrap();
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
