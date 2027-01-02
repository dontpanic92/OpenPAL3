use crate::{
    openpal3::presentation::Pal3Fog,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandPal3Fog(Option<Pal3Fog>);

impl SceCommandPal3Fog {
    pub fn new(plane_offset: f32, red: u32, green: u32, blue: u32) -> Self {
        Self(plane_offset.is_finite().then_some(Pal3Fog::Height {
            color: [red, green, blue].map(|channel| channel.min(255) as f32 / 255.),
            plane_offset,
            affects_vertex_color: false,
        }))
    }

    pub fn depth(
        start: f32,
        end: f32,
        strength: f32,
        red: f32,
        green: f32,
        blue: f32,
        alpha: f32,
    ) -> Self {
        let valid = [start, end, strength, red, green, blue, alpha]
            .into_iter()
            .all(f32::is_finite);
        Self(
            (valid && start != end && strength > 0.).then_some(Pal3Fog::Depth {
                color: [red, green, blue].map(|value| (value / 255.).clamp(0., 1.)),
                start,
                end,
                strength: strength.min(1.),
            }),
        )
    }
}

impl SceCommand for SceCommandPal3Fog {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let mut fog = self.0;
        if let Some(Pal3Fog::Height {
            affects_vertex_color,
            ..
        }) = &mut fog
        {
            // PAL3 aliases the colored POL fog keys to the non-fog effects.
            *affects_vertex_color = state.asset_mgr().game() == crate::GameType::PAL3A;
        }
        state.pal3_fog = fog;
        state.apply_pal3_fog(&manager);
        true
    }
}
