//! Assistant JV: a voice assistant for the desktop. This file only opens the window.

// On Windows this is a window app: no console box behind it.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod contract;
mod demo;
#[cfg(not(feature = "demo-only"))]
mod engine;
mod only_one;
#[cfg(not(feature = "demo-only"))]
mod pointer;
#[cfg(debug_assertions)]
mod shots;
mod ui;

use eframe::egui;
use std::sync::Arc;

/// The window and taskbar icon: the same picture the installers are made from.
fn icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../../packaging/icon.png")).ok()?;
    let rgba = img
        .resize(256, 256, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    Some(egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

fn options() -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Assistant JV")
        .with_app_id("assistant-jv")
        .with_decorations(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_inner_size([1180.0, 760.0]);
    if let Some(i) = icon() {
        viewport = viewport.with_icon(i);
    }
    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    }
}

#[cfg(not(feature = "demo-only"))]
fn start(ctx: &egui::Context) -> anyhow::Result<Arc<dyn contract::Backend>> {
    engine::start(ctx.clone())
}

#[cfg(feature = "demo-only")]
fn start(_: &egui::Context) -> anyhow::Result<Arc<dyn contract::Backend>> {
    Ok(Arc::new(demo::Demo::first_run()))
}

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    #[cfg(debug_assertions)]
    if let Some(i) = args.iter().position(|a| a == "--shots") {
        return shots::run(options(), args.get(i + 1).cloned().unwrap_or_default());
    }
    let demo = has("--demo");
    // The demo touches nothing, so it may run next to the real app.
    let one = if demo { None } else { only_one::Only::claim() };
    if !demo && one.is_none() {
        // The app that is already running was asked to show itself.
        return Ok(());
    }
    let ended = eframe::run_native(
        "Assistant JV",
        options(),
        Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            let backend: Arc<dyn contract::Backend> = if demo {
                if has("--first-run") {
                    Arc::new(demo::Demo::first_run())
                } else {
                    Arc::new(demo::Demo::new())
                }
            } else {
                match start(ctx) {
                    Ok(b) => b,
                    Err(e) => return Ok(Box::new(ui::Trouble::new(ctx, &e))),
                }
            };
            let wake = ctx.clone();
            backend.on_change(Box::new(move || wake.request_repaint()));
            let mut app = ui::App::new(ctx, backend);
            app.only = one;
            Ok(Box::new(app))
        }),
    );
    #[cfg(windows)]
    if let Err(e) = &ended {
        no_window(&e.to_string());
    }
    ended
}

/// Without a window there is nobody to tell what went wrong, so the system says it.
#[cfg(windows)]
fn no_window(why: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    if std::env::var_os("CI").is_some() {
        return; // nobody would press OK
    }
    let wide = |t: &str| -> Vec<u16> { t.encode_utf16().chain([0]).collect() };
    let text = wide(&format!(
        "Assistant JV could not open its window.\n\nThis usually means that the graphics driver of this \
         computer is missing or too old (OpenGL 2.0 is needed). Update the graphics driver, restart, and \
         try again.\n\nDetails: {why}"
    ));
    let title = wide("Assistant JV");
    // SAFETY: both texts end with a zero and outlive the call; no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
