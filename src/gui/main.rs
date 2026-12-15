#![windows_subsystem = "windows"]
mod components;
mod editor;
mod interaction;
mod menus;
mod png;
mod positioned;
mod preferences;
mod preview;
#[cfg(all(test, feature = "render-tests"))]
mod render_tests;
mod results;
mod rich;
mod state;
mod view;
mod worker;

use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use ocr_rs::Assets;
use state::Workspace;

fn main() {
    ocr_rs::batch::cleanup_stale();
    let inputs = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect();
    let assets = match Assets::new(None) {
        Ok(a) => a,
        Err(e) => {
            show_error(&e.to_string());
            return;
        }
    };
    gpui_platform::application().run(move |cx: &mut App| {
        let initial = cx.primary_display().map(|d| d.bounds().size);
        let width = initial.map_or(1340., |s| (f32::from(s.width) * 0.88).clamp(980., 1380.));
        let height = initial.map_or(880., |s| (f32::from(s.height) * 0.86).clamp(600., 960.));
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let opening = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("ocr-rs".into()),
                    appears_transparent: false,
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(980.), px(600.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_app_id("ocr-rs");
                cx.new(|cx| Workspace::new(assets, inputs, window, cx))
            },
        );
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                show_error(&e.to_string());
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
    ocr_rs::batch::cleanup();
}

fn show_error(message: &str) {
    rfd::MessageDialog::new()
        .set_title("ocr-rs")
        .set_level(rfd::MessageLevel::Error)
        .set_description(message)
        .show();
}
