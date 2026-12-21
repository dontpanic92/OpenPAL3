use crosscom::ComRc;
use radiance::comdef::IUiHost;

use super::super::comdef::pal4_debug::{
    IPal4DebugContext, IPal4DebugOverlay, IPal4DebugOverlayImpl,
};
use super::super::ui_action::ui_action;

pub struct Pal4DebugOverlay;

ComObject_Pal4DebugOverlay!(super::Pal4DebugOverlay);

impl Pal4DebugOverlay {
    pub fn create() -> ComRc<IPal4DebugOverlay> {
        ComRc::from_object(Self)
    }
}

impl IPal4DebugOverlayImpl for Pal4DebugOverlay {
    fn render(&self, ui: ComRc<IUiHost>, _dt: f32, ctx: ComRc<IPal4DebugContext>) {
        let font_ui = ui.clone();
        ui.with_font(
            1,
            ui_action(move || {
                let window_ui = font_ui.clone();
                let ctx = ctx.clone();
                font_ui.window(
                    "PAL4 Debug (`)",
                    320.,
                    286.,
                    0,
                    ui_action(move || {
                        window_ui.text(&format!("Scene: {}", ctx.scene_name()));
                        window_ui.text(&format!("Block: {}", ctx.block_name()));
                        window_ui.text(&format!("Leader: #{}", ctx.leader_index()));
                        window_ui.text(&format!("Pos:   x={}", ctx.leader_pos_x()));
                        window_ui.text(&format!("       y={}", ctx.leader_pos_y()));
                        window_ui.text(&format!("       z={}", ctx.leader_pos_z()));
                        window_ui.text(&format!("dt:    {} ms", ctx.delta_time() * 1000.));
                        window_ui.text(&format!("FPS:   {}", ctx.fps()));
                        if window_ui.button(
                            &format!("BSP:      {}", on_off(ctx.bsp_visible())),
                            0.,
                            0.,
                        ) {
                            ctx.set_bsp_visible(!ctx.bsp_visible());
                        }
                        if window_ui.button(
                            &format!("NavMesh:  {}", on_off(ctx.nav_mesh_visible())),
                            0.,
                            0.,
                        ) {
                            ctx.set_nav_mesh_visible(!ctx.nav_mesh_visible());
                        }
                        if window_ui.button(
                            &format!("FastFwd:  {}", on_off(ctx.fast_forward())),
                            0.,
                            0.,
                        ) {
                            ctx.set_fast_forward(!ctx.fast_forward());
                        }
                        let mode = ctx.control_mode();
                        let label = if mode == 1 { "Interior" } else { "Exterior" };
                        if window_ui.button(&format!("Control mode: {label}"), 0., 0.) {
                            ctx.set_control_mode(i32::from(mode != 1));
                        }
                    }),
                );
            }),
        );
    }
}

fn on_off(value: bool) -> &'static str {
    if value { "ON" } else { "OFF" }
}

#[cfg(test)]
mod tests {
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    use super::super::{Pal4DebugSnapshot, create_debug_session};
    use super::*;

    #[test]
    fn native_debug_overlay_renders_snapshot_and_toggles_state() {
        let session = create_debug_session();
        session.state.set_snapshot(Pal4DebugSnapshot {
            scene_name: "Q01".into(),
            block_name: "q01".into(),
            leader_index: 2,
            leader_pos: [10., 20., 30.],
            delta_time: 0.016,
            fps: 60.,
        });
        let (recorder, ui) = RecordingUiHost::create();
        recorder
            .button_results
            .borrow_mut()
            .insert("BSP:      ON".into(), true);
        recorder
            .button_results
            .borrow_mut()
            .insert("Control mode: Exterior".into(), true);
        Pal4DebugOverlay::create().render(ui, 0.016, session.context.clone());
        let calls = recorder.calls.borrow();
        assert!(matches!(
            calls.first(),
            Some(UiCall::WithFont { font_idx: 1 })
        ));
        assert!(
            calls
                .iter()
                .any(|call| matches!(call, UiCall::Text(text) if text.contains("Q01")))
        );
        assert!(
            calls
                .iter()
                .any(|call| matches!(call, UiCall::Text(text) if text.contains("#2")))
        );
        assert!(
            calls.iter().any(
                |call| matches!(call, UiCall::Button { label, .. } if label == "NavMesh:  OFF")
            )
        );
        assert!(!session.state.bsp_visible());
        assert!(!session.state.nav_mesh_visible());
        assert_eq!(session.state.take_control_mode_request(), Some(1));
        assert_eq!(session.state.take_control_mode_request(), None);
        let (recorder, ui) = RecordingUiHost::create();
        recorder
            .button_results
            .borrow_mut()
            .insert("NavMesh:  OFF".into(), true);
        Pal4DebugOverlay::create().render(ui, 0.016, session.context.clone());
        assert!(session.state.nav_mesh_visible());
    }
}
