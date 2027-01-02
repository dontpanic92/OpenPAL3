use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IDirector, IDirectorImpl, IUiHost, IUiLayerImpl};
use radiance::ui::UiStyleColor as StyleColor;
use radiance_scripting::comdef::services::{
    IAudioSource, IConfigService, IGifAnimation, IHostContext, ITexture,
};
use shared::{GameType, ui_action::ui_action};

const BACKGROUND: [f32; 4] = [241. / 255., 240. / 255., 237. / 255., 1.];
const INTRO_WAIT: f32 = 4.6;
const FADE_END: f32 = 5.;
const OUTLINE_PERIOD: f32 = 16.;
const OUTLINE_FADE: f32 = 2.;
const ROW_HEIGHT: f32 = 50.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleAction {
    Open(GameType),
    Settings,
    Exit,
}

#[derive(Clone, Copy, PartialEq)]
enum Prompt {
    Intro(f32),
    Blink(f32),
    AwaitingRelease,
    GameList,
}

impl Prompt {
    fn advance(self, held: bool, dt: f32) -> Self {
        match self {
            Self::Intro(_) | Self::Blink(_) if held => Self::AwaitingRelease,
            Self::Intro(left) if left < dt => Self::Blink(dt - left),
            Self::Intro(left) => Self::Intro(left - dt),
            Self::Blink(elapsed) => Self::Blink((elapsed + dt) % 2.),
            Self::AwaitingRelease if !held => Self::GameList,
            other => other,
        }
    }

    fn label(self) -> &'static str {
        if matches!(self, Self::Blink(elapsed) if elapsed > 1.6) {
            "按下任意键继续_"
        } else {
            "按下任意键继续"
        }
    }
}

enum Outline {
    Waiting(f32),
    Playing { left: f32, frame: i32, elapsed: f32 },
}

impl Outline {
    fn advance(&mut self, animation: Option<&ComRc<IGifAnimation>>, dt: f32) {
        match self {
            Self::Waiting(left) if *left < dt => {
                *self = Self::Playing {
                    left: OUTLINE_PERIOD,
                    frame: 0,
                    elapsed: dt - *left,
                };
            }
            Self::Waiting(left) => *left -= dt,
            Self::Playing { left, .. } if *left < dt => *self = Self::Waiting(OUTLINE_PERIOD),
            Self::Playing {
                left,
                frame,
                elapsed,
            } => {
                *left -= dt;
                if let Some(animation) = animation.filter(|a| a.frame_count() > 0) {
                    let delay = animation.delay_ms(*frame) as f32 / 1000.;
                    *elapsed += dt;
                    if *elapsed >= delay {
                        *elapsed -= delay;
                        *frame = (*frame + 1) % animation.frame_count();
                    }
                }
            }
        }
    }
}

struct TitleView {
    prompt: Prompt,
    outline: Outline,
    elapsed: f32,
    hovered: Option<TitleAction>,
    action: Option<TitleAction>,
    preview_game: Option<GameType>,
    preview: Option<ComRc<ITexture>>,
    logo: Option<ComRc<ITexture>>,
    animation: Option<ComRc<IGifAnimation>>,
}

pub(super) struct TitleDirector {
    host: ComRc<IHostContext>,
    bgm: Option<ComRc<IAudioSource>>,
    view: Rc<RefCell<TitleView>>,
}

ComObject_TitleDirector!(super::TitleDirector);

impl TitleDirector {
    pub(super) fn create(host: ComRc<IHostContext>, returning: bool) -> ComRc<IDirector> {
        let textures = host.textures();
        let bgm = host.audio().load("/music/Grace.ogg", 1);
        let view = TitleView {
            prompt: if returning {
                Prompt::GameList
            } else {
                Prompt::Intro(INTRO_WAIT)
            },
            outline: Outline::Waiting(INTRO_WAIT + OUTLINE_PERIOD),
            elapsed: if returning { FADE_END } else { 0. },
            hovered: if returning { first_game(&host) } else { None },
            action: None,
            preview_game: None,
            preview: None,
            logo: textures.load_png("/images/yaobow.png"),
            animation: textures.load_gif_animation("/images/title/outlines/1.gif"),
        };
        ComRc::from_object(Self {
            host,
            bgm,
            view: Rc::new(RefCell::new(view)),
        })
    }
}

impl IDirectorImpl for TitleDirector {
    fn activate(&self) {
        if let Some(bgm) = &self.bgm {
            bgm.play(true);
        }
    }

    fn deactivate(&self) {
        if let Some(bgm) = &self.bgm {
            bgm.stop();
        }
    }

    fn update(&self, _dt: f32) -> Option<ComRc<IDirector>> {
        match self.view.borrow_mut().action.take()? {
            TitleAction::Open(game) => {
                let games = self.host.games();
                let ordinal = super::ordinal_for_game(game);
                if self
                    .host
                    .config()
                    .get_asset_path(&games.config_key(ordinal))
                    .is_empty()
                {
                    Some(TitleSettingsDirector::create(self.host.clone()))
                } else {
                    self.host.app().open_game(ordinal)
                }
            }
            TitleAction::Settings => Some(TitleSettingsDirector::create(self.host.clone())),
            TitleAction::Exit => {
                self.host.app().exit();
                None
            }
        }
    }
}

impl IUiLayerImpl for TitleDirector {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if let Some(bgm) = &self.bgm {
            bgm.update();
        }
        let host = self.host.clone();
        let view = self.view.clone();
        tinted(&ui, StyleColor::WindowBg, BACKGROUND, move |ui| {
            let paint = ui.clone();
            let view = view.clone();
            let host = host.clone();
            ui.window_fullscreen(
                "##yaobow_title",
                0,
                ui_action(move || {
                    let mut state = view.borrow_mut();
                    state.load_preview(&host);
                    let width = paint.display_size_x() as f32;
                    let height = paint.display_size_y() as f32;
                    let unit = (width / 16.).min(height / 9.);
                    let (w, h) = (16. * unit, 9. * unit);
                    let (x, y) = ((width - w) * 0.5, (height - h) * 0.5);
                    let alpha = fade_alpha(state.elapsed);
                    drop(state);

                    let layer = paint.clone();
                    let view_for_layer = view.clone();
                    let host_for_layer = host.clone();
                    paint.style_alpha(
                        alpha,
                        ui_action(move || {
                            view_for_layer.borrow_mut().paint(
                                &layer,
                                &host_for_layer,
                                [x, y, w, h],
                                alpha,
                            );
                        }),
                    );
                    tinted(&paint, StyleColor::Text, gray(0.5), move |ui| {
                        ui.set_cursor_pos(5., height - 24.);
                        ui.text_with_font(1, "妖弓主程序 build-dev");
                    });

                    let mut state = view.borrow_mut();
                    let prompt = state.prompt.advance(paint.any_key_or_mouse_down(), dt);
                    if state.prompt != Prompt::GameList && prompt == Prompt::GameList {
                        state.hovered = first_game(&host);
                    }
                    state.prompt = prompt;
                    let TitleView {
                        outline, animation, ..
                    } = &mut *state;
                    outline.advance(animation.as_ref(), dt);
                    state.elapsed += dt;
                }),
            );
        });
    }
}

impl TitleView {
    fn load_preview(&mut self, host: &ComRc<IHostContext>) {
        let Some(TitleAction::Open(game)) = self.hovered else {
            return;
        };
        let count = match game {
            GameType::PAL3 => 7,
            GameType::PAL4 => 4,
            _ => return,
        };
        if self.preview_game != Some(game) {
            let number = host.random().next_int(count) + 1;
            let path = format!("/images/title/{}/{number}.jpg", game.config_key());
            self.preview = host.textures().load_png(&path);
            self.preview_game = Some(game);
        }
    }

    fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        host: &ComRc<IHostContext>,
        [x, y, w, h]: [f32; 4],
        alpha: f32,
    ) {
        let left = w * 0.4;
        if let Some(logo) = &self.logo {
            fitted_image(ui, logo, [x, y + h * 0.05, left, h * 0.3]);
        }

        let center = y + h * 0.65;
        let visible_preview = self.hovered.is_some();
        if self.prompt == Prompt::GameList {
            let games = host.games();
            let entries = (0..games.count()).filter_map(|index| {
                let ordinal = games.game_at(index);
                Some((
                    TitleAction::Open(GameType::from_ordinal(ordinal)?),
                    games.full_name(ordinal),
                ))
            });
            let buttons: Vec<_> = entries
                .chain([
                    (TitleAction::Settings, "设置".into()),
                    (TitleAction::Exit, "离开游戏".into()),
                ])
                .collect();
            let mut row_y = center - ROW_HEIGHT * buttons.len() as f32 * 0.5;
            for (action, label) in buttons {
                let tint = if self.hovered == Some(action) {
                    0.75
                } else {
                    0.3
                };
                let (clicked, hovered) = title_button(ui, &label, tint, x, row_y, left);
                if clicked {
                    self.action = Some(action);
                }
                if hovered {
                    self.hovered = Some(action);
                }
                row_y += ROW_HEIGHT;
            }
        } else {
            let label = self.prompt.label();
            tinted(ui, StyleColor::Text, gray(0.), move |ui| {
                ui.set_cursor_pos(
                    x + (left - ui.calc_text_size_x(label)) * 0.5,
                    center - ui.calc_text_size_y(label) * 0.5,
                );
                ui.text(label);
            });
        }

        if visible_preview {
            if let Some(preview) = &self.preview {
                fitted_image(ui, preview, [x + left, y, w - left, h]);
            }
        } else if let Outline::Playing {
            left: remaining,
            frame,
            ..
        } = self.outline
            && let Some(animation) = self.animation.as_ref().filter(|a| a.frame_count() > 0)
        {
            let opacity =
                remaining.min(OUTLINE_PERIOD - remaining).min(OUTLINE_FADE) / OUTLINE_FADE;
            let texture = animation.frame_at(frame);
            let ui_for_image = ui.clone();
            ui.style_alpha(
                alpha * opacity,
                ui_action(move || {
                    fitted_image(
                        &ui_for_image,
                        &texture,
                        [x + left, y + h * 0.15, w - left, h * 0.7],
                    );
                }),
            );
        }
    }
}

fn fade_alpha(elapsed: f32) -> f32 {
    ((elapsed - 2.) / (FADE_END - 2.)).clamp(0., 1.)
}

fn first_game(host: &ComRc<IHostContext>) -> Option<TitleAction> {
    let games = host.games();
    (games.count() > 0)
        .then(|| GameType::from_ordinal(games.game_at(0)).map(TitleAction::Open))
        .flatten()
}

fn fitted_image(ui: &ComRc<IUiHost>, texture: &ComRc<ITexture>, [x, y, w, h]: [f32; 4]) {
    let (src_w, src_h) = (texture.width() as f32, texture.height() as f32);
    if src_w <= 0. || src_h <= 0. || w <= 0. || h <= 0. {
        return;
    }
    let scale = (w / src_w).min(h / src_h);
    let (dst_w, dst_h) = (src_w * scale, src_h * scale);
    ui.set_cursor_pos(x + (w - dst_w) * 0.5, y + (h - dst_h) * 0.5);
    ui.image(texture.imgui_id(), dst_w, dst_h);
}

fn gray(tint: f32) -> [f32; 4] {
    [tint, tint, tint, 1.]
}

fn tinted(
    ui: &ComRc<IUiHost>,
    slot: StyleColor,
    [r, g, b, a]: [f32; 4],
    paint: impl Fn(&ComRc<IUiHost>) + 'static,
) {
    let body_ui = ui.clone();
    ui.style_color(slot as i32, r, g, b, a, ui_action(move || paint(&body_ui)));
}

fn title_button(
    ui: &ComRc<IUiHost>,
    label: &str,
    tint: f32,
    x: f32,
    y: f32,
    w: f32,
) -> (bool, bool) {
    let label = label.to_owned();
    let result = Rc::new(Cell::new((false, false)));
    let output = result.clone();
    let transparent = [0.; 4];
    tinted(ui, StyleColor::Button, transparent, move |ui| {
        let label = label.clone();
        let output = output.clone();
        tinted(ui, StyleColor::ButtonHovered, transparent, move |ui| {
            let label = label.clone();
            let output = output.clone();
            tinted(ui, StyleColor::ButtonActive, transparent, move |ui| {
                let label = label.clone();
                let output = output.clone();
                tinted(ui, StyleColor::Text, gray(tint), move |ui| {
                    ui.set_cursor_pos(x, y);
                    let clicked = ui.button(&label, w, ROW_HEIGHT);
                    output.set((clicked, ui.is_item_hovered()));
                });
            });
        });
    });
    result.get()
}

#[derive(Clone, Copy)]
enum SettingsAction {
    Save,
    Cancel,
    Pick(i32),
    Clear(i32),
    ConfirmPath,
    CancelPath,
    LogicalScale(bool),
}

struct PathPrompt {
    ordinal: i32,
    path: String,
}

type FolderPicker = fn(&ComRc<IConfigService>, &str) -> (String, bool);

fn pick_folder(config: &ComRc<IConfigService>, initial: &str) -> (String, bool) {
    let path = config.pick_folder(initial).to_owned();
    (path, config.folder_picker_failed())
}

struct TitleSettingsDirector {
    host: ComRc<IHostContext>,
    actions: Rc<RefCell<Vec<SettingsAction>>>,
    path_prompt: Rc<RefCell<Option<PathPrompt>>>,
    folder_picker: FolderPicker,
}

ComObject_TitleSettingsDirector!(super::TitleSettingsDirector);

impl TitleSettingsDirector {
    fn create(host: ComRc<IHostContext>) -> ComRc<IDirector> {
        Self::create_with_picker(host, pick_folder)
    }

    fn create_with_picker(
        host: ComRc<IHostContext>,
        folder_picker: FolderPicker,
    ) -> ComRc<IDirector> {
        ComRc::from_object(Self {
            host,
            actions: Rc::default(),
            path_prompt: Rc::default(),
            folder_picker,
        })
    }
}

impl IDirectorImpl for TitleSettingsDirector {
    fn activate(&self) {}

    fn deactivate(&self) {}

    fn update(&self, _dt: f32) -> Option<ComRc<IDirector>> {
        let config = self.host.config();
        let games = self.host.games();
        for action in std::mem::take(&mut *self.actions.borrow_mut()) {
            match action {
                SettingsAction::Save => {
                    config.save();
                    return Some(TitleDirector::create(self.host.clone(), true));
                }
                SettingsAction::Cancel => {
                    config.reload();
                    return Some(TitleDirector::create(self.host.clone(), true));
                }
                SettingsAction::Pick(ordinal) => {
                    let key = games.config_key(ordinal);
                    let initial = config.get_asset_path(&key).to_owned();
                    let (picked, failed) = (self.folder_picker)(&config, &initial);
                    if failed {
                        *self.path_prompt.borrow_mut() = Some(PathPrompt {
                            ordinal,
                            path: initial,
                        });
                    } else if !picked.is_empty() {
                        config.set_asset_path(&key, &picked);
                    }
                }
                SettingsAction::Clear(ordinal) => {
                    config.set_asset_path(&games.config_key(ordinal), "")
                }
                SettingsAction::ConfirmPath => {
                    if let Some(prompt) = self.path_prompt.borrow_mut().take() {
                        config.set_asset_path(&games.config_key(prompt.ordinal), &prompt.path);
                    }
                }
                SettingsAction::CancelPath => {
                    self.path_prompt.borrow_mut().take();
                }
                SettingsAction::LogicalScale(logical) => {
                    config.set_scene_scale_mode(if logical { "logical" } else { "native" })
                }
            }
        }
        None
    }
}

impl IUiLayerImpl for TitleSettingsDirector {
    fn render(&self, ui: ComRc<IUiHost>, _dt: f32) {
        let host = self.host.clone();
        let actions = self.actions.clone();
        let path_prompt = self.path_prompt.clone();
        tinted(&ui, StyleColor::WindowBg, BACKGROUND, move |ui| {
            let (paint, host, actions) = (ui.clone(), host.clone(), actions.clone());
            let path_prompt = path_prompt.clone();
            ui.window_centered(
                "游戏路径设置",
                820.,
                460.,
                ui_action(move || {
                    let (host, actions) = (host.clone(), actions.clone());
                    let path_prompt = path_prompt.clone();
                    tinted(&paint, StyleColor::Text, gray(0.1), move |ui| {
                        ui.text_with_font(0, "游戏资源路径设置");
                        ui.dummy(0., 12.);
                        let (paint, host, actions) = (ui.clone(), host.clone(), actions.clone());
                        let path_prompt = path_prompt.clone();
                        ui.with_font(
                            1,
                            ui_action(move || {
                                paint_settings(&paint, &host, &actions, &path_prompt)
                            }),
                        );
                    });
                }),
            );
        });
    }
}

fn paint_settings(
    ui: &ComRc<IUiHost>,
    host: &ComRc<IHostContext>,
    actions: &Rc<RefCell<Vec<SettingsAction>>>,
    path_prompt: &Rc<RefCell<Option<PathPrompt>>>,
) {
    let config = host.config();
    let rows = ui.clone();
    let games = host.games();
    let row_config = config.clone();
    let row_actions = actions.clone();
    ui.table(
        "title.settings.rows",
        4,
        ui_action(move || {
            for index in 0..games.count() {
                let ordinal = games.game_at(index);
                rows.table_next_column();
                rows.text(&games.full_name(ordinal));
                rows.table_next_column();
                let path = row_config.get_asset_path(&games.config_key(ordinal));
                rows.text(if path.is_empty() {
                    "(未设置)"
                } else {
                    &path
                });
                rows.table_next_column();
                if rows.button(&format!("选择...##title_pick_{ordinal}"), 100., 24.) {
                    row_actions.borrow_mut().push(SettingsAction::Pick(ordinal));
                }
                rows.table_next_column();
                if rows.button(&format!("清除##title_clear_{ordinal}"), 80., 24.) {
                    row_actions
                        .borrow_mut()
                        .push(SettingsAction::Clear(ordinal));
                }
            }
        }),
    );

    ui.dummy(0., 16.);
    ui.text("渲染选项");
    ui.dummy(0., 4.);
    let logical = config.get_scene_scale_mode() == "logical";
    let selected = ui.checkbox("使用逻辑分辨率渲染 (H需重启生效)", logical);
    if selected != logical {
        actions
            .borrow_mut()
            .push(SettingsAction::LogicalScale(selected));
    }
    ui.dummy(0., 8.);
    let (footer, footer_actions) = (ui.clone(), actions.clone());
    ui.table(
        "title.settings.footer",
        2,
        ui_action(move || {
            footer.table_next_column();
            if footer.button("保存并返回", 200., 32.) {
                footer_actions.borrow_mut().push(SettingsAction::Save);
            }
            footer.table_next_column();
            if footer.button("取消", 200., 32.) {
                footer_actions.borrow_mut().push(SettingsAction::Cancel);
            }
        }),
    );

    if path_prompt.borrow().is_some() {
        let (popup, actions, path_prompt) = (ui.clone(), actions.clone(), path_prompt.clone());
        ui.modal_popup(
            "输入游戏资源路径",
            ui_action(move || {
                let mut prompt = path_prompt.borrow_mut();
                let Some(prompt) = prompt.as_mut() else {
                    return;
                };
                popup.text("无法打开系统文件选择窗口，请直接输入资源路径。");
                popup.set_next_item_width(480.);
                prompt.path = popup
                    .input_text("##title_asset_path", &prompt.path)
                    .to_owned();
                if popup.button("确定##title_asset_path", 120., 24.) {
                    actions.borrow_mut().push(SettingsAction::ConfirmPath);
                    popup.close_current_popup();
                }
                popup.same_line();
                if popup.button("取消##title_asset_path", 120., 24.) {
                    actions.borrow_mut().push(SettingsAction::CancelPath);
                    popup.close_current_popup();
                }
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosscom::IObjectArray;
    use radiance::comdef::{ISceneManager, IUiLayer};
    use radiance_scripting::{
        comdef::services::{
            IAppService, IAppServiceImpl, IAudioService, IAudioServiceImpl, IConfigService,
            IGameRegistry, IHostContextImpl, IInputService, IRandomService, ITextureService,
            ITextureServiceImpl, IVfsService,
        },
        services::{
            RandomService,
            ui_host_recording::{RecordingUiHost, UiCall},
        },
    };

    struct TestHost {
        config: ComRc<IConfigService>,
        opened: Rc<Cell<Option<i32>>>,
    }
    struct TestApp(Rc<Cell<Option<i32>>>);
    struct SilentAudio;
    struct MissingTextures;

    radiance_scripting::ComObject_HostContext!(super::TestHost);
    radiance_scripting::ComObject_AppService!(super::TestApp);
    radiance_scripting::ComObject_AudioService!(super::SilentAudio);
    radiance_scripting::ComObject_TextureService!(super::MissingTextures);

    impl IHostContextImpl for TestHost {
        fn scene_manager(&self) -> ComRc<ISceneManager> {
            panic!("launcher does not need a scene")
        }
        fn audio(&self) -> ComRc<IAudioService> {
            ComRc::from_object(SilentAudio)
        }
        fn textures(&self) -> ComRc<ITextureService> {
            ComRc::from_object(MissingTextures)
        }
        fn vfs(&self) -> ComRc<IVfsService> {
            panic!("launcher loads through the audio and texture services")
        }
        fn input(&self) -> ComRc<IInputService> {
            panic!("launcher reads input through the UI host")
        }
        fn games(&self) -> ComRc<IGameRegistry> {
            shared::game_registry::for_games([GameType::PAL3])
        }
        fn app(&self) -> ComRc<IAppService> {
            ComRc::from_object(TestApp(self.opened.clone()))
        }
        fn random(&self) -> ComRc<IRandomService> {
            RandomService::create()
        }
        fn config(&self) -> ComRc<IConfigService> {
            self.config.clone()
        }
    }

    impl IAppServiceImpl for TestApp {
        fn open_game(&self, ordinal: i32) -> Option<ComRc<IDirector>> {
            self.0.set(Some(ordinal));
            None
        }
        fn exit(&self) {}
        fn set_title(&self, _: &str) {}
    }

    impl IAudioServiceImpl for SilentAudio {
        fn load(&self, _: &str, _: i32) -> Option<ComRc<IAudioSource>> {
            None
        }
    }

    impl ITextureServiceImpl for MissingTextures {
        fn load_png(&self, _: &str) -> Option<ComRc<ITexture>> {
            None
        }
        fn load_gif_frames(&self, _: &str) -> Option<ComRc<IObjectArray>> {
            None
        }
        fn load_gif_animation(&self, _: &str) -> Option<ComRc<IGifAnimation>> {
            None
        }
    }

    #[test]
    fn title_reveals_games_only_after_input_is_released() {
        let prompt = Prompt::Intro(INTRO_WAIT).advance(true, 0.1);
        assert!(prompt == Prompt::AwaitingRelease);
        assert!(prompt.advance(true, 10.) == Prompt::AwaitingRelease);
        assert!(prompt.advance(false, 0.1) == Prompt::GameList);
    }

    #[test]
    fn title_intro_blinks_and_fades_without_input() {
        let prompt = Prompt::Intro(INTRO_WAIT).advance(false, 5.);
        assert_eq!(prompt.label(), "按下任意键继续");
        assert_eq!(prompt.advance(false, 1.4).label(), "按下任意键继续_");
        assert_eq!(fade_alpha(2.), 0.);
        assert_eq!(fade_alpha(3.5), 0.5);
        assert_eq!(fade_alpha(5.), 1.);
    }

    #[test]
    fn settings_opens_path_popup_only_when_native_picker_fails() {
        let cases: [(FolderPicker, &str, bool); 3] = [
            (
                |_, _| ("/games/selected".into(), false),
                "/games/selected",
                false,
            ),
            (|_, _| (String::new(), false), "/games/original", false),
            (|_, _| (String::new(), true), "/games/original", true),
        ];
        for (picker, expected, popup) in cases {
            let config = shared::config_service::ConfigService::create(Rc::default());
            config.set_asset_path(GameType::PAL3.config_key(), "/games/original");
            let host = ComRc::from_object(TestHost {
                config: config.clone(),
                opened: Rc::new(Cell::new(None)),
            });
            let settings = TitleSettingsDirector::create_with_picker(host, picker);
            let layer = settings.query_interface::<IUiLayer>().unwrap();
            let (recorder, ui) = RecordingUiHost::create();
            let ordinal = super::super::ordinal_for_game(GameType::PAL3);
            recorder
                .button_results
                .borrow_mut()
                .insert(format!("选择...##title_pick_{ordinal}"), true);
            layer.render(ui.clone(), 0.016);
            assert!(!recorder.calls.borrow().iter().any(|call| {
                matches!(call, UiCall::InputText { .. } | UiCall::ModalPopup { .. })
            }));
            assert!(settings.update(0.016).is_none());
            assert_eq!(config.get_asset_path(GameType::PAL3.config_key()), expected);
            recorder.button_results.borrow_mut().clear();
            recorder.calls.borrow_mut().clear();
            layer.render(ui, 0.016);
            assert_eq!(
                recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call, UiCall::ModalPopup { .. })),
                popup
            );
            assert_eq!(
                recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::InputText { value, .. } if value == "/games/original"
                )),
                popup
            );
        }
    }

    #[test]
    fn settings_path_popup_confirms_or_discards_draft() {
        for (button, expected) in [
            ("确定##title_asset_path", "/games/仙剑三 assets"),
            ("取消##title_asset_path", "/games/original"),
        ] {
            let config = shared::config_service::ConfigService::create(Rc::default());
            let key = GameType::PAL3.config_key();
            config.set_asset_path(key, "/games/original");
            let host = ComRc::from_object(TestHost {
                config: config.clone(),
                opened: Rc::new(Cell::new(None)),
            });
            let settings =
                TitleSettingsDirector::create_with_picker(host, |_, _| (String::new(), true));
            let layer = settings.query_interface::<IUiLayer>().unwrap();
            let (recorder, ui) = RecordingUiHost::create();
            let ordinal = super::super::ordinal_for_game(GameType::PAL3);
            recorder
                .button_results
                .borrow_mut()
                .insert(format!("选择...##title_pick_{ordinal}"), true);
            layer.render(ui.clone(), 0.016);
            settings.update(0.016);
            recorder.button_results.borrow_mut().clear();
            recorder
                .input_text_results
                .borrow_mut()
                .insert("##title_asset_path".into(), "/games/仙剑三 assets".into());
            layer.render(ui.clone(), 0.016);
            settings.update(0.016);
            assert_eq!(
                config.get_asset_path(key),
                "/games/original",
                "editing is only a draft"
            );
            recorder
                .button_results
                .borrow_mut()
                .insert(button.into(), true);
            layer.render(ui.clone(), 0.016);
            assert_eq!(
                config.get_asset_path(key),
                "/games/original",
                "confirmation is deferred until update"
            );
            settings.update(0.016);
            assert_eq!(config.get_asset_path(key), expected);
            assert!(recorder.calls.borrow().contains(&UiCall::CloseCurrentPopup));
            recorder.calls.borrow_mut().clear();
            recorder.button_results.borrow_mut().clear();
            layer.render(ui.clone(), 0.016);
            assert!(
                !recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call, UiCall::ModalPopup { .. }))
            );

            recorder
                .button_results
                .borrow_mut()
                .insert(format!("清除##title_clear_{ordinal}"), true);
            layer.render(ui, 0.016);
            settings.update(0.016);
            assert_eq!(config.get_asset_path(key), "");
        }
    }

    #[test]
    fn game_button_opens_settings_for_unconfigured_game_and_launches_configured_game() {
        let opened = Rc::new(Cell::new(None));
        let config = shared::config_service::ConfigService::create(Rc::default());
        let host = ComRc::from_object(TestHost {
            config: config.clone(),
            opened: opened.clone(),
        });
        let director = TitleDirector::create(host, true);
        let title = director.query_interface::<IUiLayer>().unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(1280, 720);
        recorder
            .button_results
            .borrow_mut()
            .insert(GameType::PAL3.full_name().into(), true);

        title.render(ui.clone(), 0.016);
        let settings = director.update(0.016).unwrap();
        assert_eq!(opened.get(), None);
        settings
            .query_interface::<IUiLayer>()
            .unwrap()
            .render(ui.clone(), 0.016);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::Text(value) if value == "(未设置)"))
        );

        config.set_asset_path(GameType::PAL3.config_key(), "test-assets");
        title.render(ui, 0.016);
        assert_eq!(opened.get(), None, "launch is deferred until update");
        assert!(director.update(0.016).is_none());
        assert_eq!(
            opened.get(),
            Some(super::super::ordinal_for_game(GameType::PAL3))
        );
    }
}
