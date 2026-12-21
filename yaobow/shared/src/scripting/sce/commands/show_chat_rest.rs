use std::collections::HashMap;

use crate::scripting::sce::{SceCommand, SceState, vm::ScriptInstanceId};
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
        match ChatRestConfig::load(state.asset_mgr().vfs(), &self.config_file) {
            Ok(config) => state.start_chat_rest(ChatRestState::new(
                config,
                self.enough_money_proc,
                self.not_enough_money_proc,
                self.after_rest_proc,
            )),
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Choice,
    ConfirmRest,
    Waiting,
    Resting,
}

pub(crate) enum ChatRestEvent {
    Close,
    Chat(u32),
    Enough(u32),
    NotEnough(u32),
    Finish(u32, i32),
}

#[derive(Debug, Clone)]
pub(crate) struct ChatRestState {
    config: ChatRestConfig,
    enough: u32,
    not_enough: u32,
    after: u32,
    phase: Phase,
    waiting: Option<ScriptInstanceId>,
    elapsed: f32,
}

impl ChatRestState {
    pub(crate) fn new(config: ChatRestConfig, enough: u32, not_enough: u32, after: u32) -> Self {
        Self {
            config,
            enough,
            not_enough,
            after,
            phase: Phase::Choice,
            waiting: None,
            elapsed: 0.,
        }
    }

    pub(crate) fn set_wait(&mut self, waiting: Option<ScriptInstanceId>) {
        self.waiting = waiting;
        if waiting.is_none() {
            self.phase = Phase::Resting;
        }
    }

    fn choose(&mut self, choice: i32) -> Option<ChatRestEvent> {
        match choice {
            0 => Some(ChatRestEvent::Chat(self.config.chat_proc)),
            1 => {
                self.phase = Phase::ConfirmRest;
                None
            }
            2 => Some(ChatRestEvent::Close),
            _ => None,
        }
    }

    fn confirm_rest(&mut self, accepted: bool, money: i32) -> ChatRestEvent {
        if !accepted {
            ChatRestEvent::Close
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

    pub(crate) fn advance(
        &mut self,
        ui: &Ui,
        delta: f32,
        fast_forward: bool,
        money: i32,
        mut alive: impl FnMut(ScriptInstanceId) -> bool,
    ) -> Option<ChatRestEvent> {
        match self.phase {
            Phase::Choice | Phase::ConfirmRest => {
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
                                event = self.choose(0);
                            }
                            ui.same_line();
                            if ui.button("住宿") {
                                event = self.choose(1);
                            }
                            ui.same_line();
                            if ui.button("离开") {
                                event = self.choose(2);
                            }
                        }
                        Phase::ConfirmRest => {
                            ui.text_wrapped(&self.config.rest);
                            ui.text(format!("住宿共需 {} 文钱", self.config.price));
                            if ui.button("确定") {
                                event = Some(self.confirm_rest(true, money));
                            }
                            ui.same_line();
                            if ui.button("取消") {
                                event = Some(self.confirm_rest(false, money));
                            }
                        }
                        _ => unreachable!(),
                    });
                event
            }
            Phase::Waiting => {
                if self.waiting.is_none_or(|id| !alive(id)) {
                    self.phase = Phase::Resting;
                }
                None
            }
            Phase::Resting => self.finish_rest(delta, fast_forward),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let config = ChatRestConfig {
            chat_proc: 8,
            price: 50,
            rest: String::new(),
        };
        let mut state = ChatRestState::new(config.clone(), 10, 11, 12);
        assert!(matches!(state.choose(0), Some(ChatRestEvent::Chat(8))));
        assert!(state.choose(1).is_none());
        assert_eq!(state.phase, Phase::ConfirmRest);
        assert!(matches!(
            state.confirm_rest(false, 50),
            ChatRestEvent::Close
        ));
        let mut state = ChatRestState::new(config.clone(), 10, 11, 12);
        assert!(state.choose(1).is_none());
        assert!(matches!(
            state.confirm_rest(true, 49),
            ChatRestEvent::NotEnough(11)
        ));
        let mut state = ChatRestState::new(config.clone(), 10, 11, 12);
        assert!(state.choose(1).is_none());
        assert!(matches!(
            state.confirm_rest(true, 50),
            ChatRestEvent::Enough(10)
        ));
        assert_eq!(state.phase, Phase::Waiting);
        state.set_wait(None);
        assert!(state.finish_rest(1., false).is_none());
        assert!(matches!(
            state.finish_rest(0.01, false),
            Some(ChatRestEvent::Finish(12, 50))
        ));
        let mut state = ChatRestState::new(config, 10, 11, 12);
        assert!(matches!(state.choose(2), Some(ChatRestEvent::Close)));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_q09_rest_uses_authored_price_and_continuations() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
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

            let mut rest = ChatRestState::new(config, enough, not_enough, after);
            assert!(rest.choose(1).is_none());
            assert!(
                matches!(rest.confirm_rest(true, 50), ChatRestEvent::Enough(id) if id == enough)
            );
            rest.set_wait(None);
            assert!(
                matches!(rest.finish_rest(1.01, false), Some(ChatRestEvent::Finish(id, 50)) if id == after)
            );
        }
    }
}
