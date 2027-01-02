use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

/*
 * q05 唐家堡
 * q06 德阳
 * q08 蜀山
 * q09 雷州
 * q10 神界
 * q11 蛮州
 * q12 古城镇
 * q13 酆都
 * q15 雪岭镇
 * q16 安溪
 * m23 海底城
 * m24 剑冢
 * m25 新仙界
 */

#[derive(Debug, Clone)]
pub struct SceCommandSetBigMapElement {
    id: ScalarOperand,
    option: ScalarOperand,
}

impl SceCommand for SceCommandSetBigMapElement {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let game = state.asset_mgr().game();
        if !game.is_pal3_family() {
            return true;
        }
        let resolve = |operand, state: &SceState| match operand {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        let id = resolve(self.id, state);
        let option = resolve(self.option, state);
        if !state
            .global_state_mut()
            .persistent_state_mut()
            .set_big_map_element(game, id, option)
        {
            log::warn!("SetBigMapElement: invalid PAL3-family map element {id}");
        }
        true
    }
}

impl SceCommandSetBigMapElement {
    pub fn new(id: i32, option: i32) -> Self {
        Self::from_operands(ScalarOperand::Literal(id), ScalarOperand::Literal(option))
    }

    pub(crate) fn from_operands(id: ScalarOperand, option: ScalarOperand) -> Self {
        Self { id, option }
    }
}
