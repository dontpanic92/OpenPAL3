mod asset_documents;
mod game_library;
mod model_preview;
mod radiance_viewport;
mod vulkan_probe;
mod vulkan_viewport;
mod workbench;

use std::{env, ffi::OsStr, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    AnyElement, App, AsyncApp, Bounds, Context, Entity, Render, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, size,
};
use gpui_kit::{
    base::Root,
    component::{
        ActiveTheme as _,
        status_bar::StatusBar,
        theme::{Theme, ThemeMode},
    },
};

struct EditorShell {
    viewport_label: &'static str,
    surface: std::sync::Arc<gpui_renderer_wgpu::WgpuGpuSurface>,
}

enum EditorWindow {
    Workbench(Entity<workbench::Workbench>),
    Diagnostic(Entity<EditorShell>),
}

impl Render for EditorWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self {
            Self::Workbench(view) => view.clone().into_any_element(),
            Self::Diagnostic(view) => view.clone().into_any_element(),
        }
    }
}

impl EditorShell {
    fn new() -> Self {
        let (viewport_label, surface) =
            if env::var_os("YAOBOW_VIEWPORT_DIAGNOSTIC").as_deref() == Some(OsStr::new("1")) {
                (
                    "Ash → wgpu → GPUI | shared-texture diagnostic",
                    vulkan_viewport::diagnostic(),
                )
            } else {
                (
                    "Radiance → wgpu → GPUI | orbiting test scene",
                    radiance_viewport::new(),
                )
            };
        Self {
            viewport_label,
            surface,
        }
    }

    fn viewport(&self) -> AnyElement {
        let surface = self.surface.clone();
        div()
            .flex_1()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.viewport_label)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        window.paint_gpu_surface(bounds, surface);
                        window.request_animation_frame();
                    },
                )
                .flex_1()
                .w_full(),
            )
            .into_any_element()
    }
}

impl Render for EditorShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let graphics = window
            .gpu_specs()
            .map(|specs| format!("{} | {}", specs.driver_name, specs.device_name))
            .unwrap_or_else(|| "GPU details not reported by GPUI".into());

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .px_4()
                    .py_3()
                    .bg(cx.theme().muted)
                    .child("Yaobow Editor Next"),
            )
            .child(self.viewport())
            .child(StatusBar::new().child(format!(
                "{graphics} | {:.0} × {:.0} logical px | {scale:.2}×",
                f32::from(viewport.width),
                f32::from(viewport.height)
            )))
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut args = env::args_os().skip(1);
    let smoke_window = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some(arg), None) if arg == OsStr::new("--smoke-window") => true,
        (Some(arg), None) if arg == OsStr::new("--probe-vulkan") => return vulkan_probe::run(),
        (Some(arg), None) if arg == OsStr::new("--help") => {
            println!("Usage: yaobow-editor-next [--probe-vulkan | --smoke-window]");
            return Ok(());
        }
        _ => bail!("usage: yaobow-editor-next [--probe-vulkan | --smoke-window]"),
    };

    gpui_platform::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let diagnostic = smoke_window
                || env::var_os("YAOBOW_VIEWPORT_DIAGNOSTIC").as_deref() == Some(OsStr::new("1"));
            let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
            let opening = cx.open_window(
                WindowOptions {
                    window_min_size: Some(size(px(560.), px(360.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Yaobow Editor Next".into()),
                        ..Default::default()
                    }),
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        if diagnostic {
                            EditorWindow::Diagnostic(cx.new(|_| EditorShell::new()))
                        } else {
                            EditorWindow::Workbench(
                                cx.new(|cx| workbench::Workbench::new(window, cx)),
                            )
                        }
                    });
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            cx.spawn(async move |cx| {
                let result = async {
                    let window = opening.await.context("open GPUI editor window")?;
                    if smoke_window {
                        smoke_resize(window, cx).await?;
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                if let Err(error) = result {
                    eprintln!("{error:#}");
                    std::process::exit(1);
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(())
}

async fn smoke_resize(handle: WindowHandle<Root>, cx: &AsyncApp) -> Result<()> {
    let settle = Duration::from_millis(400);
    cx.background_executor().timer(settle).await;

    let target = size(px(800.0), px(480.0));
    let original = cx.update(|cx| {
        handle.update(cx, |_, window, _| {
            let original = window.viewport_size();
            window.resize(target);
            original
        })
    })?;

    cx.background_executor().timer(settle).await;
    cx.update(|cx| {
        handle.update(cx, |_, window, _| {
            let resized = window.viewport_size();
            ensure!(
                resized == target,
                "resize did not reach {target:?}: {resized:?}"
            );
            let graphics = window
                .gpu_specs()
                .context("window did not report its GPU")?;
            println!(
                "{} | {}: resized {original:?} to {resized:?} at {:.2}x",
                graphics.driver_name,
                graphics.device_name,
                window.scale_factor(),
            );
            window.remove_window();
            Ok(())
        })??;
        cx.quit();
        Ok(())
    })
}
