use crate::{
    openpal3::ui::Pal3StatusRenderer,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::{ISceneManager, IUiHost};
use radiance::radiance::UiManager;
use radiance_scripting::{UiManagerImmediateExt, comdef::services::ISprite};

use super::ScalarOperand;

const PORTRAITS: [&str; 7] = ["DE", "JING", "NAI", "WEI", "XIE", "YOU", "YUE"];
const BACKDROP: [f32; 4] = [272., 236., 528., 364.];
const BUTTONS: [[f32; 4]; 2] = [[293., 276., 377., 359.], [423., 276., 507., 359.]];

#[derive(Clone)]
struct ChoiceView {
    backdrop: Option<ComRc<ISprite>>,
    portraits: [[Option<ComRc<ISprite>>; 3]; 2],
    pressed: Option<usize>,
}

impl ChoiceView {
    fn new(renderer: &Pal3StatusRenderer, ids: [usize; 2]) -> Self {
        let portraits = ids.map(|id| {
            std::array::from_fn(|frame| {
                renderer.load_portrait_choice_sprite(&format!("XZ_{}{frame}", PORTRAITS[id]))
            })
        });
        Self {
            backdrop: renderer.load_portrait_choice_sprite("XZ"),
            portraits,
            pressed: None,
        }
    }

    fn update(&mut self, ui: &ComRc<IUiHost>) -> Option<usize> {
        let width = ui.display_size_x() as f32;
        let height = ui.display_size_y() as f32;
        let scale = (width / 800.).min(height / 600.).min(1.);
        if scale <= 0. {
            return None;
        }
        let place = |rect: [f32; 4]| {
            let [x0, y0, x1, y1] = rect;
            [
                (x0 - 400.) * scale + width * 0.5,
                (y0 - 300.) * scale + height * 0.5,
                (x1 - 400.) * scale + width * 0.5,
                (y1 - 300.) * scale + height * 0.5,
            ]
        };
        let buttons = BUTTONS.map(place);
        let hover = hit_test(buttons, [ui.mouse_pos_x(), ui.mouse_pos_y()]);
        if let Some(selected) = advance_selection(
            &mut self.pressed,
            hover,
            ui.mouse_clicked(0),
            ui.mouse_down(0),
        ) {
            return Some(selected);
        }
        if let Some(sprite) = &self.backdrop {
            draw_sprite(ui, sprite, place(BACKDROP));
        }
        for (index, rect) in buttons.into_iter().enumerate() {
            let frame = if self.pressed == Some(index) {
                2
            } else {
                usize::from(hover == Some(index))
            };
            let portraits = &self.portraits[index];
            if let Some(sprite) = portraits[frame].as_ref().or(portraits[0].as_ref()) {
                draw_sprite(ui, sprite, rect);
            } else {
                let [x, y, _, _] = rect;
                let color = if frame == 0 { 0.85 } else { 1. };
                ui.text_at(x, y, 1., color, color, 1., ["1", "2"][index]);
            }
        }
        None
    }
}

fn hit_test(rects: [[f32; 4]; 2], [x, y]: [f32; 2]) -> Option<usize> {
    rects
        .into_iter()
        .position(|[x0, y0, x1, y1]| x >= x0 && x < x1 && y >= y0 && y < y1)
}

fn advance_selection(
    pressed: &mut Option<usize>,
    hover: Option<usize>,
    clicked: bool,
    down: bool,
) -> Option<usize> {
    if clicked {
        *pressed = hover;
    }
    if down {
        None
    } else {
        pressed.take().filter(|&index| hover == Some(index))
    }
}

fn draw_sprite(ui: &IUiHost, sprite: &ISprite, [x0, y0, x1, y1]: [f32; 4]) {
    ui.image_rect(
        sprite.com_id(),
        x0,
        y0,
        x1,
        y1,
        sprite.u0(),
        sprite.v0(),
        sprite.u1(),
        sprite.v1(),
    );
}

#[derive(Clone)]
pub(crate) struct SceCommandPortraitChoice {
    left: ScalarOperand,
    right: ScalarOperand,
    view: Option<ChoiceView>,
}

impl SceCommandPortraitChoice {
    pub(crate) fn new(left: ScalarOperand, right: ScalarOperand) -> Self {
        Self {
            left,
            right,
            view: None,
        }
    }
}

impl std::fmt::Debug for SceCommandPortraitChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceCommandPortraitChoice")
            .field("left", &self.left)
            .field("right", &self.right)
            .finish()
    }
}

impl SceCommand for SceCommandPortraitChoice {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        let resolve = |operand| match operand {
            ScalarOperand::Literal(value) => Some((value, true)),
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .map(|value| (value, true)),
            ScalarOperand::Variable(var) => state
                .context()
                .get_local(var)
                .map(|value| (value, state.context().get_typed_local(var, 1).is_some())),
        };
        if let (Some((left, left_int)), Some((right, right_int))) =
            (resolve(self.left), resolve(self.right))
            && (left_int || right_int)
        {
            let ids = [left, right].map(|value| value.clamp(0, 6) as usize);
            self.view = Some(ChoiceView::new(
                state.status_renderer.inner::<Pal3StatusRenderer>(),
                ids,
            ));
        } else {
            log::warn!("SCE 185: invalid portrait operands: {self:?}");
        }
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let Some(view) = &mut self.view else {
            return true;
        };
        let selection = if state.fast_forward() {
            Some(0)
        } else {
            state.ui.with_ui_host(|ui| view.update(ui)).flatten()
        };
        if let Some(index) = selection {
            state.portrait_choice_result = index as i32 + 1;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandGetPortraitChoice(pub ScalarOperand);

impl SceCommand for SceCommandGetPortraitChoice {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let ScalarOperand::Variable(destination) = self.0 else {
            return true;
        };
        let result = state.portrait_choice_result;
        if destination < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(destination, result);
        } else if let Some(local) = state.context_mut().try_current_proc_context_mut()
            && local.get_typed_local(destination, 1).is_some()
        {
            local.set_local(destination, result);
        } else {
            log::warn!("SCE 186: invalid portrait result destination {destination}");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn pal3a_portrait_choice_commits_only_on_release_of_the_original_button() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let mut view = ChoiceView {
            backdrop: None,
            portraits: Default::default(),
            pressed: None,
        };
        let mut update = |x, clicked, down| {
            recorder.mouse_pos.replace((x, 300.));
            recorder.set_mouse_down(down);
            recorder.mouse_clicked_buttons.borrow_mut()[0] = clicked;
            view.update(&ui)
        };
        assert_eq!(update(330., true, true), None);
        assert_eq!(update(480., false, false), None);
        assert_eq!(update(480., false, false), None);
        assert_eq!(update(480., true, true), None);
        assert_eq!(update(480., false, false), Some(1));
        assert_eq!(update(400., true, true), None);
        assert_eq!(update(330., false, false), None);
        assert_eq!(update(330., true, true), None);
        assert_eq!(update(330., false, false), Some(0));
        assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::TextAt { x, y, s, .. } if (*x, *y, s.as_str()) == (423., 276., "2")
        )));
    }
}
