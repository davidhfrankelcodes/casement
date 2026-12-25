//! Casement: a Linux terminal in the style of Windows Terminal.

mod actions;
mod app;
mod boxdraw;
mod cli;
mod clip;
mod input;
mod ipc;
mod menu;
mod palette;
mod pane;
mod session;
mod settings;
mod settings_ui;
mod state;
mod text;
mod tree;
#[cfg(test)]
mod ui_tests;

use actions::Action;
use eframe::egui;
use serde_json::Value;
use settings::{LaunchMode, Windowing};
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().ok().map(|d| d.to_string_lossy().into_owned());
    let mut cli = match cli::parse(&args, cwd.as_deref()) {
        Ok(cli::Parsed::Run(c)) => c,
        Ok(cli::Parsed::Print(t)) => {
            print!("{t}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("casement: {e}");
            return ExitCode::from(2);
        }
    };
    // Actions handed over by the window that launched us
    if let Ok(t) = std::env::var("CASEMENT_STARTUP") {
        // Safe: nothing else is running yet
        unsafe { std::env::remove_var("CASEMENT_STARTUP") };
        if let Ok(Value::Array(a)) = serde_json::from_str(&t) {
            cli.actions.extend(a.iter().filter_map(|v| Action::from_json(v).ok()));
        }
    }
    let settings = settings::Settings::load();

    let spec = cli
        .window
        .clone()
        .unwrap_or_else(|| if settings.globals.windowing_behavior == Windowing::UseNew { "new".into() } else { "0".into() });
    let mut name = String::new();
    match ipc::resolve(&spec, &ipc::windows()) {
        ipc::Target::Existing(w) => {
            let actions = if cli.actions.is_empty() { vec![Action::simple("newTab")] } else { cli.actions.clone() };
            match ipc::send(&w, &actions) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(e) => eprintln!("casement: window {} didn't answer ({e}), opening a new one", w.id),
            }
        }
        ipc::Target::New(n) => name = n,
    }
    match run(settings, cli, name) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("casement: could not open a window: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(settings: settings::Settings, cli: cli::Cli, name: String) -> Result<(), Box<dyn std::error::Error>> {
    let g = &settings.globals;
    let mode = g.launch_mode;
    let (cols, rows) = cli.size.unwrap_or((g.initial_cols, g.initial_rows));
    // Close enough until the font is loaded: a monospace cell is about 0.6 by 1.3 em
    let px = settings.default_profile().font.size * 96.0 / 72.0;
    let size = egui::vec2(cols as f32 * px * 0.6 + 16.0, rows as f32 * px * 1.32 + 16.0 + app::TAB_BAR);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Casement")
        .with_app_id("casement")
        .with_inner_size(size)
        .with_min_inner_size([240.0, 120.0])
        .with_transparent(true)
        .with_decorations(!g.show_tabs_in_titlebar)
        .with_maximized(cli.maximized || matches!(mode, LaunchMode::Maximized | LaunchMode::MaximizedFocus))
        .with_fullscreen(cli.fullscreen || mode == LaunchMode::Fullscreen);
    if let Some((x, y)) = cli.pos.as_deref().unwrap_or(&g.initial_position).split_once(',')
        && let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>())
    {
        viewport = viewport.with_position([x, y]);
    }
    if g.always_on_top {
        viewport = viewport.with_always_on_top();
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, persist_window: false, ..Default::default() };
    let bridge = Arc::new(input::Bridge::default());
    let app_bridge = bridge.clone();
    let event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let inner = eframe::create_native(
        "casement",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let server = ipc::Server::start(name, move || ctx.request_repaint())
                .inspect_err(|e| eprintln!("casement: other instances can't reach this window: {e}"))
                .ok();
            Ok(Box::new(app::App::new(&cc.egui_ctx, settings, app_bridge, server, cli.actions, cli.focus)))
        }),
        &event_loop,
    );
    let mut wrapper = input::Wrapper { inner, bridge, mods: Default::default() };
    event_loop.run_app(&mut wrapper)?;
    Ok(())
}
