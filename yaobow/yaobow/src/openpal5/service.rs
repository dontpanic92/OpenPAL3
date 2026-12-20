//! PAL5 launch service — host-side singleton that builds the PAL5 title
//! menu (or the direct story director for agent automation) and hosts the
//! agent-server bridge.
//!
//! `IPal5Service` lives in `shared::openpal5::comdef`; the local COM
//! class lives in `yaobow_pal5.idl` beside the story-runtime director.
//! Both the generic title-selector dispatch and CLI direct boot go through
//! `create_director`, so there is a single source of truth for PAL5
//! launch-mode selection and director construction.
//!
//! ## Agent server
//!
//! When `--pal5 --agent-port` is passed, the loader installs an
//! [`AgentBridge`] via [`Pal5Service::set_agent_bridge`] *before* the
//! first `create_director`. The service then (1) hands the bridge's
//! synthetic-input overlay to the director so `/v1/input/*` reaches the
//! Lua VM, (2) plumbs the bridge into the director so pause / step /
//! fast-forward take effect, and (3) drains the agent command queue
//! once per frame via [`Pal5Service::pump_agent`].

use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
#[cfg(feature = "agent")]
use radiance::comdef::IApplicationExt;
use radiance::comdef::{IApplication, IDirector};

use radiance_scripting::services::ImguiTextureCache;
use shared::GameType;
#[cfg(feature = "agent")]
use shared::agent_common::AgentBridge;
use shared::openpal5::comdef::{IPal5Service, IPal5ServiceImpl};

#[cfg(feature = "agent")]
use super::agent::{Pal5DispatchCtx, dispatch_pal5_command};
#[cfg(feature = "agent")]
use super::director::Pal5StoryDirector;

pub struct Pal5Service {
    app: ComRc<IApplication>,
    texture_cache: RefCell<Option<Rc<RefCell<ImguiTextureCache>>>>,
    /// Agent-server bridge. `None` when no `--agent-port` flag was
    /// passed; `Some(_)` enables [`Self::pump_agent`] and makes every
    /// constructed `Pal5StoryDirector` honour pause/step + see
    /// synthetic input.
    #[cfg(feature = "agent")]
    agent_bridge: RefCell<Option<Rc<AgentBridge>>>,
}

ComObject_Pal5Service!(super::Pal5Service);

impl Pal5Service {
    pub fn create(app: ComRc<IApplication>) -> ComRc<IPal5Service> {
        ComRc::from_object(Self {
            app,
            texture_cache: RefCell::new(None),
            #[cfg(feature = "agent")]
            agent_bridge: RefCell::new(None),
        })
    }

    pub fn set_texture_cache(&self, cache: Rc<RefCell<ImguiTextureCache>>) {
        *self.texture_cache.borrow_mut() = Some(cache);
    }

    /// Install the agent bridge so the next `create_director` plumbs
    /// synthetic input + pause/step gating into the new director.
    /// Called once at boot by `YaobowApplicationLoader` when
    /// `--pal5 --agent-port` is in effect.
    #[cfg(feature = "agent")]
    pub fn set_agent_bridge(&self, bridge: Rc<AgentBridge>) {
        *self.agent_bridge.borrow_mut() = Some(bridge);
    }

    /// Retire the previous frame's synthetic-input edges, drain the
    /// agent-server command queue, dispatch each command against PAL5
    /// state, then publish frame telemetry. Called once per frame by
    /// `YaobowApplicationLoader::on_updating` (before the engine
    /// tick), so commands land before the active director runs.
    ///
    /// No-op unless a bridge was installed (`--pal5 --agent-port`).
    #[cfg(feature = "agent")]
    pub fn pump_agent(&self, delta_sec: f32) {
        let bridge = match self.agent_bridge.borrow().as_ref() {
            Some(b) => b.clone(),
            None => return,
        };

        // Retire the *previous* frame's synthetic-input edges before
        // injecting this frame's. `Pal5StoryDirector::update` runs
        // during `engine.update`, i.e. *after* this hook, so an edge
        // injected below must survive until the next pump to be
        // observable at all. Clearing at the end of this function
        // instead would wipe every tap before the director polls it.
        bridge.input_bridge.borrow().end_frame();

        // Lazily wire the rendering engine so `/v1/screenshot` works.
        if bridge.rendering_engine.borrow().is_none() {
            let engine = self.app.engine().borrow().rendering_engine();
            bridge.set_rendering_engine(engine);
        }

        // Drain the queue once (single drainer for this game).
        let mut envelopes = Vec::new();
        if let Some(consumer) = bridge.consumer.borrow().as_ref() {
            consumer.drain(|env| envelopes.push(env));
        }

        if !envelopes.is_empty() {
            // Agent boots intentionally skip the title director, so an
            // active PAL5 agent session resolves to `Pal5StoryDirector`.
            // The QI to `IPal5StoryDirector` keeps the `inner` downcast
            // sound.
            let scene_manager = self.app.engine().borrow().scene_manager().clone();
            let context = scene_manager
                .director()
                .and_then(|d| d.query_interface::<crate::comdef::IPal5StoryDirector>())
                .map(|d| d.inner::<Pal5StoryDirector>().context());

            for env in envelopes {
                let ctx = Pal5DispatchCtx {
                    bridge: &bridge,
                    context: context.clone(),
                };
                let response = dispatch_pal5_command(&ctx, env.command.clone());
                env.reply(response);
            }
        }

        // Telemetry: always advance frame counter + publish dt/fps.
        bridge.publish_frame_telemetry(delta_sec);
    }
}

impl IPal5ServiceImpl for Pal5Service {
    fn create_director(
        &self,
        asset_path: &str,
        game_ordinal: std::os::raw::c_int,
    ) -> Option<ComRc<IDirector>> {
        let game =
            radiance_scripting::services::game_registry::ordinal_to_config_key(game_ordinal as i32)
                .and_then(GameType::from_config_key)
                .unwrap_or(GameType::PAL5);

        #[cfg(feature = "agent")]
        if self.agent_bridge.borrow().is_none() {
            return Some(ComRc::<IDirector>::from_object(
                super::start_menu::Pal5StartMenuDirector::new(
                    self.app.clone(),
                    asset_path,
                    game,
                    self.texture_cache.borrow().clone(),
                ),
            ));
        }
        #[cfg(not(feature = "agent"))]
        return Some(ComRc::<IDirector>::from_object(
            super::start_menu::Pal5StartMenuDirector::new(
                self.app.clone(),
                asset_path,
                game,
                self.texture_cache.borrow().clone(),
            ),
        ));

        #[cfg(feature = "agent")]
        super::create_story_director_with_slot(
            self.app.clone(),
            asset_path,
            game,
            self.agent_bridge.borrow().clone(),
            None,
            None,
            None,
            false,
            self.texture_cache.borrow().clone(),
        )
    }
}
