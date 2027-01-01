use std::{
    any::Any,
    cell::{Ref, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use crosscom::ComRc;
use imgui::Ui;
use radiance::{
    audio::AudioEngine,
    comdef::{IEntityExt, ISceneExt, ISceneManager, IUiHost},
    input::{InputEngine, Key},
    math::{Mat44, Vec3},
    radiance::UiManager,
};
use radiance_scripting::UiManagerImmediateExt;
use rand::Rng;

use crate::openpal3::{
    asset_manager::AssetManager,
    comdef::{IPal3DialogRenderer, IPal3StatusRenderer},
    directors::SceneManagerExtensions,
    hockshop_buy::{
        Action as BuyAction, BuyDraft, BuyKeys, HockShopSnapshot, Offer as BuyOffer,
        Transition as BuyTransition,
    },
    hockshop_sale::{
        SaleDraft, SaleKeys, SaleShortcut, TRANSITION_SOUND as SALE_TRANSITION_SOUND,
        Transition as SaleTransition,
    },
    loaders::sce_loader::SceFile,
    presentation::{Pal3Fog, Pal3ScreenBump, apply_pal3_fog},
    smelting::{Action as SmeltingAction, Phase as SmeltingPhase, Smelting},
    states::global_state::{FopState, GlobalState},
    ui::{
        Pal3StatusRenderer,
        deal::{
            DealAction, DealCartMode, DealCartView, DealEquipmentRole, DealRow, DealView,
            SaleCategory,
        },
        hockshop_notice::HockShopNotice,
    },
};

use self::vm::{SceExecutionContext, SceExecutionOptions};

mod caption;
pub mod commands;
mod emote;
pub mod fade;
mod party_notices;
mod screen_effect;
pub mod vm;
pub(crate) mod weather;
mod world_map;
mod xj_pic;

pub trait SceCommandDebug {
    fn debug(&self) -> String;
}

pub trait SceCommand: dyn_clone::DynClone + SceCommandDebug {
    fn blocks_script(&self) -> bool {
        false
    }

    /// Only scene loaders may bypass the agent's paused simulation clock.
    fn loads_scene(&self) -> bool {
        false
    }

    fn initialize(&mut self, _scene_manager: ComRc<ISceneManager>, _state: &mut SceState) {}

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        ui: &Ui,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool;
}

dyn_clone::clone_trait_object!(SceCommand);

impl<T: SceCommand + std::fmt::Debug> SceCommandDebug for T {
    fn debug(&self) -> String {
        format!("{:?}", self)
    }
}

#[cfg(test)]
mod native_feedback_tests {
    use super::*;

    #[test]
    fn field_notices_keep_their_rows_until_each_notice_expires() {
        let mut stack = Vec::new();
        for text in ["HP reduced", "MP reduced", "Qi restored"] {
            append_reward_notices(&mut stack, [text.to_owned()], true);
        }
        assert_eq!(
            stack
                .iter()
                .map(|notice| (notice.text.as_str(), notice.row))
                .collect::<Vec<_>>(),
            [("HP reduced", 0), ("MP reduced", 1), ("Qi restored", 2)]
        );
        advance_reward_notices(&mut stack, 2.75, false);
        append_reward_notices(&mut stack, ["Later notice".to_owned()], true);
        advance_reward_notices(&mut stack, 1.25, false);
        assert_eq!(stack.len(), 1);
        assert_eq!((stack[0].row, stack[0].elapsed), (3, 1.25));
        advance_reward_notices(&mut stack, 2.75, false);
        append_reward_notices(&mut stack, ["Fresh stack".to_owned()], true);
        assert_eq!(stack.len(), 1);
        assert_eq!((stack[0].row, stack[0].elapsed), (0, 0.));
    }

    #[test]
    fn script_frames_age_script_notices_without_advancing_pal3a_pickup_notices() {
        let mut stack = Vec::new();
        append_reward_notices(&mut stack, ["Pickup".to_owned()], false);
        append_reward_notices(&mut stack, ["Script notice".to_owned()], true);
        advance_reward_notices(&mut stack, 2.75, true);
        assert_eq!(stack[0].elapsed, 0.);
        assert_eq!(stack[1].elapsed, 2.75);
        advance_reward_notices(&mut stack, 1.25, true);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].text, "Pickup");
        advance_reward_notices(&mut stack, 4., false);
        assert!(stack.is_empty());
    }

    #[test]
    fn skiing_pickup_notices_age_independently_and_reflow_after_expiry() {
        let mut stack = Vec::new();
        append_reward_notices(&mut stack, ["得到宝物甲".to_owned()], true);
        advance_skiing_reward_notices(&mut stack, 3.);
        append_reward_notices(&mut stack, ["得到宝物乙".to_owned()], true);
        assert_eq!((stack[1].row, stack[1].elapsed), (1, 0.));
        advance_skiing_reward_notices(&mut stack, 1.);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].text, "得到宝物乙");
        assert_eq!((stack[0].row, stack[0].elapsed), (0, 1.));
        advance_skiing_reward_notices(&mut stack, 2.99);
        assert_eq!(stack.len(), 1);
        advance_skiing_reward_notices(&mut stack, 0.01);
        assert!(stack.is_empty());
    }

    #[test]
    fn hockshop_chat_closes_and_dispatches_before_sound_without_changing_operand_admission() {
        use HockShopChatEvent::{Close, Invoke, Sound};

        for (operating, settings_open, operand, expected) in [
            (
                true,
                false,
                Some((7, 47)),
                &[Close, Invoke(47), Sound("wa001")][..],
            ),
            (true, false, Some((7, 0)), &[Close, Sound("wa001")][..]),
            (true, false, Some((7, -1)), &[Close, Sound("wa001")][..]),
            (true, false, Some((2, 47)), &[Close, Sound("wa001")][..]),
            (true, false, None, &[Close, Sound("wa001")][..]),
            (true, true, Some((7, 47)), &[Sound("wa004")][..]),
            (false, false, Some((7, 47)), &[][..]),
        ] {
            let mut events = Vec::new();
            dispatch_hockshop_chat(operating, settings_open, operand, |event| {
                events.push(event)
            });
            assert_eq!(events, expected);
        }
    }

    #[test]
    fn hockshop_dividend_requests_sound_once_after_the_notice() {
        use crate::openpal3::states::persistent_state::PersistentState;
        use HockShopDividendEvent::{Notice, Sound};

        let levels = commands::HockShopLevels::parse("HL_D\nBaseDividend $0.2&\n#");
        let mut state = PersistentState::new("PAL3".into());
        state.add_money(125_000);
        assert!(state.invest_hockshop(125_000));
        let collect = |levels: &commands::HockShopLevels, state: &mut PersistentState| {
            let mut events = Vec::new();
            dispatch_hockshop_dividend(levels.claim_payout(state, 0, 0, 0, 0), |event| {
                events.push(event)
            });
            events
        };
        assert!(collect(&levels, &mut state).is_empty());
        state.set_global(-32719, 1);
        assert!(collect(&commands::HockShopLevels::default(), &mut state).is_empty());
        assert_eq!(
            collect(&levels, &mut state),
            [Notice(25_000), Sound("wa003")]
        );
        assert!(collect(&levels, &mut state).is_empty());
    }

    #[test]
    fn scripted_notice_restarts_four_second_timer_and_expires_at_the_native_boundary() {
        let mut notice = None;
        replace_notice(&mut notice, "first".into());
        advance_notice(&mut notice, 3.);
        assert_eq!(notice.as_ref().unwrap().0, "first");
        assert_eq!(notice.as_ref().unwrap().1, 1.);
        replace_notice(&mut notice, "second".into());
        assert_eq!(notice.as_ref().unwrap().1, 4.);
        advance_notice(&mut notice, -1.);
        assert_eq!(notice.as_ref().unwrap().1, 4.);
        advance_notice(&mut notice, 3.99);
        assert!(notice.is_some());
        advance_notice(&mut notice, 0.01);
        assert!(notice.is_none());
    }

    #[test]
    fn damage_number_uses_native_anchor_motion_and_horizontal_offset() {
        let projected = project_damage_number(
            &Mat44::new_identity(),
            Vec3::new(0., -64., 0.),
            0.,
            800.,
            600.,
        )
        .unwrap();
        assert_eq!(projected, (360., 300.));

        let risen = project_damage_number(
            &Mat44::new_identity(),
            Vec3::new(0., -64., 0.),
            0.5,
            800.,
            600.,
        )
        .unwrap();
        assert_eq!(risen, (360., -2700.));
    }

    #[test]
    fn damage_number_fades_for_native_two_and_a_half_seconds() {
        assert_eq!(damage_number_alpha(0.), 1.);
        assert!((damage_number_alpha(1.5) - 0.4).abs() < f32::EPSILON);
        assert_eq!(damage_number_alpha(2.5), 0.);
    }
}

fn replace_notice(notice: &mut Option<(String, f32)>, text: String) {
    *notice = Some((text, 4.));
}

fn advance_notice(notice: &mut Option<(String, f32)>, delta: f32) {
    if let Some((_, remaining)) = notice {
        *remaining -= delta.max(0.);
        if *remaining <= 0. {
            *notice = None;
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum HockShopChatEvent {
    Close,
    Invoke(u32),
    Sound(&'static str),
}

fn dispatch_hockshop_chat(
    operating: bool,
    settings_open: bool,
    operand: Option<(i32, i32)>,
    mut emit: impl FnMut(HockShopChatEvent),
) {
    if !operating {
        return;
    }
    if settings_open {
        emit(HockShopChatEvent::Sound("wa004"));
        return;
    }
    emit(HockShopChatEvent::Close);
    if let Some((7, proc)) = operand.filter(|&(_, proc)| proc > 0) {
        emit(HockShopChatEvent::Invoke(proc as u32));
    }
    emit(HockShopChatEvent::Sound("wa001"));
}

#[derive(Debug, PartialEq, Eq)]
enum HockShopDividendEvent {
    Notice(i32),
    Sound(&'static str),
}

fn dispatch_hockshop_dividend(payout: Option<i32>, mut emit: impl FnMut(HockShopDividendEvent)) {
    if let Some(amount) = payout {
        emit(HockShopDividendEvent::Notice(amount));
        emit(HockShopDividendEvent::Sound("wa003"));
    }
}

pub struct SceState {
    asset_mgr: Rc<AssetManager>,
    global_state: GlobalState,
    context: SceExecutionContext,
    curtain: f32,
    pal3_fog: Option<Pal3Fog>,
    pal3_camera_stack: Vec<crate::openpal3::scene::AdventureCameraPose>,
    pal3_effect_position: Vec3,
    pal3_objects_not_to_restore: Vec<i32>,
    caption: Option<caption::CaptionState>,
    portrait_choice_result: i32,
    xj_pic: Option<xj_pic::XjPicState>,
    weather: weather::WeatherOverlay,
    screen_frame: screen_effect::ScreenFrame,
    chat_rest: Option<commands::ChatRestState>,
    compose_donate: Option<crate::openpal3::compose_donate::Session>,
    world_map: Option<world_map::WorldMapState>,
    field_ui_uploader: Option<radiance_scripting::services::sprite::SpriteUploader>,
    fades: Rc<RefCell<fade::FadeController>>,
    /// Agent-server fast-forward flag, refreshed once per frame from
    /// [`AgentBridge::fast_forward`](crate::agent_common::AgentBridge)
    /// by `AdventureDirector` before each `SceVm::update`. SCE commands
    /// read it via [`SceState::fast_forward`] to skip input-blocked
    /// waits (dialog / movie) and collapse timed tweens to their final
    /// state in a single frame. Defaults to `false` (real-time).
    fast_forward: bool,
    ext: HashMap<String, Box<dyn Any>>,
    input_engine: Rc<RefCell<dyn InputEngine>>,
    audio_engine: Rc<dyn AudioEngine>,

    // Native PAL3/PAL3A dialog box: the SCE command loop forwards events to
    // the self-contained `dialog_renderer` and drives its draw calls
    // via `UiManager::with_ui_host` — radiance's immediate-mode UI
    // composition primitive (the peer of the retained `UiLayerStack`;
    // both compose onto the same engine imgui frame through one shared
    // engine-owned texture cache). The dialog uses the immediate path
    // rather than a registered `IUiLayer` because the `dlg` SCE command
    // reads input and emits its draw in the *same* update tick (see
    // `commands/dlg.rs`), which a pre-update retained layer can't express
    // without a separate visibility state machine.
    ui: Rc<UiManager>,
    dialog_renderer: ComRc<IPal3DialogRenderer>,
    // Native top-right status indicator; drawn each frame the player
    // has control (no SCE running). Same immediate-mode draw path as the
    // dialog renderer.
    status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
    menu_state: ComRc<crate::openpal3::comdef::IPal3MenuState>,
    ending_prompt: Option<crate::openpal3::completion::EndingPrompt>,
    mechanism_notice: Option<(String, f32)>,
    reward_notices: Vec<RewardNotice>,
    party_notices: party_notices::PartyNotices,
    hazard_damage_feedback: Vec<HazardDamageFeedback>,
    emotion_marks: emote::EmotionMarks,
    pending_hide_and_seek_entry: bool,
    pending_ghost_hunt_entry: bool,
    pending_appraisal_entry: bool,
    appraisal_active: bool,
    pending_skiing_entry: Option<i32>,
    skiing_active: bool,
    composition_prompt: Option<String>,
    pending_encampment: Option<i32>,
    encampment_active: bool,
    pending_row: Option<(i32, i32)>,
    row_proc: Option<i32>,
    row_active: bool,
    row_stage: i32,
    switch_loading: bool,
    kill_flyer: Option<bool>,
    kill_flyer_cost: i32,
    smelting: Smelting,
    deal: bool,
    hockshop: bool,
    hockshop_levels: Option<commands::HockShopLevels>,
    hockshop_notice: Option<HockShopNotice>,
    hockshop_invest: bool,
    hockshop_invest_selected: i32,
    hockshop_sale: Option<SaleDraft>,
    hockshop_buy: Option<BuyDraft>,
    hockshop_working: HockShopSnapshot,
    hockshop_dealin: bool,
    hockshop_settings_group: Option<usize>,
    hockshop_melon: bool,
    hockshop_exhibit: bool,
    hockshop_display: Vec<u32>,
    assistant_operand: Option<(i32, i32)>,
    deal_config: Option<commands::DealConfig>,
    deal_rng: commands::DealRng,
    deal_refusals: i32,
    deal_harsh: bool,
    deal_selected: Option<i32>,
    deal_quantity: i32,
    deal_offer_floor: Option<i32>,
    deal_offer_dialogue: Option<commands::DealOfferDialogue>,
    deal_cart: commands::DealCart,
    deal_cart_mode: DealCartMode,
    deal_category: SaleCategory,
    deal_sale: bool,
}

#[derive(Clone, Debug)]
struct RewardNotice {
    text: String,
    elapsed: f32,
    row: i32,
    during_script: bool,
}

fn append_reward_notices(
    stack: &mut Vec<RewardNotice>,
    texts: impl IntoIterator<Item = String>,
    during_script: bool,
) {
    let first_row = stack.last().map_or(0, |notice| notice.row + 1);
    stack.extend(
        texts
            .into_iter()
            .enumerate()
            .map(|(index, text)| RewardNotice {
                text,
                elapsed: 0.,
                row: first_row + index as i32,
                during_script,
            }),
    );
}

fn advance_reward_notices(stack: &mut Vec<RewardNotice>, delta: f32, script_only: bool) {
    for notice in stack
        .iter_mut()
        .filter(|notice| !script_only || notice.during_script)
    {
        notice.elapsed += delta.max(0.);
    }
    stack.retain(|notice| notice.elapsed < 4.);
}

fn advance_skiing_reward_notices(stack: &mut Vec<RewardNotice>, delta: f32) {
    let before = stack.len();
    advance_reward_notices(stack, delta, false);
    if stack.len() != before {
        for (row, notice) in stack.iter_mut().enumerate() {
            notice.row = row as i32;
        }
    }
}

#[derive(Clone, Debug)]
struct HazardDamageFeedback {
    delta: i32,
    elapsed: f32,
}

fn project_damage_number(
    view_projection: &Mat44,
    role_position: Vec3,
    elapsed: f32,
    width: f32,
    height: f32,
) -> Option<(f32, f32)> {
    let position = Vec3::new(
        role_position.x,
        role_position.y + 64. + elapsed * 20.,
        role_position.z,
    );
    let (ndc_x, ndc_y) = project_field_position(view_projection, position)?;
    Some(((ndc_x * 0.5 + 0.45) * width, (1. - ndc_y) * 0.5 * height))
}

fn project_field_position(view_projection: &Mat44, position: Vec3) -> Option<(f32, f32)> {
    let m = view_projection.floats();
    let clip_x = m[0][0] * position.x + m[0][1] * position.y + m[0][2] * position.z + m[0][3];
    let clip_y = m[1][0] * position.x + m[1][1] * position.y + m[1][2] * position.z + m[1][3];
    let clip_w = m[3][0] * position.x + m[3][1] * position.y + m[3][2] * position.z + m[3][3];
    if !clip_w.is_finite() || clip_w <= 0. {
        return None;
    }

    let ndc_x = clip_x / clip_w;
    let ndc_y = clip_y / clip_w;
    (ndc_x.is_finite() && ndc_y.is_finite()).then_some((ndc_x, ndc_y))
}

fn damage_number_alpha(elapsed: f32) -> f32 {
    (1. - elapsed * 0.4).clamp(0., 1.)
}

fn draw_inn_curtain(ui: &Ui, alpha: f32) {
    ui.get_background_draw_list()
        .add_rect([0., 0.], ui.io().display_size, [0., 0., 0., alpha])
        .filled(true)
        .build();
}

impl SceState {
    fn apply_pal3_fog(&self, manager: &ISceneManager) {
        if let Some(scene) = manager.scene() {
            let mut lighting = scene.lighting().clone();
            apply_pal3_fog(&mut lighting, self.pal3_fog);
            scene.set_lighting(lighting);
        }
    }

    pub fn new(
        input_engine: Rc<RefCell<dyn InputEngine>>,
        audio_engine: Rc<dyn AudioEngine>,
        ui: Rc<UiManager>,
        asset_mgr: Rc<AssetManager>,
        sce: Rc<SceFile>,
        sce_name: String,
        global_state: GlobalState,
        options: Option<SceExecutionOptions>,
        dialog_renderer: ComRc<IPal3DialogRenderer>,
        status_renderer: ComRc<IPal3StatusRenderer>,
        fades: Rc<RefCell<fade::FadeController>>,
    ) -> Self {
        let ext = HashMap::<String, Box<dyn Any>>::new();
        let menu_state = global_state.menu_state();

        let mut context = SceExecutionContext::new(sce, sce_name, options);
        if asset_mgr.game() == crate::GameType::PAL3A {
            context.enable_pal3a();
        }

        Self {
            asset_mgr: asset_mgr.clone(),
            global_state,
            context,
            curtain: 1.,
            fades,
            fast_forward: false,
            ext,
            input_engine,
            audio_engine,
            ui,
            dialog_renderer,
            status_renderer,
            menu_state,
            ending_prompt: None,
            mechanism_notice: None,
            reward_notices: vec![],
            party_notices: Default::default(),
            hazard_damage_feedback: vec![],
            emotion_marks: emote::EmotionMarks::default(),
            pal3_fog: None,
            pal3_camera_stack: Vec::new(),
            pal3_effect_position: Vec3::new_zeros(),
            pal3_objects_not_to_restore: Vec::new(),
            caption: None,
            portrait_choice_result: 0,
            xj_pic: None,
            weather: weather::WeatherOverlay::default(),
            screen_frame: screen_effect::ScreenFrame::default(),
            chat_rest: None,
            compose_donate: None,
            world_map: None,
            field_ui_uploader: None,
            pending_hide_and_seek_entry: false,
            pending_ghost_hunt_entry: false,
            pending_appraisal_entry: false,
            appraisal_active: false,
            pending_skiing_entry: None,
            skiing_active: false,
            composition_prompt: None,
            pending_encampment: None,
            encampment_active: false,
            pending_row: None,
            row_proc: None,
            row_active: false,
            row_stage: 0,
            switch_loading: false,
            kill_flyer: None,
            kill_flyer_cost: 0,
            smelting: Smelting::default(),
            deal: false,
            hockshop: false,
            hockshop_levels: None,
            hockshop_notice: None,
            hockshop_invest: false,
            hockshop_invest_selected: 0,
            hockshop_sale: None,
            hockshop_buy: None,
            hockshop_working: HockShopSnapshot::default(),
            hockshop_dealin: false,
            hockshop_settings_group: None,
            hockshop_melon: false,
            hockshop_exhibit: false,
            hockshop_display: vec![],
            assistant_operand: None,
            deal_config: None,
            deal_rng: commands::DealRng::default(),
            deal_refusals: 0,
            deal_harsh: false,
            deal_selected: None,
            deal_quantity: 1,
            deal_offer_floor: None,
            deal_offer_dialogue: None,
            deal_cart: Default::default(),
            deal_cart_mode: Default::default(),
            deal_category: SaleCategory::default(),
            deal_sale: false,
        }
    }

    pub(crate) fn set_switch_loading(&mut self, active: bool) {
        self.switch_loading = active;
    }
    pub(crate) fn switch_loading(&self) -> bool {
        self.switch_loading
    }

    pub(crate) fn set_smelting(&mut self, active: bool) {
        if active != self.smelting() {
            if active {
                self.smelting.open(self.asset_mgr.vfs(), None);
            } else {
                self.smelting
                    .close(self.global_state.persistent_state_mut().inventory_mut());
            }
        }
    }
    pub(crate) fn smelting(&self) -> bool {
        self.smelting.phase != SmeltingPhase::Closed
    }
    pub(crate) fn set_deal(&mut self, active: bool) {
        if active != self.deal {
            self.deal_offer_floor = None;
            self.deal_offer_dialogue = None;
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .reset_deal();
        }
        if active && !self.deal {
            if let Some(text) = self
                .deal_config
                .as_ref()
                .and_then(|config| config.dialogue("begintalk"))
                .map(str::to_owned)
            {
                self.show_mechanism_notice(text);
            }
        } else if !active && self.deal {
            if let Some(text) = self
                .deal_config
                .as_ref()
                .and_then(|config| config.dialogue("leave"))
                .map(str::to_owned)
            {
                self.show_mechanism_notice(text);
            }
        }
        if !active {
            self.clear_deal_cart();
            self.deal_config = None;
            self.deal_sale = false;
            self.deal_selected = None;
            self.deal_quantity = 1;
            self.deal_harsh = false;
        }
        self.deal = active;
    }
    pub(crate) fn deal(&self) -> bool {
        self.deal
    }
    pub(crate) fn set_hockshop(&mut self, active: bool) {
        self.status_renderer
            .inner::<Pal3StatusRenderer>()
            .reset_hockshop_operating_input();
        if active && self.hockshop_levels.is_none() {
            match commands::HockShopLevels::load(self.asset_mgr.vfs()) {
                Ok(levels) => self.hockshop_levels = Some(levels),
                Err(error) => log::warn!("Cannot load PAL3 HockShop levels: {error:#}"),
            }
        }
        if !active {
            if self.hockshop {
                // Retail captures the operating child's stock and settings when leaving mode 7.
                self.global_state
                    .persistent_state_mut()
                    .set_hockshop_snapshot(std::mem::take(&mut self.hockshop_working));
            }
            self.hockshop_invest = false;
            self.hockshop_invest_selected = 0;
            self.hockshop_sale = None;
            self.hockshop_buy = None;
            self.hockshop_dealin = false;
            self.hockshop_melon = false;
            self.hockshop_exhibit = false;
            self.hockshop_notice = None;
            self.hockshop_display.clear();
        } else if !self.hockshop {
            self.hockshop_working = self.global_state.persistent_state().hockshop_snapshot();
            if self.global_state.persistent_state().hockshop_investment() <= 0 {
                // PAL3 0x523c98 routes unfunded entry to investment, even with no cash.
                self.open_hockshop_investment();
            }
        }
        self.hockshop = active;
        if active {
            dispatch_hockshop_dividend(self.claim_hockshop_dividend(), |event| match event {
                HockShopDividendEvent::Notice(amount) => {
                    match commands::HockShopLevels::payout_notice(self.asset_mgr.vfs()) {
                        Ok(notice) => {
                            self.hockshop_notice =
                                Some(HockShopNotice::dividend(format!("{notice}: {amount}")));
                        }
                        Err(error) => {
                            log::warn!("Cannot load PAL3 HockShop payout notice: {error:#}")
                        }
                    }
                }
                HockShopDividendEvent::Sound(sound) => {
                    if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
                        log::warn!("Cannot play PAL3 HockShop dividend sound {sound}: {error}");
                    }
                }
            });
        }
    }
    pub(crate) fn hockshop(&self) -> bool {
        self.hockshop
    }
    pub(crate) fn update_hockshop_notice(&mut self, dt: f32, enter: bool) -> bool {
        if self
            .hockshop_notice
            .as_ref()
            .is_some_and(|notice| notice.over_shop)
        {
            self.render_hockshop();
        }
        let Some(notice) = self.hockshop_notice.as_mut() else {
            return false;
        };
        let confirmed = self
            .ui
            .with_ui_host(|ui| {
                self.status_renderer
                    .inner::<Pal3StatusRenderer>()
                    .render_hockshop_notice(ui, notice, enter)
            })
            .unwrap_or(false);
        if confirmed {
            if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
                log::warn!("Cannot play PAL3 HockShop notice acknowledgment: {error}");
            }
            self.hockshop_notice = None;
        } else {
            // The native guard arms on the threshold update, then accepts input on a later update.
            notice.tick(dt);
        }
        true
    }

    pub(crate) fn enter_hockshop_investment(&mut self) {
        use commands::InvestmentEntry;

        if !self.hockshop_operating() || self.hockshop_dealin {
            return;
        }
        let state = self.global_state.persistent_state();
        let grade = commands::HockShopLevels::investment_grade(state.hockshop_investment());
        let money = state.money();
        drop(state);
        let Some(levels) = &self.hockshop_levels else {
            return;
        };
        let sound = match levels.investment_entry(grade, money) {
            InvestmentEntry::Open => {
                self.open_hockshop_investment();
                "wa001"
            }
            InvestmentEntry::NoCash(balance) => {
                match commands::HockShopLevels::no_investment_cash_notice(
                    self.asset_mgr.vfs(),
                    balance,
                ) {
                    Ok(text) => self.hockshop_notice = Some(HockShopNotice::operating(text)),
                    Err(error) => {
                        log::warn!("Cannot load PAL3 HockShop investment warning: {error:#}");
                        return;
                    }
                }
                "wa003"
            }
            InvestmentEntry::Unavailable => return,
        };
        if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
            log::warn!("Cannot play PAL3 HockShop Invest sound {sound}: {error}");
        }
    }

    fn open_hockshop_investment(&mut self) {
        self.status_renderer
            .inner::<Pal3StatusRenderer>()
            .reset_hockshop_investment_input();
        self.hockshop_invest = true;
        self.hockshop_invest_selected = 0;
        self.hockshop_sale = None;
        self.hockshop_buy = None;
        self.hockshop_dealin = false;
        self.hockshop_melon = false;
        self.hockshop_exhibit = false;
    }

    pub(crate) fn handle_hockshop_investment_action(&mut self, action: i32) {
        use crate::openpal3::ui::hockshop_invest::{AMOUNT_BASE, AMOUNT_END, CANCEL, CONFIRM};

        if !self.hockshop_invest {
            return;
        }
        let sound = match action {
            AMOUNT_BASE..=AMOUNT_END => {
                let state = self.global_state.persistent_state();
                let max = commands::HockShopLevels::investment_max(
                    state.hockshop_investment(),
                    state.money(),
                );
                let amount = (action - AMOUNT_BASE).clamp(0, max);
                if amount == self.hockshop_invest_selected {
                    return;
                }
                self.hockshop_invest_selected = amount;
                "wa005"
            }
            CONFIRM if self.confirm_hockshop_investment() => "wa001",
            CANCEL => {
                self.cancel_hockshop_investment();
                "wa001"
            }
            _ => return,
        };
        if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
            log::warn!("Cannot play HockShop investment sound {sound}: {error}");
        }
    }

    fn confirm_hockshop_investment(&mut self) -> bool {
        let amount = self.hockshop_invest_selected;
        let before = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if !self
            .global_state
            .persistent_state_mut()
            .invest_hockshop(amount)
        {
            return false;
        }
        let after = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if after > before {
            self.ensure_hockshop_buy_stock(after, &mut rand::thread_rng());
        }
        self.hockshop_invest_selected = 0;
        self.hockshop_invest = false;
        true
    }
    fn cancel_hockshop_investment(&mut self) {
        if !self.hockshop_invest {
            return;
        }
        self.hockshop_invest = false;
        self.hockshop_invest_selected = 0;
        if self.global_state.persistent_state().hockshop_investment() <= 0 {
            self.set_hockshop(false);
        }
    }
    pub(crate) fn close_hockshop_screen(&mut self) {
        if self.hockshop_invest {
            self.cancel_hockshop_investment();
        } else if self.hockshop_sale.is_some() {
            self.hockshop_sale = None;
        } else {
            self.set_hockshop(false);
        }
    }
    pub(crate) fn enter_hockshop_sale(&mut self) {
        if self
            .hockshop_levels
            .as_ref()
            .is_some_and(|levels| levels.0[0].flags & 1 != 0)
        {
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .reset_hockshop_sale_input();
            self.hockshop_sale = Some(SaleDraft::new(
                self.global_state.persistent_state().inventory(),
                &self.asset_mgr.stats_data(),
            ));
            self.hockshop_invest = false;
            self.hockshop_invest_selected = 0;
            self.hockshop_buy = None;
            self.hockshop_dealin = false;
            self.hockshop_melon = false;
            self.hockshop_exhibit = false;
            self.play_hockshop_sale_sound(crate::openpal3::hockshop_sale::TRANSITION_SOUND);
        }
    }
    pub(crate) fn update_hockshop_sale(&mut self, escape: bool, keys: SaleKeys) -> bool {
        let Some(draft) = self.hockshop_sale.as_mut() else {
            return false;
        };
        let data = self.asset_mgr.stats_data();
        let mut shortcut_sound = None;
        let action = keys.action_for_frame(escape, || {
            let state = self.global_state.persistent_state();
            let renderer = self.status_renderer.inner::<Pal3StatusRenderer>();
            shortcut_sound = match keys.shortcut() {
                Some(SaleShortcut::Quantity(action)) => {
                    draft.adjust_quantity(state.inventory(), action)
                }
                Some(SaleShortcut::CategoryStep(step)) => {
                    let tab = renderer.step_hockshop_sale_category(step);
                    draft.select_category(state.inventory(), &data, tab);
                    Some(SALE_TRANSITION_SOUND)
                }
                None => None,
            };
            self.ui
                .with_ui_host(|ui| {
                    renderer.render_hockshop_sale(
                        ui,
                        draft,
                        &data,
                        state.inventory(),
                        state.money(),
                    )
                })
                .flatten()
        });
        if let Some(sound) = shortcut_sound
            && let Err(error) = self.global_state.play_sound_with_count(sound, 1)
        {
            log::warn!("Cannot play HockShop Sale sound {sound}: {error}");
        }
        if let Some(action) = action {
            let result = draft.apply(action, &mut self.global_state.persistent_state_mut(), &data);
            let (transition, sound) = match result {
                Ok(result) => result,
                Err(err) => {
                    log::error!("HockShop Sale checkout failed: {err:#}");
                    return true;
                }
            };
            if transition == SaleTransition::ReturnToShop {
                self.hockshop_sale = None;
            }
            if !keys.escape_requested(escape)
                && let Some(sound) = sound
            {
                self.play_hockshop_sale_sound(sound);
            }
        }
        true
    }
    fn play_hockshop_sale_sound(&mut self, sound: &str) {
        if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
            log::warn!("Cannot play HockShop Sale sound {sound}: {error}");
        }
    }
    pub(crate) fn enter_hockshop_buy(&mut self) {
        if !self.prepare_hockshop_display() {
            return;
        }
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        let Some(levels) = self.hockshop_levels.as_ref() else {
            return;
        };
        let data = self.asset_mgr.stats_data();
        let offers = self
            .hockshop_display
            .iter()
            .filter_map(|&id| {
                let price = data
                    .item(id)
                    .and_then(|item| levels.buy_price(grade, item.price));
                if price.is_none() {
                    log::error!("HockShop Buy offer {id} has no valid price");
                }
                Some(BuyOffer { id, price: price? })
            })
            .collect();
        self.status_renderer
            .inner::<Pal3StatusRenderer>()
            .reset_hockshop_buy_input();
        self.hockshop_buy = Some(BuyDraft::new(offers));
        self.hockshop_sale = None;
        self.hockshop_invest = false;
        self.hockshop_dealin = false;
        self.hockshop_melon = false;
        self.hockshop_exhibit = false;
        self.play_hockshop_buy_sound(crate::openpal3::hockshop_buy::TRANSITION_SOUND);
    }
    fn ensure_hockshop_buy_stock(&mut self, grade: usize, rng: &mut impl Rng) {
        let Some(levels) = self.hockshop_levels.as_ref() else {
            return;
        };
        self.hockshop_working.stock.ensure_grade(grade, |strategy| {
            let data = self.asset_mgr.stats_data();
            let items = data.items_in_database_order().collect::<Vec<_>>();
            levels.buy_items(
                grade,
                strategy,
                &items,
                self.global_state.persistent_state().inventory(),
                rng,
            )
        });
    }
    fn prepare_hockshop_display(&mut self) -> bool {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if !self
            .hockshop_levels
            .as_ref()
            .is_some_and(|levels| levels.0[grade].flags & (1 << 1) != 0)
        {
            return false;
        }
        let mut rng = rand::thread_rng();
        self.ensure_hockshop_buy_stock(grade, &mut rng);
        let (Some(levels), Some(stock)) = (
            self.hockshop_levels.as_ref(),
            self.hockshop_working
                .stock
                .get(self.hockshop_working.strategy),
        ) else {
            log::error!("HockShop Buy display opened without a stock list");
            return false;
        };
        let count = levels.display_count(grade, &mut rng);
        self.hockshop_display =
            crate::openpal3::hockshop_buy::display_offers(stock, count, || rng.r#gen());
        true
    }
    pub(crate) fn update_hockshop_buy(&mut self, dt: f32, escape: bool, keys: BuyKeys) -> bool {
        if self.hockshop_buy.is_none() {
            return false;
        }
        if escape {
            self.apply_hockshop_buy_action(BuyAction::Exit, None);
            return true;
        }
        for action in keys.actions() {
            let sound = self
                .hockshop_buy
                .as_ref()
                .and_then(|draft| draft.keyboard_sound(action));
            if !self.apply_hockshop_buy_action(action, sound) {
                return true;
            }
        }
        if let Some(draft) = self.hockshop_buy.as_ref() {
            let data = self.asset_mgr.stats_data();
            let money = self.global_state.persistent_state().money();
            let action = self
                .ui
                .with_ui_host(|ui| {
                    self.status_renderer
                        .inner::<Pal3StatusRenderer>()
                        .render_hockshop_buy(ui, draft, &data, money, dt)
                })
                .flatten();
            if let Some(action) = action {
                let sound = draft.button_sound(action);
                self.apply_hockshop_buy_action(action, sound);
            }
        }
        true
    }
    fn apply_hockshop_buy_action(&mut self, action: BuyAction, sound: Option<&str>) -> bool {
        let Some(draft) = self.hockshop_buy.as_mut() else {
            return false;
        };
        let Some(stock) = self
            .hockshop_working
            .stock
            .get_mut(self.hockshop_working.strategy)
        else {
            log::error!("HockShop Buy opened without a stock list");
            return false;
        };
        let stays_in_buy =
            match draft.apply(action, &mut self.global_state.persistent_state_mut(), stock) {
                Ok(BuyTransition::ReturnToShop) => {
                    self.hockshop_display
                        .retain(|&id| stock.contains(&Some(id)));
                    self.hockshop_buy = None;
                    false
                }
                Ok(BuyTransition::Stay) => true,
                Err(err) => {
                    log::error!("HockShop Buy action failed: {err:#}");
                    return false;
                }
            };
        if let Some(sound) = sound {
            self.play_hockshop_buy_sound(sound);
        }
        stays_in_buy
    }
    fn play_hockshop_buy_sound(&mut self, sound: &str) {
        if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
            log::warn!("Cannot play HockShop Buy sound {sound}: {error}");
        }
    }
    pub(crate) fn enter_hockshop_exhibit(&mut self) {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if !self
            .hockshop_levels
            .as_ref()
            .is_some_and(|levels| levels.0[grade].flags & (1 << 6) != 0)
        {
            return;
        }
        if self.prepare_hockshop_display() {
            self.hockshop_sale = None;
            self.hockshop_invest = false;
            self.hockshop_dealin = false;
            self.hockshop_melon = false;
        }
        self.hockshop_buy = None;
        self.hockshop_exhibit = true;
    }
    pub(crate) fn enter_hockshop_rest(&mut self) {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if self
            .hockshop_levels
            .as_ref()
            .is_some_and(|levels| levels.0[grade].flags & (1 << 5) != 0)
        {
            self.set_hockshop(false);
        }
    }
    pub(crate) fn toggle_hockshop_dealin(&mut self) {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if self.hockshop_operating()
            && self
                .hockshop_levels
                .as_ref()
                .is_some_and(|levels| levels.0[grade].flags & (1 << 3) != 0)
        {
            self.hockshop_dealin = !self.hockshop_dealin;
            self.hockshop_settings_group = None;
            self.hockshop_melon = false;
            self.hockshop_exhibit = false;
            self.play_hockshop_settings_sound();
        }
    }
    fn hockshop_operating(&self) -> bool {
        self.hockshop
            && self.hockshop_notice.is_none()
            && !self.hockshop_invest
            && self.hockshop_sale.is_none()
            && self.hockshop_buy.is_none()
    }
    pub(crate) fn toggle_hockshop_settings_group(&mut self, group: usize) {
        if self.hockshop_operating() && self.hockshop_dealin && group < 4 {
            self.hockshop_settings_group =
                (self.hockshop_settings_group != Some(group)).then_some(group);
            self.play_hockshop_settings_sound();
        }
    }
    pub(crate) fn select_hockshop_setting(&mut self, choice: usize) {
        let Some(group) = self.hockshop_settings_group else {
            return;
        };
        if !self.hockshop_operating() || !self.hockshop_dealin {
            return;
        }
        let Some(notice) = HockShopNotice::settings(group, choice) else {
            log::warn!("Invalid PAL3 HockShop settings choice {choice} in group {group}");
            return;
        };
        let selected = if group == 3 {
            self.hockshop_working.select_strategy_option(choice)
        } else {
            self.hockshop_working.select_modifier(group, choice)
        };
        if selected {
            self.hockshop_settings_group = None;
            self.hockshop_dealin = false;
            self.hockshop_notice = Some(notice);
            self.play_hockshop_settings_sound();
        }
    }
    fn play_hockshop_settings_sound(&mut self) {
        if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
            log::warn!("Cannot play HockShop settings sound wa001: {error}");
        }
    }
    pub(crate) fn reject_hockshop_action_during_settings(&mut self) {
        if !self.hockshop_operating() || !self.hockshop_dealin {
            return;
        }
        if let Err(error) = self.global_state.play_sound_with_count("wa004", 1) {
            log::warn!("Cannot play HockShop blocked-action sound wa004: {error}");
        }
    }
    pub(crate) fn finish_hockshop_chat(&mut self) {
        dispatch_hockshop_chat(
            self.hockshop_operating(),
            self.hockshop_dealin,
            self.assistant_operand,
            |event| match event {
                HockShopChatEvent::Close => self.set_hockshop(false),
                HockShopChatEvent::Invoke(proc) => self.call_proc(proc),
                HockShopChatEvent::Sound(sound) => {
                    if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
                        log::warn!("Cannot play HockShop Chat sound {sound}: {error}");
                    }
                }
            },
        );
    }
    pub(crate) fn finish_hockshop_exit(&mut self) {
        if !self.hockshop_operating() || self.hockshop_levels.is_none() {
            return;
        }
        self.set_hockshop(false);
        if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
            log::warn!("Cannot play HockShop Exit sound wa001: {error}");
        }
    }
    pub(crate) fn enter_hockshop_melon(&mut self) {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        if self
            .hockshop_levels
            .as_ref()
            .is_some_and(|levels| levels.0[grade].flags & (1 << 2) != 0)
        {
            self.hockshop_melon = true;
            self.hockshop_dealin = false;
            self.hockshop_buy = None;
            self.hockshop_sale = None;
            self.hockshop_invest = false;
        }
    }
    pub fn hockshop_dividend(
        &self,
        strategy: usize,
        period: usize,
        interest: usize,
        redemption: usize,
        principal: i32,
    ) -> Option<i32> {
        let grade = commands::HockShopLevels::investment_grade(
            self.global_state.persistent_state().hockshop_investment(),
        );
        self.hockshop_levels
            .as_ref()?
            .dividend(grade, strategy, period, interest, redemption, principal)
    }
    pub(crate) fn claim_hockshop_dividend(&mut self) -> Option<i32> {
        let shop = &self.hockshop_working;
        self.hockshop_levels.as_ref()?.claim_payout(
            &mut self.global_state.persistent_state_mut(),
            shop.strategy,
            shop.period,
            shop.interest,
            shop.redemption,
        )
    }

    pub(crate) fn set_assistant_entry(&mut self, mode: i32, operand: i32) {
        self.assistant_operand = Some((mode, operand));
        match mode {
            2 => self.set_deal(true),
            3 => {
                self.set_smelting(false);
                self.smelting
                    .open(self.asset_mgr.vfs(), u32::try_from(operand).ok());
            }
            7 => self.set_hockshop(true),
            _ => {}
        }
    }
    pub(crate) fn set_deal_entry(&mut self, config: commands::DealConfig) {
        self.status_renderer
            .inner::<Pal3StatusRenderer>()
            .reset_deal();
        self.clear_deal_cart();
        self.deal_config = Some(config);
        self.deal_refusals = 0;
        self.deal_harsh = false;
        self.deal_selected = None;
        self.deal_quantity = 1;
        self.deal_offer_floor = None;
        self.deal_sale = false;
        self.set_deal(true);
    }
    pub(crate) fn enter_deal_sale(&mut self) {
        self.clear_deal_cart();
        if !self.deal_sale {
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .reset_deal();
            if let Some(text) = self
                .deal_config
                .as_ref()
                .and_then(|config| config.dialogue("entrysale"))
                .map(str::to_owned)
            {
                self.show_mechanism_notice(text);
            }
        }
        self.deal_sale = true;
        self.deal_category = SaleCategory::default();
        self.deal_selected = None;
        self.deal_quantity = 1;
    }
    fn enter_deal_buy(&mut self, announce_entry: bool) {
        if self.deal_sale {
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .reset_deal();
            if announce_entry
                && let Some(text) = self
                    .deal_config
                    .as_ref()
                    .and_then(|config| config.dialogue("entrybuy"))
                    .map(str::to_owned)
            {
                self.show_mechanism_notice(text);
            }
        }
        self.deal_sale = false;
        self.deal_selected = None;
        self.deal_quantity = 1;
    }
    pub(crate) fn cancel_deal(&mut self) {
        self.show_deal_cancel_notice();
        self.deal_selected = None;
        self.deal_quantity = 1;
    }

    fn show_deal_cancel_notice(&mut self) {
        if let Some(text) = self
            .deal_config
            .as_ref()
            .and_then(|config| config.dialogue("normalcnsltalk"))
            .map(str::to_owned)
        {
            self.show_mechanism_notice(text);
        }
    }
    pub(crate) fn assistant_active(&self, mode: i32) -> bool {
        match mode {
            2 => self.deal,
            3 => self.smelting(),
            7 => self.hockshop,
            _ => false,
        }
    }
    pub(crate) fn render_hockshop(&self) -> i32 {
        let state = self.global_state.persistent_state();
        let shop = &self.hockshop_working;
        let grade = commands::HockShopLevels::investment_grade(state.hockshop_investment());
        let flags = self
            .hockshop_levels
            .as_ref()
            .map(|levels| levels.0[grade].flags)
            .unwrap_or(0);
        let data = self.asset_mgr.stats_data();
        let items = if self.hockshop_exhibit {
            self.hockshop_display
                .iter()
                .filter_map(|id| {
                    data.item(*id).map(|item| {
                        format!(
                            "{}  {}",
                            item.name,
                            self.hockshop_levels
                                .as_ref()
                                .and_then(|levels| levels.buy_price(grade, item.price))
                                .unwrap_or(item.price)
                        )
                    })
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if self.hockshop_melon {
            let principal = state.hockshop_investment();
            let total = self
                .hockshop_dividend(
                    shop.strategy,
                    shop.period,
                    shop.interest,
                    shop.redemption,
                    principal,
                )
                .unwrap_or(0);
            format!("Dividend: {}  Principal: {}", total, principal)
        } else {
            String::new()
        };
        let sale = if self.hockshop_dealin {
            3
        } else if self.hockshop_melon {
            4
        } else if self.hockshop_exhibit {
            5
        } else {
            0
        };
        let settings = self.hockshop_settings_group.map(|group| {
            (
                group,
                if group == 3 {
                    shop.strategy
                } else {
                    shop.modifiers()[group]
                },
            )
        });
        self.ui
            .with_ui_host(|ui| {
                self.status_renderer
                    .inner::<Pal3StatusRenderer>()
                    .paint_hockshop(
                        ui,
                        i32::from(flags),
                        self.hockshop_invest,
                        sale,
                        &items,
                        state.hockshop_investment(),
                        self.hockshop_invest_selected,
                        state.money(),
                        settings,
                        self.hockshop_notice.is_none(),
                    )
            })
            .unwrap_or(-1)
    }
    fn render_deal(&self) -> Option<DealAction> {
        let config = self.deal_config.as_ref();
        let pal3a = self.menu_state.is_pal3a();
        let data = self.asset_mgr.stats_data();
        let state = self.global_state.persistent_state();
        let ids: Vec<_> = if self.deal_sale {
            state
                .inventory()
                .stacks()
                .iter()
                .filter_map(|stack| {
                    let item = data.item(stack.id)?;
                    (stack.count > 0 && self.deal_category.contains(item, pal3a))
                        .then_some(stack.id)
                })
                .collect()
        } else {
            config
                .into_iter()
                .flat_map(|config| config.equip.iter().chain(&config.prop))
                .filter_map(|&id| u32::try_from(id).ok())
                .collect()
        };
        let mut rows = Vec::with_capacity(ids.len());
        let mut seen = HashSet::with_capacity(ids.len());
        for id in ids {
            let Some(item) = data
                .item(id)
                .filter(|item| item.price >= 0 && seen.insert(id))
            else {
                continue;
            };
            let owned = state.inventory().quantity(id);
            let equipment_stock =
                !self.deal_sale && config.is_some_and(|config| config.equip.contains(&(id as i32)));
            let reserved = owned.saturating_add(self.deal_cart.quantity(id));
            rows.push(DealRow {
                item,
                owned,
                equipment_stock,
                price: if self.deal_sale {
                    item.price / 2
                } else {
                    item.price
                },
                limit: if self.deal_sale {
                    commands::DealConfig::sell_limit(state.money(), item.price / 2, owned)
                } else if !pal3a && equipment_stock {
                    // PAL3 0x45b8c3: equipment Buy caps the draft by bag space.
                    commands::DealConfig::bag_capacity(reserved)
                } else {
                    commands::DealConfig::buy_limit(state.money(), item.price, reserved)
                },
            });
        }
        let party: Vec<_> = if self.deal_sale {
            Vec::new()
        } else {
            state
                .party()
                .members()
                .filter_map(|role| {
                    let character = state.stats().character(role)?;
                    Some(DealEquipmentRole {
                        role: role as usize,
                        worn: std::array::from_fn(|slot| {
                            self.deal_cart
                                .staged(role as usize, slot)
                                .or(character.equipment()[slot])
                                .and_then(|id| data.item(id))
                        }),
                    })
                })
                .collect()
        };
        let view = DealView {
            rows: &rows,
            party: &party,
            selected: self.deal_selected.and_then(|id| u32::try_from(id).ok()),
            quantity: self.deal_quantity,
            selling: self.deal_sale,
            category: self.deal_category,
            can_bargain: config.is_some_and(|config| config.dk != 0),
            offer_floor: self.deal_offer_floor,
            offer_dialogue: self
                .deal_offer_dialogue
                .as_ref()
                .and_then(commands::DealOfferDialogue::page),
            merchant: config.map_or("", |config| config.merchant_name.as_str()),
            money: state.money(),
            cart: (!self.deal_sale).then(|| DealCartView {
                lines: self.deal_cart.lines(),
                total: self.deal_cart.total(&data),
                mode: self.deal_cart_mode,
                equip_available: match self.deal_cart_mode {
                    DealCartMode::Prompt(id) | DealCartMode::Targets(id) => {
                        self.deal_cart.unassigned(id) > 0
                    }
                    _ => false,
                },
            }),
        };
        let renderer = self.status_renderer.inner::<Pal3StatusRenderer>();
        renderer.prepare_deal(pal3a);
        self.ui
            .with_ui_host(|ui| renderer.render_deal(ui, &self.menu_state, view))
            .flatten()
    }

    pub(crate) fn update_deal(&mut self, escape: bool) {
        if escape && !matches!(self.deal_cart_mode, DealCartMode::EquipUnavailable(_)) {
            if self.deal_offer_dialogue.is_some() {
                return;
            }
            if self.deal_offer_floor.take().is_none() {
                match self.deal_cart_mode {
                    DealCartMode::Shop if !self.deal_cart.lines().is_empty() => {
                        self.clear_deal_cart()
                    }
                    DealCartMode::Shop => self.set_deal(false),
                    _ => self.deal_cart_mode = DealCartMode::Shop,
                }
            }
            return;
        }
        match self.render_deal() {
            Some(DealAction::Select(id)) => self.select_deal_item(id as i32),
            Some(DealAction::BuyQuantity {
                id,
                quantity,
                at_capacity,
            }) => {
                self.select_deal_item(id as i32);
                self.deal_quantity = quantity;
                self.play_deal_quantity_cue(at_capacity);
            }
            Some(DealAction::SellQuantity {
                id,
                quantity,
                at_boundary,
            }) => {
                self.select_deal_item(id as i32);
                self.deal_quantity = quantity;
                self.play_deal_quantity_cue(at_boundary);
            }
            Some(DealAction::Trade(id, quantity)) => {
                self.select_deal_item(id as i32);
                if self.deal_sale {
                    if self.sell_selected_deal_item(quantity).is_some() {
                        self.deal_quantity = 1;
                        if self
                            .global_state
                            .persistent_state()
                            .inventory()
                            .quantity(id)
                            == 0
                        {
                            self.deal_selected = None;
                        }
                    }
                } else if self
                    .deal_config
                    .as_ref()
                    .is_some_and(|config| config.equip.contains(&(id as i32)))
                {
                    self.stage_deal_item(id, quantity);
                } else {
                    if self.buy_selected_deal_item(-1, quantity).is_some() {
                        self.deal_quantity = 1;
                    }
                    if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
                        log::warn!(
                            "Cannot play Shop Property Buy confirmation sound wa001: {error}"
                        );
                    }
                }
            }
            Some(DealAction::Bargain(id, discount)) => {
                self.select_deal_item(id as i32);
                self.bargain_deal(discount);
            }
            Some(DealAction::CloseOffer) => {
                self.deal_offer_floor = None;
            }
            Some(DealAction::AdvanceOfferDialogue) => self.advance_deal_offer_dialogue(),
            Some(DealAction::CartMode(mode)) => {
                if self.menu_state.is_pal3a()
                    && matches!(mode, DealCartMode::EquipUnavailable(_))
                    && let Err(error) = self.global_state.play_sound_with_count("wa001", 1)
                {
                    log::warn!("Cannot play Shop Equip confirmation sound wa001: {error}");
                }
                self.deal_cart_mode = mode;
            }
            Some(DealAction::CartReduce(id)) => self.reduce_deal_item(id),
            Some(DealAction::CartEquip(role, slot, id)) => {
                let data = self.asset_mgr.stats_data();
                if self.deal_cart.equip(
                    &self.global_state.persistent_state(),
                    &data,
                    role,
                    slot,
                    id,
                ) {
                    self.deal_cart_mode = DealCartMode::Shop;
                } else {
                    self.show_mechanism_notice("无法装备此物品。".to_owned());
                }
            }
            Some(DealAction::CartCheckout) => {
                self.settle_deal_cart(-1, true);
            }
            Some(DealAction::CartCheckoutThenAdjust { id, add }) => {
                self.settle_deal_cart(-1, true);
                if add {
                    self.stage_deal_item(id, 1);
                } else {
                    self.reduce_deal_item(id);
                }
            }
            Some(DealAction::CartOffer) => {
                if !self.deal_cart.lines().is_empty() {
                    self.open_deal_offer();
                }
            }
            Some(DealAction::CartBargain(tier)) => {
                if let Some(floor) = self.deal_offer_floor {
                    self.bargain_equipment_offer(tier, floor);
                }
            }
            Some(DealAction::CartCancel) => {
                self.clear_deal_cart();
                self.show_deal_cancel_notice();
            }
            Some(DealAction::SaleTab(category))
                if self.deal_sale && category != self.deal_category =>
            {
                self.deal_category = category;
                self.deal_selected = None;
                self.deal_quantity = 1;
                self.status_renderer
                    .inner::<Pal3StatusRenderer>()
                    .reset_deal();
            }
            Some(DealAction::SaleTab(_)) => {}
            Some(DealAction::SwitchSide) if self.deal_sale => self.enter_deal_buy(true),
            Some(DealAction::SwitchSide) => self.enter_deal_sale(),
            Some(DealAction::CancelSelection) => self.cancel_deal(),
            Some(exit @ (DealAction::ExitSale | DealAction::Leave)) => {
                if exit == DealAction::ExitSale {
                    self.enter_deal_buy(false);
                } else {
                    self.set_deal(false);
                }
                if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
                    log::warn!("Cannot play Shop Exit sound wa001: {error}");
                }
            }
            None => {}
        }
    }

    fn clear_deal_cart(&mut self) {
        self.deal_cart = Default::default();
        self.deal_cart_mode = DealCartMode::Shop;
        self.deal_offer_floor = None;
        self.deal_offer_dialogue = None;
        self.deal_quantity = 1;
    }

    fn open_deal_offer(&mut self) {
        if self.menu_state.is_pal3a()
            || self
                .deal_config
                .as_ref()
                .is_none_or(|config| config.dk == 0)
        {
            return;
        }
        match commands::DealOfferDialogue::intro(self.asset_mgr.vfs()) {
            Ok(dialogue) => self.deal_offer_dialogue = Some(dialogue),
            Err(error) => {
                log::warn!("Cannot load PAL3 bargaining introduction: {error}");
                self.deal_offer_floor = Some(0);
            }
        }
    }

    fn advance_deal_offer_dialogue(&mut self) {
        let Some(after) = self
            .deal_offer_dialogue
            .as_mut()
            .and_then(commands::DealOfferDialogue::advance)
        else {
            return;
        };
        self.deal_offer_dialogue = None;
        match after {
            commands::DealOfferAfter::Close => {}
            commands::DealOfferAfter::Resume(floor) => self.deal_offer_floor = Some(floor),
            commands::DealOfferAfter::CancelCart => self.clear_deal_cart(),
        }
    }

    fn stage_deal_item(&mut self, id: u32, count: i32) {
        let owned = self
            .global_state
            .persistent_state()
            .inventory()
            .quantity(id);
        let capacity =
            commands::DealConfig::bag_capacity(owned.saturating_add(self.deal_cart.quantity(id)));
        let pal3a = self.menu_state.is_pal3a();
        if count <= 0 || (pal3a && count > capacity) {
            self.show_mechanism_notice("无法加入购物清单。".to_owned());
            return;
        }
        let data = self.asset_mgr.stats_data();
        let Some(item) = data.item(id) else {
            self.show_mechanism_notice("无法加入购物清单。".to_owned());
            return;
        };
        let equipment = (7..=11).contains(&item.category);
        if !pal3a {
            let capped = count >= capacity;
            self.play_deal_quantity_cue(capped);
            if capped {
                // Same localized record as PAL3's synthesis bag-full branch.
                self.show_mechanism_notice("道具栏巳满".to_owned());
            }
        }
        let added = count.min(capacity);
        if added > 0 {
            self.deal_cart.add(id, added);
        }
        self.deal_cart_mode = if equipment && self.deal_cart.quantity(id) > 0 {
            DealCartMode::Prompt(id)
        } else {
            DealCartMode::Shop
        };
        self.deal_quantity = 1;
    }

    fn reduce_deal_item(&mut self, id: u32) {
        self.deal_cart.remove_one(id);
        if !self.menu_state.is_pal3a() {
            self.play_deal_quantity_cue(self.deal_cart.quantity(id) == 0);
        }
    }

    fn play_deal_quantity_cue(&mut self, at_boundary: bool) {
        let cue = if at_boundary { "wa004" } else { "wa005" };
        if let Err(error) = self.global_state.play_sound_with_count(cue, 1) {
            log::warn!("Cannot play Shop quantity sound {cue}: {error}");
        }
    }

    fn settle_deal_cart(&mut self, discount: i32, normal_notice: bool) -> bool {
        let Some(config) = self.deal_config.as_ref() else {
            return false;
        };
        let data = self.asset_mgr.stats_data();
        let paid = self
            .deal_cart
            .settle(
                config,
                &mut self.global_state.persistent_state_mut(),
                &data,
                discount,
            )
            .is_some();
        let text = if !normal_notice {
            None
        } else if !paid {
            Some(config.dialogue("noenoughmoney").unwrap_or("无法完成交易。"))
        } else {
            let key = if self.deal_harsh {
                "harshtalkbuy"
            } else {
                "normalacpttalk"
            };
            config.dialogue(key)
        }
        .map(str::to_owned);
        if paid {
            self.clear_deal_cart();
            self.deal_quantity = 1;
            self.deal_harsh = false;
        }
        if let Some(text) = text {
            self.show_mechanism_notice(text);
        }
        paid
    }

    fn select_deal_item(&mut self, item: i32) {
        if self.deal_selected != Some(item) {
            self.deal_quantity = 1;
        }
        self.deal_selected = Some(item);
    }

    fn buy_selected_deal_item(&mut self, discount: i32, quantity: i32) -> Option<i32> {
        let item = self.deal_selected?;
        let config = self.deal_config.as_ref()?;
        let data = self.asset_mgr.stats_data();
        let notice = |key: &str| config.fields.get(key).cloned();
        let success = notice("normalacpttalk");
        let failure = notice("noenoughmoney");
        let harsh = self.deal_harsh.then(|| notice("harshtalkbuy")).flatten();
        let price = config.buy(
            &mut self.global_state.persistent_state_mut(),
            &data,
            item,
            discount,
            quantity,
        );
        if let Some(text) = harsh.or_else(|| if price.is_some() { success } else { failure }) {
            self.show_mechanism_notice(text);
        }
        if price.is_some() {
            self.deal_harsh = false;
        }
        price
    }

    fn sell_selected_deal_item(&mut self, quantity: i32) -> Option<i32> {
        let item = self.deal_selected?;
        let data = self.asset_mgr.stats_data();
        commands::DealConfig::sell(
            &mut self.global_state.persistent_state_mut(),
            &data,
            item,
            quantity,
        )
    }

    fn bargain_deal(&mut self, discount: i32) -> Option<commands::BargainOutcome> {
        let config = self.deal_config.as_ref()?.clone();
        let outcome = config.bargain(
            discount,
            self.deal_refusals,
            &mut self.deal_rng,
            &mut || i32::from(self.global_state.next_chest_rng()),
        )?;
        if outcome == commands::BargainOutcome::Refused
            || outcome == commands::BargainOutcome::Forced
        {
            self.deal_refusals += 1;
        }
        if outcome == commands::BargainOutcome::Harsh {
            self.deal_harsh = true;
        }
        let variant = (self.global_state.next_chest_rng() % 2) as usize;
        let text = config
            .harsh
            .get(discount as usize)
            .and_then(|harsh| match outcome {
                commands::BargainOutcome::Accepted => Some(harsh.accept_talk[variant].clone()),
                commands::BargainOutcome::Refused => Some(harsh.refuse_talk[variant].clone()),
                commands::BargainOutcome::Forced => Some(harsh.force_accept_to[variant].clone()),
                commands::BargainOutcome::Harsh => Some(harsh.harsh_talk[variant].clone()),
            });
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.show_mechanism_notice(text);
        }
        if outcome == commands::BargainOutcome::Accepted {
            self.buy_selected_deal_item(discount, 1);
        }
        Some(outcome)
    }

    fn bargain_equipment_offer(
        &mut self,
        tier: i32,
        floor: i32,
    ) -> Option<commands::BargainOutcome> {
        use commands::{BargainOutcome, DealOfferResult};
        if self.menu_state.is_pal3a() || !(floor..5).contains(&tier) {
            return None;
        }
        let config = self.deal_config.as_ref()?.clone();
        let data = self.asset_mgr.stats_data();
        let total = self.deal_cart.total(&data)?;
        let money = self.global_state.persistent_state().money();
        let result = config.roll_equipment_offer(
            total,
            money,
            tier,
            self.deal_refusals,
            &mut self.deal_rng,
            &mut || i32::from(self.global_state.next_chest_rng()),
        )?;
        let outcome = match result {
            DealOfferResult::Unaffordable => None,
            DealOfferResult::Rolled(outcome) => {
                if matches!(outcome, BargainOutcome::Refused | BargainOutcome::Forced) {
                    self.deal_refusals += 1;
                }
                if outcome == BargainOutcome::Harsh {
                    self.deal_harsh = true;
                }
                Some(outcome)
            }
        };
        let discount = match outcome {
            Some(BargainOutcome::Accepted) => Some(tier),
            Some(BargainOutcome::Forced) => Some(-1),
            _ => None,
        };
        let paid = discount.is_some_and(|discount| self.settle_deal_cart(discount, false));
        let variant = if paid
            || matches!(
                outcome,
                Some(BargainOutcome::Refused | BargainOutcome::Harsh)
            ) {
            (self.global_state.next_chest_rng() % 2) as usize
        } else {
            0
        };
        self.deal_offer_floor = None;
        self.deal_offer_dialogue = config.equipment_offer_reply(result, tier, variant, paid, floor);
        if self
            .deal_offer_dialogue
            .as_ref()
            .is_some_and(|reply| reply.page().is_none())
        {
            self.advance_deal_offer_dialogue();
        }
        outcome
    }
    pub(crate) fn update_smelting_screen(&mut self, dt: f32, escape: bool) -> Option<u32> {
        use crate::openpal3::ui::smelting::SmeltingView;
        let data = self.asset_mgr.stats_data();
        let preview = match self.smelting.phase {
            SmeltingPhase::Result { recipe, .. } => self
                .menu_state
                .item_preview_texture(recipe.output as i32, false),
            _ => 0,
        };
        let action = {
            let state = self.global_state.persistent_state();
            self.ui
                .with_ui_host(|ui| {
                    self.status_renderer
                        .inner::<Pal3StatusRenderer>()
                        .render_smelting(
                            ui,
                            SmeltingView {
                                session: &self.smelting,
                                data: &data,
                                inventory: state.inventory(),
                                preview,
                            },
                        )
                })
                .flatten()
        };
        let action = if escape {
            Some(SmeltingAction::Exit)
        } else {
            action
        };
        let mut state = self.global_state.persistent_state_mut();
        if matches!(self.smelting.phase, SmeltingPhase::Heating { .. }) {
            self.smelting.advance(dt, state.inventory_mut());
            return None;
        }
        let action = action?;
        if action == SmeltingAction::OpenList {
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .reset_smelting();
        }
        self.smelting.apply(action, &data, state.inventory_mut())
    }

    pub(crate) fn set_kill_flyer(&mut self, active: bool) {
        if active && self.kill_flyer.is_none() {
            let hp = self
                .global_state
                .persistent_state()
                .stats()
                .character(0)
                .map(|character| character.current().hp)
                .unwrap_or(0);
            self.kill_flyer_cost = crate::openpal3::states::stats::kill_flyer_cost(hp);
        }
        self.kill_flyer = active.then_some(false);
    }
    pub(crate) fn kill_flyer(&self) -> Option<bool> {
        self.kill_flyer
    }
    pub(crate) fn start_kill_flyer(&mut self) {
        if self.kill_flyer == Some(false) {
            self.kill_flyer = Some(true);
        }
    }
    pub(crate) fn render_kill_flyer(&self, started: bool) -> bool {
        self.ui
            .with_ui_host(|ui| self.status_renderer.render_kill_flyer(ui.clone(), started))
            .unwrap_or(false)
    }

    pub(crate) fn settle_kill_flyer(&mut self) {
        if self.kill_flyer.is_none() {
            return;
        }
        let score = self.status_renderer.kill_flyer_score();
        let data = self.asset_mgr.stats_data();
        let mut persistent = self.global_state.persistent_state_mut();
        persistent.add_money(score);
        if let Some(character) = persistent.stats().character(0) {
            let hp = crate::openpal3::states::stats::kill_flyer_remaining_hp(
                character.current().hp,
                self.kill_flyer_cost,
            );
            persistent.stats_mut().set_resource(
                0,
                crate::openpal3::states::stats::Resource::Hp,
                hp,
                &data,
            );
        }
        self.kill_flyer = None;
    }

    pub fn request_hide_and_seek_entry(&mut self) {
        self.pending_hide_and_seek_entry = true;
    }

    pub(crate) fn request_encampment(&mut self, operand: i32) {
        self.pending_encampment = Some(operand);
    }
    pub(crate) fn take_encampment(&mut self) -> Option<i32> {
        self.pending_encampment.take()
    }
    pub(crate) fn encampment_pending(&self) -> bool {
        self.pending_encampment.is_some()
    }
    pub(crate) fn set_encampment_active(&mut self, active: bool) {
        self.encampment_active = active;
    }
    pub(crate) fn encampment_active(&self) -> bool {
        self.encampment_active
    }
    pub(crate) fn request_row(&mut self, id: i32, proc: i32) {
        if matches!(id, 0 | 1) {
            self.row_stage = id;
        }
        self.pending_row = Some((self.row_stage, proc));
    }
    pub(crate) fn request_row_screen(&mut self) {
        self.pending_row = Some((self.row_stage, 0));
    }
    pub(crate) fn take_row(&mut self) -> Option<(i32, i32)> {
        self.pending_row.take()
    }
    pub(crate) fn set_row_active(&mut self, active: bool, proc: i32) {
        self.row_active = active;
        self.row_proc = active.then_some(proc);
    }
    pub(crate) fn row_active(&self) -> bool {
        self.row_active
    }
    pub(crate) fn row_proc(&self) -> Option<i32> {
        self.row_proc
    }
    pub(crate) fn render_row_hud(
        &self,
        hp: i32,
        modal_text: Option<&str>,
        is_intro: bool,
        confirm_key: bool,
    ) -> bool {
        self.ui
            .with_ui_host(|ui| {
                self.status_renderer
                    .inner::<crate::openpal3::ui::Pal3StatusRenderer>()
                    .render_row_hud(ui, hp, modal_text, is_intro, confirm_key)
            })
            .unwrap_or(false)
    }

    pub(crate) fn render_hide_and_seek_hud(&self, remaining: i32, elapsed: f32) {
        self.ui
            .with_ui_host(|ui| crate::openpal3::ui::draw_hide_and_seek_hud(ui, remaining, elapsed));
    }

    pub(crate) fn start_chat_rest(&mut self, rest: commands::ChatRestState) {
        self.chat_rest = Some(rest);
    }

    pub(super) fn chat_rest_open(&self) -> bool {
        self.chat_rest.is_some()
    }

    pub(crate) fn open_world_map(&mut self) {
        if self.world_map.is_some() {
            return;
        }
        match self.asset_mgr.load_big_map_sce() {
            Ok(sce) => {
                let game = self.asset_mgr.game();
                world_map::apply_activation_options(
                    game,
                    &mut self.global_state.persistent_state_mut(),
                );
                let mut map = world_map::WorldMapState::new(sce, game);
                map.set_current_scene(self.global_state.persistent_state().scene_name().as_deref());
                if let Some(uploader) = &self.field_ui_uploader {
                    map.set_uploader(uploader.clone());
                }
                self.world_map = Some(map);
                if self.status_renderer.is_menu_open() {
                    self.status_renderer.set_menu_open(false);
                }
                self.global_state.set_adv_input_enabled(false);
            }
            Err(error) => log::warn!("Cannot load PAL3-family world map: {error:#}"),
        }
    }

    pub fn world_map_open(&self) -> bool {
        self.world_map.is_some()
    }

    pub(crate) fn set_field_ui_uploader(
        &mut self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        if let Some(map) = &mut self.world_map {
            map.set_uploader(uploader.clone());
        }
        self.field_ui_uploader = Some(uploader);
    }

    pub(crate) fn close_world_map(&mut self) {
        self.world_map = None;
    }

    pub fn choose_world_map(&mut self, selection: &str) -> Result<(), String> {
        let Some(map) = self.world_map.as_mut() else {
            return Err("PAL3 world map is not open".into());
        };
        let state = self.global_state.persistent_state();
        map.choose(selection, |id| state.big_map_option(id))
    }

    pub(crate) fn update_world_map(&mut self, delta: f32) {
        use world_map::WorldMapChoice;
        let Some(map) = self.world_map.as_mut() else {
            return;
        };
        let (choice, arrival) = {
            let state = self.global_state.persistent_state();
            let option = |id| state.big_map_option(id);
            map.prepare_artwork(&self.asset_mgr);
            let choice = map.advance(self.ui.ui(), &self.asset_mgr, delta, option);
            let arrival = match choice {
                None | Some(WorldMapChoice::ConfirmationAnswered) => {
                    map.advance_spirit(delta, &option)
                }
                _ => None,
            };
            map.render_artwork(&self.ui, &option);
            (choice, arrival)
        };
        let proc = match choice {
            Some(WorldMapChoice::Cancel) => {
                self.world_map = None;
                return;
            }
            Some(WorldMapChoice::Destination(proc)) => Some(proc),
            Some(WorldMapChoice::ConfirmationAnswered) => {
                if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
                    log::warn!("Cannot play PAL3-family world-map answer sound wa001: {error}");
                }
                arrival
            }
            None => arrival,
        };
        if let Some(proc) = proc {
            let sce = self.world_map.take().unwrap().sce.clone();
            if self
                .context
                .spawn_instance_from_sce(sce, proc, true, &mut self.global_state)
                .is_none()
            {
                log::warn!("PAL3 world-map destination procedure {proc} unavailable");
            }
        }
    }

    pub(crate) fn update_compose_donate(&mut self) -> bool {
        let Some(session) = &mut self.compose_donate else {
            return false;
        };
        let data = self.asset_mgr.stats_data();
        let ui = self.ui.ui();
        draw_inn_curtain(ui, 129. / 255.);
        if let Some(engine) = self.global_state.rendering_engine() {
            session.render_carousel(ui, &self.asset_mgr, &mut *engine.borrow_mut());
        }
        if self.ui.texture_resolver().is_some_and(|textures| {
            session.draw_art(
                ui,
                &data,
                &self.global_state.persistent_state(),
                &mut *textures.borrow_mut(),
            )
        }) {
            self.compose_donate = None;
            return true;
        }
        let frame = session.update(ui, &data, &mut self.global_state.persistent_state_mut());
        if let Some(cue) = frame.cue {
            self.play_compose_donate_cue(cue);
        }
        if frame.close {
            self.compose_donate = None;
        }
        true
    }

    fn play_compose_donate_cue(&mut self, cue: &str) {
        if let Err(error) = self.global_state.play_sound_with_count(cue, 1) {
            log::warn!("Cannot play PAL3A Compose/Donate sound {cue}: {error}");
        }
    }

    pub(crate) fn draw_inn_transition(&self) -> bool {
        if self.compose_donate.is_some() {
            draw_inn_curtain(self.ui.ui(), 129. / 255.);
            return true;
        }
        let Some(rest) = &self.chat_rest else {
            return false;
        };
        if self.asset_mgr.game() == crate::GameType::PAL3A
            && let Some(alpha) = rest.pal3a_curtain()
        {
            draw_inn_curtain(self.ui.ui(), alpha);
        }
        rest.transitioning()
    }

    pub(crate) fn update_chat_rest(&mut self, delta: f32) {
        let Some(rest) = &mut self.chat_rest else {
            return;
        };
        let pad = radiance::ui::UiPadInput::read(&*self.input_engine.borrow());
        if let Some(text) = rest.rest_dialogue() {
            let renderer = &self.dialog_renderer;
            self.ui
                .with_ui_host(|host| renderer.render_dialog(host.clone(), text, delta));
            rest.advance_rest_dialogue(self.ui.ui(), pad.confirm, || renderer.advance_page());
            return;
        }
        let context = &self.context;
        let game = self.asset_mgr.game();
        let ui = self.ui.ui();
        let action = rest.render(|view, state| {
            self.ui
                .with_ui_host(|host| {
                    self.status_renderer
                        .inner::<Pal3StatusRenderer>()
                        .render_inn(host, ui, game, view, state, pad)
                })
                .flatten()
        });
        let event = {
            let state = self.global_state.persistent_state();
            rest.advance_panel(ui, game, &state, action).or_else(|| {
                rest.advance_transition(
                    delta,
                    ui.time(),
                    self.fast_forward,
                    game,
                    &state,
                    &mut self.fades.borrow_mut(),
                    |id| context.is_instance_alive(id),
                )
            })
        };
        let Some(event) = event else { return };
        use commands::ChatRestEvent;
        if let Some(sound) = event.sound(self.asset_mgr.game()) {
            if let Err(error) = self.global_state.play_sound_with_count(sound, 1) {
                log::warn!("Cannot play inn sound {sound}: {error}");
            }
        }
        match event {
            ChatRestEvent::OpenPricePrompt => (),
            ChatRestEvent::BeginRestDialogue => {
                self.begin_dialog();
                let text = self
                    .chat_rest
                    .as_ref()
                    .and_then(|rest| rest.rest_dialogue())
                    .unwrap();
                let renderer = &self.dialog_renderer;
                self.ui
                    .with_ui_host(|host| renderer.render_dialog(host.clone(), text, 0.));
            }
            ChatRestEvent::Close | ChatRestEvent::Declined => self.chat_rest = None,
            ChatRestEvent::Chat(proc) | ChatRestEvent::NotEnough(proc) => {
                if proc != 0 {
                    self.context
                        .spawn_instance(proc, false, &mut self.global_state);
                }
                self.chat_rest = None;
            }
            ChatRestEvent::ScriptedRest(proc) => {
                if self
                    .context
                    .spawn_instance(proc, false, &mut self.global_state)
                    .is_none()
                {
                    log::warn!("PAL3A scripted inn rest procedure {proc} unavailable");
                }
                self.chat_rest = None;
            }
            ChatRestEvent::Enough(proc) => {
                let id = (proc != 0)
                    .then(|| {
                        self.context
                            .spawn_instance(proc, false, &mut self.global_state)
                    })
                    .flatten();
                if let Some(id) = id {
                    self.chat_rest.as_mut().unwrap().wait_for_enough(id);
                } else {
                    if proc != 0 {
                        log::warn!("Inn rest procedure {proc} unavailable; cancelling paid rest");
                    }
                    self.chat_rest = None;
                }
            }
            ChatRestEvent::ComposeDonate => {
                use crate::openpal3::compose_donate::{GREETING_CUE, Session};
                let result = Session::open(
                    self.asset_mgr.vfs(),
                    &self.asset_mgr.stats_data(),
                    &mut self.global_state.persistent_state_mut(),
                );
                match result {
                    Ok(mut session) => {
                        let status = self
                            .status_renderer
                            .inner::<crate::openpal3::ui::Pal3StatusRenderer>();
                        session.load_art(
                            self.asset_mgr.vfs(),
                            status.atlas(),
                            self.field_ui_uploader.as_ref(),
                        );
                        session.load_carousel(&self.asset_mgr);
                        self.compose_donate = Some(session);
                        self.play_compose_donate_cue(GREETING_CUE);
                    }
                    Err(error) => log::warn!("Cannot open PAL3A Compose/Donate: {error:#}"),
                }
            }
            ChatRestEvent::Settle(price) => {
                let data = self.asset_mgr.stats_data();
                self.global_state
                    .persistent_state_mut()
                    .settle_inn_rest(&data, price);
                self.chat_rest
                    .as_mut()
                    .unwrap()
                    .start_reveal(&mut self.fades.borrow_mut());
            }
            ChatRestEvent::AfterReveal(proc) => {
                let id = (proc != 0)
                    .then(|| {
                        self.context
                            .spawn_instance(proc, false, &mut self.global_state)
                    })
                    .flatten();
                if let Some(id) = id.filter(|_| game == crate::GameType::PAL3A) {
                    self.chat_rest.as_mut().unwrap().wait_for_after_rest(id);
                } else {
                    self.chat_rest = None;
                }
            }
        }
    }

    pub(crate) fn request_ghost_hunt_entry(&mut self) {
        self.pending_ghost_hunt_entry = true;
    }

    pub(crate) fn take_ghost_hunt_entry(&mut self) -> bool {
        std::mem::take(&mut self.pending_ghost_hunt_entry)
    }

    pub(crate) fn set_emote_uploader(
        &mut self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        self.emotion_marks.set_uploader(uploader);
    }

    pub(crate) fn set_weather_uploader(
        &mut self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        self.weather.set_uploader(uploader);
    }

    pub(crate) fn set_screen_frame_uploader(
        &mut self,
        uploader: radiance_scripting::services::sprite::SpriteUploader,
    ) {
        self.screen_frame.set_uploader(uploader);
    }

    pub(super) fn render_screen_effects(&mut self) {
        let effects = self.global_state.persistent_state().screen_effects();
        #[cfg(not(vita))]
        if let Some(engine) = self.global_state.rendering_engine() {
            Pal3ScreenBump::set_enabled(&mut *engine.borrow_mut(), effects.effect);
        }
        self.screen_frame
            .render(&self.ui, &self.asset_mgr, effects.frame);
    }

    pub(crate) fn render_weather(
        &mut self,
        frame_time: std::time::Instant,
        camera: &radiance::scene::Camera,
    ) {
        let flags = self.global_state.persistent_state().weather();
        if !flags.snow && !flags.rain {
            return;
        }
        let mut graphics = self.asset_mgr.weather_graphics().borrow_mut();
        let now = graphics.elapsed_at(frame_time);
        graphics.advance(now, flags);
        #[cfg(not(vita))]
        let mut gpu = false;
        #[cfg(vita)]
        let gpu = false;
        #[cfg(vita)]
        let _ = camera;
        #[cfg(not(vita))]
        if let Some(engine) = self.global_state.rendering_engine() {
            let draws = self
                .weather
                .gpu_draws(&graphics, &self.asset_mgr, camera, flags);
            gpu = engine.borrow_mut().submit_quads(draws).is_ok();
        }
        if !gpu {
            self.weather.render(&self.ui, &self.asset_mgr, flags, now);
        }
    }

    pub(crate) fn advance_emotes(&mut self, scenes: &ComRc<ISceneManager>, dt: f32) {
        if !self.global_state.story_battle().suspended() {
            self.emotion_marks.advance(scenes.scene(), dt);
        }
    }

    pub(crate) fn draw_emotes(&mut self, scenes: &ComRc<ISceneManager>) {
        if !self.global_state.story_battle().suspended()
            && !self.status_renderer.is_menu_open()
            && let Some(scene) = scenes.scene()
        {
            self.emotion_marks.draw(&scene, &self.ui, &self.asset_mgr);
        }
    }

    pub fn take_hide_and_seek_entry(&mut self) -> bool {
        std::mem::replace(&mut self.pending_hide_and_seek_entry, false)
    }

    pub fn request_appraisal_entry(&mut self) {
        self.pending_appraisal_entry = true;
    }

    pub fn has_pending_appraisal_entry(&self) -> bool {
        self.pending_appraisal_entry
    }

    pub fn take_appraisal_entry(&mut self) -> bool {
        std::mem::replace(&mut self.pending_appraisal_entry, false)
    }

    pub fn appraisal_active(&self) -> bool {
        self.appraisal_active
    }

    pub fn set_appraisal_active(&mut self, active: bool) {
        self.appraisal_active = active;
    }

    pub fn request_skiing_entry(&mut self, after_proc_id: i32) {
        self.pending_skiing_entry = Some(after_proc_id);
    }

    pub fn has_pending_skiing_entry(&self) -> bool {
        self.pending_skiing_entry.is_some()
    }

    pub fn take_pending_skiing_entry(&mut self) -> Option<i32> {
        self.pending_skiing_entry.take()
    }

    pub fn is_skiing_active(&self) -> bool {
        self.skiing_active
    }

    pub fn set_skiing_active(&mut self, active: bool) {
        self.skiing_active = active;
    }

    pub fn global_state(&self) -> &GlobalState {
        &self.global_state
    }

    pub fn global_state_mut(&mut self) -> &mut GlobalState {
        &mut self.global_state
    }

    pub fn context_mut(&mut self) -> &mut SceExecutionContext {
        &mut self.context
    }

    pub fn context_and_global_mut(&mut self) -> (&mut SceExecutionContext, &mut GlobalState) {
        (&mut self.context, &mut self.global_state)
    }

    pub fn context(&self) -> &SceExecutionContext {
        &self.context
    }

    pub(super) fn fop_state_mut(&mut self) -> &mut FopState {
        self.context.current_proc_context_mut().fop_state_mut()
    }

    pub fn input(&self) -> Ref<'_, dyn InputEngine> {
        self.input_engine.borrow()
    }

    pub fn audio_engine(&self) -> &Rc<dyn AudioEngine> {
        &self.audio_engine
    }

    pub fn run_mode(&self) -> i32 {
        self.context.run_mode()
    }

    pub fn set_run_mode(&mut self, run_mode: i32) {
        self.context.set_run_mode(run_mode);
    }

    /// Whether the agent-server fast-forward mode is active this frame.
    /// SCE commands consult this to skip input-blocked waits (dialog /
    /// movie) and to collapse timed tweens to their final state.
    pub fn fast_forward(&self) -> bool {
        self.fast_forward
    }

    /// Set by `AdventureDirector` once per frame from the agent bridge.
    pub fn set_fast_forward(&mut self, fast_forward: bool) {
        self.fast_forward = fast_forward;
    }

    pub fn curtain(&self) -> f32 {
        self.curtain
    }

    pub fn set_curtain(&mut self, curtain: f32) {
        let curtain = if curtain > 1. {
            1.
        } else if curtain < -1. {
            -1.
        } else {
            curtain
        };
        self.curtain = curtain;
    }

    pub(crate) fn poll_native_fade(&self, wait: &mut fade::FadeWait) -> Option<bool> {
        (self.asset_mgr.game().is_pal3_family()).then(|| wait.poll(&mut self.fades.borrow_mut()))
    }

    pub(crate) fn finish_native_fades(&self, delta_sec: Option<f32>, draw: bool) {
        if !self.asset_mgr.game().is_pal3_family() {
            return;
        }
        let curtain = self.fades.borrow_mut().frame(
            delta_sec,
            draw && !self.global_state.story_battle().suspended(),
            self.fast_forward(),
        );
        if let Some(curtain) = curtain {
            self.render_curtain_value(curtain);
        }
    }

    pub fn ext_mut(&mut self) -> &mut HashMap<String, Box<dyn Any>> {
        &mut self.ext
    }

    pub fn asset_mgr(&self) -> &Rc<AssetManager> {
        &self.asset_mgr
    }

    pub(super) fn get_next_cmd_for_instance(
        &mut self,
        id: vm::ScriptInstanceId,
    ) -> Option<Box<dyn SceCommand>> {
        self.context
            .get_next_cmd_for_instance(id, &mut self.global_state)
    }

    pub fn call_proc(&mut self, proc_id: u32) {
        self.context.call_proc(proc_id, &mut self.global_state);
    }

    pub fn try_call_proc_by_name(&mut self, proc_name: &str) {
        self.context
            .try_call_proc_by_name(proc_name, &mut self.global_state);
    }

    pub fn begin_dialog(&self) {
        self.dialog_renderer.begin_dialog();
    }

    /// Compose the dialog panel for this frame: drive the renderer's
    /// `render_dialog` with the markup-bearing `text` inside a mid-frame
    /// imgui scope. Mirrors the legacy `DialogBox::draw`.
    pub fn render_dialog(&mut self, text: &str, delta_sec: f32) {
        let renderer = self.dialog_renderer.clone();
        self.ui.with_ui_host(|ui_host| {
            renderer.render_dialog(ui_host.clone(), text, delta_sec);
        });
    }

    pub fn advance_dialog_page(&self) -> bool {
        self.dialog_renderer.advance_page()
    }

    pub fn begin_dialog_selection(&self, lines: &[String]) {
        self.dialog_renderer.begin_selection();
        for line in lines {
            self.dialog_renderer.add_selection(line);
        }
    }

    pub fn render_dialog_selection(&self) -> i32 {
        let renderer = self.dialog_renderer.clone();
        let up = self.input().get_key_state(Key::Up).pressed();
        let down = self.input().get_key_state(Key::Down).pressed();
        let confirm_key = if self.asset_mgr.game() == crate::GameType::PAL3A {
            Key::Space
        } else {
            Key::Enter
        };
        let confirm = self.input().get_key_state(confirm_key).pressed();
        self.ui
            .with_ui_host(|ui| renderer.render_selection(ui.clone(), up, down, confirm))
            .unwrap_or(-1)
    }

    pub fn begin_timed_dialog(&self) {
        self.dialog_renderer.begin_timed_dialog();
    }

    pub fn render_timed_dialog(&self, text: &str, dt: f32, accept_input: bool) -> i32 {
        let acknowledge = self.input().get_key_state(Key::Space).pressed()
            || self.input().get_key_state(Key::GamePadEast).pressed()
            || self.input().get_key_state(Key::GamePadSouth).pressed();
        self.ui
            .with_ui_host(|ui| {
                self.dialog_renderer.render_timed_dialog(
                    ui.clone(),
                    text,
                    dt,
                    accept_input && (acknowledge || ui.mouse_clicked(0)),
                )
            })
            .unwrap_or(-1)
    }

    /// Paint the scene-transition curtain/fade for this frame from the
    /// current `curtain` value. Mirrors the legacy
    /// `DialogBox::fade_window` driven by `SceVm::draw_curtain`.
    pub fn render_curtain(&mut self) {
        self.render_curtain_value(self.curtain);
    }

    fn render_curtain_value(&self, curtain: f32) {
        self.dialog_renderer.set_curtain(curtain);
        let renderer = self.dialog_renderer.clone();
        self.ui.with_ui_host(|ui_host| {
            renderer.render_curtain(ui_host.clone());
        });
    }

    pub fn render_loading(&self, progress: f32, delta_sec: f32) -> bool {
        self.ui
            .with_ui_host(|ui_host| {
                self.status_renderer
                    .render_loading(ui_host.clone(), progress, delta_sec)
            })
            .unwrap_or(true)
    }

    /// Set the dialog avatar/portrait (PAL3 `dlgface`). The renderer
    /// loads the portrait sprite; called outside any `with_ui_host`
    /// scope so the texture-cache upload doesn't re-enter a held borrow.
    pub fn set_dialog_avatar(&self, role: &str, face: &str, side: i32) {
        self.dialog_renderer.set_avatar(role, face, side);
    }

    /// Clear the dialog avatar/portrait (end of a `dlg` beat).
    pub fn clear_dialog_avatar(&self) {
        self.dialog_renderer.clear_avatar();
    }

    /// Render the fatal defeat screen without revealing the previous scene.
    pub fn render_game_over(&self, delta_sec: f32) {
        let renderer = self.status_renderer.clone();
        if !renderer.is_game_over() {
            return;
        }
        self.ui.with_ui_host(|ui_host| {
            let [width, height] = self.ui.ui().io().display_size;
            self.ui
                .ui()
                .get_background_draw_list()
                .add_rect([0., 0.], [width, height], [0., 0., 0., 1.])
                .filled(true)
                .build();
            renderer.render_status(
                ui_host.clone(),
                delta_sec,
                self.menu_state.clone(),
                0xffffff,
            );
        });
    }

    /// Compose the field HUD for this frame. Called only
    /// when the player has control (no SCE proc running).
    pub fn render_status(&mut self, delta_sec: f32, scene_manager: ComRc<ISceneManager>) {
        use crate::openpal3::{
            ghost_hunt::ARENA,
            ui::minimap::{MapView, MinimapStyle},
        };

        let renderer = self.status_renderer.clone();
        let menu = self.menu_state.clone();
        let menu = menu.inner::<crate::openpal3::menu_state::Pal3MenuState>();
        let role_pose = scene_manager.get_resolved_role(self, -1).map(|role| {
            let transform = role.transform();
            let transform = transform.borrow();
            let m = transform.matrix();
            (transform.position(), [-m[0][2], -m[2][2]])
        });
        let role_position = role_pose.map(|(position, _)| position);
        let return_proc = crate::openpal3::menu_state::earth_pearl_proc(self.asset_mgr.game());
        let can_call_return = !self.context.is_running() && self.context.has_proc(return_proc);
        let scn_scene = scene_manager.scn_scene();
        let game = self.asset_mgr.game();
        let style = if game == crate::GameType::PAL3A {
            MinimapStyle::Pal3a
        } else {
            MinimapStyle::Pal3
        };
        let minimap = game.is_pal3_family()
            && role_pose.is_some()
            && scn_scene.as_ref().is_some_and(|scene| {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .nav()
                    .layer_count()
                    > 0
            });
        let status = minimap.then(|| renderer.inner::<crate::openpal3::ui::Pal3StatusRenderer>());
        if let Some(status) = status {
            status.prepare_minimap(style);
        }
        if let Some(scene) = &scn_scene {
            let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
            menu.set_earth_pearl_context(scene.scene_type(), scene.name(), can_call_return);
            let bee_proc = if !self.context.is_running() {
                self.context
                    .proc_id_by_name(&format!("_ylf_{}_{}", scene.name(), scene.sub_name()))
            } else {
                None
            };
            let has_bee = scene.scene_type() == 2 && bee_proc.is_some() && scene.prepare_bee();
            menu.set_bee_context(scene.scene_type(), bee_proc, has_bee);
            menu.set_treasure_mouse_context(
                !self.context.is_running()
                    && role_position.is_some()
                    && scene.prepare_treasure_mouse(),
            );
        } else {
            menu.set_earth_pearl_context(0, "", false);
            menu.set_bee_context(0, None, false);
            menu.set_treasure_mouse_context(false);
        }
        let view_projection = scene_manager.scene().map(|scene| {
            let camera = scene.camera();
            Mat44::multiplied(
                camera.projection_matrix(),
                &Mat44::inversed(&camera.transform().matrix()),
            )
        });
        let portrait_rgb = if self.asset_mgr.game().is_pal3_family() {
            self.global_state()
                .persistent_state()
                .adventure_portrait_rgb(&self.asset_mgr.stats_data())
        } else {
            0xffffff
        };
        self.ui.with_ui_host(|ui_host| {
            if let Some(caption) = &mut self.caption
                && !caption.advance(delta_sec, self.fast_forward)
            {
                self.caption = None;
            }
            if let Some(caption) = &self.caption {
                caption.render(ui_host);
            }
            if let Some(picture) = &mut self.xj_pic
                && !picture.advance(delta_sec, self.fast_forward)
            {
                self.xj_pic = None;
            }
            if let Some(picture) = &self.xj_pic {
                picture.render(ui_host);
            }
            renderer.render_status(
                ui_host.clone(),
                delta_sec,
                self.menu_state.clone(),
                portrait_rgb,
            );
            if !renderer.is_menu_open()
                && !renderer.is_game_over()
                && let (Some(status), Some(scene), Some((position, facing))) =
                    (status, &scn_scene, role_pose)
            {
                let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
                let ghost_hunt = style == MinimapStyle::Pal3a
                    && scene.name().eq_ignore_ascii_case(ARENA.0)
                    && scene.sub_name() == ARENA.1;
                status.render_minimap(
                    ui_host,
                    scene,
                    Some(&mut self.global_state.persistent_state_mut()),
                    MapView {
                        center: position,
                        facing,
                        target: ghost_hunt
                            .then(|| scene.minimap_first_role_position())
                            .flatten(),
                        // Both originals reveal type-0 outdoor blocks on scene entry.
                        reveal_all: scene.scene_type() == 0 || ghost_hunt,
                    },
                    style,
                    false,
                    delta_sec,
                );
            }
            if let Some((text, _)) = &self.mechanism_notice {
                renderer.render_notice(ui_host.clone(), text);
            }
            Self::draw_party_notices(&mut self.party_notices, &renderer, ui_host);
            Self::draw_reward_notices(&self.reward_notices, &renderer, ui_host, false);
            if let (Some(position), Some(view_projection)) = (role_position, view_projection) {
                let width = ui_host.display_size_x() as f32;
                let height = ui_host.display_size_y() as f32;
                if let Some(scene) = &scn_scene
                    && !renderer.is_menu_open()
                    && !renderer.is_game_over()
                    && let Some((x, y)) = project_field_position(
                        &view_projection,
                        Vec3::new(position.x, position.y + 80., position.z),
                    )
                {
                    let x = (x + 1.) * 0.5 * width;
                    let y = (1. - y) * 0.5 * height;
                    scene
                        .inner::<crate::openpal3::scene::ScnScene>()
                        .draw_chest_reactions(|text, alpha| {
                            renderer.render_chest_reaction(ui_host.clone(), text, x, y, alpha);
                        });
                }
                for feedback in &self.hazard_damage_feedback {
                    if let Some((x, y)) = project_damage_number(
                        &view_projection,
                        position,
                        feedback.elapsed,
                        width,
                        height,
                    ) {
                        ui_host.text_at_size(
                            x,
                            y,
                            32.,
                            20. / 255.,
                            20. / 255.,
                            230. / 255.,
                            damage_number_alpha(feedback.elapsed),
                            &feedback.delta.to_string(),
                        );
                    }
                }
            }
        });
        if menu.take_earth_pearl_request() {
            self.call_proc(return_proc);
            self.global_state.set_adv_input_enabled(false);
            renderer.set_menu_open(false);
        }
        if let Some(proc_id) = menu.take_bee_request() {
            self.call_proc(proc_id);
            self.global_state.set_adv_input_enabled(false);
            renderer.set_menu_open(false);
        }
        if menu.take_treasure_mouse_request() {
            if let (Some(scene), Some(position)) = (scene_manager.scn_scene(), role_position) {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .launch_treasure_mouse(position);
            }
            renderer.set_menu_open(false);
        }
        if menu.take_sword_flight_request() {
            self.open_world_map();
        }
        self.stop_closed_justice_book_music();
        let sounds = self
            .menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .take_menu_sounds();
        for name in sounds {
            match self.asset_mgr.load_snd_data(name) {
                Ok(data) => {
                    let mut source = self.global_state.create_sound_source();
                    source.set_data(data, radiance::audio::Codec::Wav);
                    source.play(false);
                    self.global_state
                        .add_sound_source(Rc::new(RefCell::new(source)));
                }
                Err(error) => log::warn!("Cannot load PAL3 menu sound {name}: {error}"),
            }
        }
        let elapsed = delta_sec.max(0.);
        advance_notice(&mut self.mechanism_notice, elapsed);
        for feedback in &mut self.hazard_damage_feedback {
            feedback.elapsed += elapsed;
        }
        self.hazard_damage_feedback
            .retain(|feedback| feedback.elapsed < 2.5);
        advance_reward_notices(&mut self.reward_notices, elapsed, false);
        self.party_notices.update(elapsed);
    }

    pub(super) fn render_script_overlays(&mut self, delta: f32) {
        if let Some(caption) = &mut self.caption
            && !caption.advance(delta, self.fast_forward)
        {
            self.caption = None;
        }
        if let Some((text, _)) = &self.mechanism_notice {
            let renderer = self.status_renderer.clone();
            self.ui
                .with_ui_host(|ui| renderer.render_notice(ui.clone(), text));
        }
        if self
            .reward_notices
            .iter()
            .any(|notice| notice.during_script)
        {
            self.ui.with_ui_host(|ui| {
                Self::draw_reward_notices(&self.reward_notices, &self.status_renderer, ui, true);
            });
            advance_reward_notices(&mut self.reward_notices, delta, true);
        }
        self.ui.with_ui_host(|ui| {
            Self::draw_party_notices(&mut self.party_notices, &self.status_renderer, ui);
        });
        self.party_notices.update(delta);
        if let Some(caption) = &self.caption {
            self.ui.with_ui_host(|ui| caption.render(ui));
        }
        if let Some(picture) = &mut self.xj_pic
            && !picture.advance(delta, self.fast_forward)
        {
            self.xj_pic = None;
        }
        if let Some(picture) = &self.xj_pic {
            self.ui.with_ui_host(|ui| picture.render(ui));
        }
        advance_notice(&mut self.mechanism_notice, delta);
    }

    pub(crate) fn start_caption(&mut self, name: &str, rows: i32) -> bool {
        self.caption = None;
        if rows <= 0 {
            log::warn!("PAL3 Caption rejected nonpositive column count {rows}");
            return false;
        }
        let Some(sprite) = self.status_renderer.caption_sprite(name) else {
            log::warn!("PAL3 Caption texture {name} unavailable");
            return false;
        };
        self.caption = Some(caption::CaptionState::new(sprite, rows));
        true
    }

    pub(crate) fn caption_active(&self) -> bool {
        self.caption.is_some()
    }

    fn continue_caption(&mut self, name: &str, rows: i32) -> bool {
        let Some(caption) = &mut self.caption else {
            log::warn!("SCE 183: no active caption for continuation {name:?}");
            return false;
        };
        if rows <= 0 {
            log::warn!("SCE 183: rejected nonpositive caption column count {rows}");
            return false;
        }
        let Some(sprite) = self.status_renderer.caption_sprite(name) else {
            log::warn!("SCE 183: caption texture {name:?} unavailable");
            return false;
        };
        caption.continue_with(sprite, rows);
        true
    }

    pub(crate) fn start_xj_pic(&mut self) {
        let sprite = self.status_renderer.xj_pic_sprite();
        if sprite.is_none() {
            log::warn!("PAL3 XJ_Pic texture unavailable");
        }
        self.xj_pic = Some(xj_pic::XjPicState::new(sprite));
    }

    pub(crate) fn xj_pic_active(&self) -> bool {
        self.xj_pic.is_some()
    }

    pub fn show_mechanism_notice(&mut self, text: String) {
        replace_notice(&mut self.mechanism_notice, text);
    }

    pub(crate) fn start_composition(&mut self, operand: i32) {
        if let Some(text) = commands::composition_notice(self, operand) {
            self.status_renderer
                .inner::<Pal3StatusRenderer>()
                .prepare_raw_buttons();
            self.composition_prompt = Some(text);
        }
    }

    pub(crate) fn render_composition(&self, text: &str, roles: i32, selected: i32) -> i32 {
        let renderer = self.status_renderer.clone();
        self.ui
            .with_ui_host(|ui| renderer.render_composition(ui.clone(), text, roles, selected))
            .unwrap_or(-1)
    }

    pub(crate) fn composition_prompt(&self) -> Option<String> {
        self.composition_prompt.clone()
    }

    pub(crate) fn render_composition_cap_notice(&self, prompt: &str, roles: i32) -> bool {
        self.ui
            .with_ui_host(|ui| {
                self.status_renderer
                    .inner::<Pal3StatusRenderer>()
                    .render_composition_cap_notice(ui, prompt, roles)
            })
            .unwrap_or(false)
    }

    pub(crate) fn finish_composition(&mut self) {
        self.composition_prompt = None;
    }

    pub(crate) fn choose_composition(&mut self, operand: i32, role: i32) -> bool {
        if !commands::select_composition(
            &mut self.global_state.persistent_state_mut(),
            operand,
            role,
        ) {
            return false;
        }
        if let Some(text) = commands::composition_result(self, operand, role) {
            self.show_reward_notices(vec![text]);
        }
        true
    }

    pub(crate) fn skip_object_restore(&mut self, id: i32) {
        self.pal3_objects_not_to_restore.push(id);
    }

    pub(crate) fn take_objects_not_to_restore(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.pal3_objects_not_to_restore)
    }

    pub(crate) fn show_script_field_notice(&mut self, text: String) {
        // Retail suppresses the notice even during a completed, sticky fade-out.
        if !self.fades.borrow().has_pending_effects() {
            self.mechanism_notice = None;
            append_reward_notices(&mut self.reward_notices, [text], true);
        }
    }

    pub(crate) fn show_party_notice(&mut self, text: String) {
        if !self.fades.borrow().has_pending_effects() {
            self.mechanism_notice = None;
            self.party_notices.enqueue(text, self.asset_mgr.game());
        }
    }

    fn draw_party_notices(
        notices: &mut party_notices::PartyNotices,
        renderer: &ComRc<IPal3StatusRenderer>,
        ui: &ComRc<IUiHost>,
    ) {
        notices.draw(ui, |rect, alpha| {
            renderer
                .inner::<crate::openpal3::ui::Pal3StatusRenderer>()
                .render_party_notice_backdrop(ui, rect, alpha);
        });
    }

    fn draw_reward_notices(
        notices: &[RewardNotice],
        renderer: &IPal3StatusRenderer,
        ui: &ComRc<IUiHost>,
        script_only: bool,
    ) {
        for notice in notices
            .iter()
            .filter(|notice| !script_only || notice.during_script)
        {
            renderer.render_reward_notice(ui.clone(), &notice.text, notice.elapsed, notice.row);
        }
    }

    pub fn show_reward_notices(&mut self, notices: Vec<String>) {
        let during_script = self.asset_mgr.game() == crate::GameType::PAL3;
        append_reward_notices(&mut self.reward_notices, notices, during_script);
    }

    pub(crate) fn render_skiing_pickup_notices(&mut self, notices: Vec<String>, delta: f32) {
        if !notices.is_empty() && !self.fades.borrow().has_pending_effects() {
            self.show_reward_notices(notices);
        }
        if !self.reward_notices.is_empty() {
            advance_skiing_reward_notices(&mut self.reward_notices, delta);
            self.ui.with_ui_host(|ui| {
                Self::draw_reward_notices(&self.reward_notices, &self.status_renderer, ui, false);
            });
        }
    }

    pub fn show_hazard_damage(&mut self, delta: i32) {
        if delta < 0 {
            self.hazard_damage_feedback
                .push(HazardDamageFeedback { delta, elapsed: 0. });
        }
    }

    /// The status indicator/menu renderer. Exposed so the agent
    /// server can open/close the in-game character-status (状态) menu
    /// without forging a synthetic avatar click.
    pub fn status_renderer(&self) -> ComRc<crate::openpal3::comdef::IPal3StatusRenderer> {
        self.status_renderer.clone()
    }

    fn justice_book_open(&self) -> bool {
        self.asset_mgr.game() == crate::GameType::PAL3A
            && self
                .status_renderer
                .inner::<crate::openpal3::ui::Pal3StatusRenderer>()
                .justice_book_open()
    }

    fn stop_closed_justice_book_music(&mut self) {
        if !self.justice_book_open() {
            self.global_state.stop_justice_book_music();
        }
    }

    pub fn take_menu_load(&self) -> Option<i32> {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .take_requested_load()
    }

    #[cfg(not(target_os = "vita"))]
    pub fn install_menu_preview(
        &self,
        cache: Rc<RefCell<radiance_scripting::services::texture_cache::ImguiTextureCache>>,
    ) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .install_thumbnail_uploader(radiance_scripting::services::sprite::SpriteUploader::new(
                &cache.borrow(),
            ));
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .install_sword_visuals(
                &self.asset_mgr,
                radiance_scripting::services::sprite::SpriteUploader::new(&cache.borrow()),
            );
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .install_preview(crate::openpal3::menu_preview::MenuPreview::new(
                self.asset_mgr.clone(),
                cache,
                self.global_state
                    .rendering_engine()
                    .as_ref()
                    .map(Rc::downgrade),
            ));
    }

    pub fn render_menu_preview(&self, engine: &mut dyn radiance::rendering::RenderingEngine) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .render_preview(
                self.status_renderer.is_menu_open(),
                self.deal || matches!(self.smelting.phase, SmeltingPhase::Result { .. }),
                self.justice_book_open(),
                engine,
            );
    }

    pub(crate) fn capture_save_thumbnail(
        &self,
        engine: &mut dyn radiance::rendering::RenderingEngine,
    ) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .capture_save_thumbnail(engine);
    }

    pub(crate) fn install_save_camera_snapshot_provider(
        &self,
        provider: Rc<
            dyn Fn() -> Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot>,
        >,
    ) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .install_camera_snapshot_provider(provider);
    }

    pub(crate) fn capture_save_camera_snapshot(&self) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .capture_save_camera_snapshot();
    }

    pub fn take_menu_exit(&mut self) -> bool {
        if matches!(
            self.ending_prompt,
            Some(crate::openpal3::completion::EndingPrompt::ReturnToTitle)
        ) {
            self.ending_prompt = None;
            return true;
        }
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .take_requested_return_to_menu()
    }

    pub(crate) fn begin_completion(&mut self) {
        use crate::openpal3::completion::{EndingPrompt, prompt};

        self.ending_prompt = Some(EndingPrompt::Ask {
            text: prompt(&self.asset_mgr, "Lang436", "是否保存通关存档？"),
            elapsed: 0.,
            armed: false,
        });
    }

    pub(crate) fn completion_pending(&self) -> bool {
        self.ending_prompt.is_some()
    }

    pub(crate) fn update_completion(&mut self, ui: &Ui, delta: f32) {
        use crate::openpal3::completion::EndingPrompt;

        let keys = {
            let input = self.input();
            (
                input.get_key_state(Key::Enter).pressed()
                    || input.get_key_state(Key::Space).pressed(),
                input.get_key_state(Key::Escape).pressed(),
            )
        };
        let Some(prompt) = &mut self.ending_prompt else {
            return;
        };
        if matches!(prompt, EndingPrompt::ReturnToTitle) {
            return;
        }
        if matches!(prompt, EndingPrompt::Ask { elapsed, .. } if *elapsed == 0.) {
            ui.open_popup("通关存档");
        }
        let armed = prompt.advance(delta);
        let mut next = None;
        ui.modal_popup("通关存档", || {
            let (message, yes, no) = match prompt {
                EndingPrompt::Ask { text, .. } => (text.as_str(), "是", "否"),
                EndingPrompt::Save { failed } => (
                    if *failed {
                        "保存失败。请重试保存第 99 档。"
                    } else {
                        "将通关进度保存到第 99 档？"
                    },
                    "保存",
                    "退出",
                ),
                EndingPrompt::ConfirmExit => ("不保存，返回标题画面？", "是", "否"),
                EndingPrompt::ReturnToTitle => return,
            };
            ui.text_wrapped(message);
            let accept = ui.button(yes) || keys.0;
            ui.same_line();
            let decline = ui.button(no) || keys.1;
            if !armed || !(accept || decline) {
                return;
            }
            next = Some(prompt.choose(accept && !decline, || {
                self.global_state
                    .persistent_state()
                    .completion_save(&self.asset_mgr.stats_data())?
                    .write()
            }));
            if matches!(next, Some(EndingPrompt::ReturnToTitle)) {
                ui.close_current_popup();
            }
        });
        if let Some(next) = next {
            if matches!(prompt, EndingPrompt::Ask { .. }) {
                if let Err(error) = self.global_state.play_sound_with_count("wa001", 1) {
                    log::warn!("Cannot play PAL3A completion prompt sound: {error}");
                }
            }
            self.ending_prompt = Some(next);
        }
    }

    pub fn report_menu_load_failed(&self) {
        self.menu_state
            .inner::<crate::openpal3::menu_state::Pal3MenuState>()
            .report_load_failed();
    }
}
