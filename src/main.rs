//! Sashlight: a Linux terminal in the style of Windows Terminal.

mod actions;
mod activate;
mod app;
mod appearance;
mod boxdraw;
mod cli;
mod clip;
mod icon;
mod input;
mod ipc;
mod menu;
mod palette;
mod pane;
mod place;
mod quake;
mod session;
mod settings;
mod settings_ui;
mod sixel;
mod snapshot;
mod snippets;
mod state;
mod text;
mod transfer;
mod tray;
mod tree;
#[cfg(test)]
mod ui_tests;

use actions::Action;
use app::Origin;
use eframe::egui;
use serde_json::Value;
use settings::{LaunchMode, Windowing};
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    let adopted = match transfer::receive_from_parent() {
        Some(Err(e)) => {
            eprintln!("sashlight: could not take over the tab: {e}");
            return ExitCode::FAILURE;
        }
        Some(Ok(a)) => Some(a),
        None => None,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().ok().map(|d| d.to_string_lossy().into_owned());
    let mut cli = match cli::parse(&args, cwd.as_deref()) {
        Ok(cli::Parsed::Run(c)) => c,
        Ok(cli::Parsed::Print(t)) => {
            print!("{t}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("sashlight: {e}");
            return ExitCode::from(2);
        }
    };
    // Actions handed over by the window that launched us
    if let Ok(t) = std::env::var("SASHLIGHT_STARTUP") {
        // Safe: nothing else is running yet
        unsafe { std::env::remove_var("SASHLIGHT_STARTUP") };
        if let Ok(Value::Array(a)) = serde_json::from_str(&t) {
            cli.actions.extend(a.iter().filter_map(|v| Action::from_json(v).ok()));
        }
    }
    let restore = std::env::var(app::RESTORE_ENV).ok();
    if restore.is_some() {
        // Safe, as above
        unsafe { std::env::remove_var(app::RESTORE_ENV) };
    }
    let settings = settings::Settings::load();

    if !cli.actions.is_empty() && cli.actions.iter().all(|a| a.name == "saveSnippet") {
        // No window needed. Open ones notice the changed file
        return save_snippets(settings, &cli.actions);
    }

    if cli.quake {
        cli.window = Some(quake::NAME.into());
    }
    let mut windows = ipc::windows();
    if cli.window.is_none() {
        // New tabs only go to these when asked for by name
        windows.retain(|w| !w.is_quake() && !w.temporary);
    }
    let spec = cli.window.clone().unwrap_or_else(|| {
        if cli.temporary || settings.globals.windowing_behavior == Windowing::UseNew { "new".into() } else { "0".into() }
    });
    let mut name = String::new();
    match ipc::resolve(&spec, &windows) {
        ipc::Target::Existing(w) => {
            if w.is_quake() {
                return summon(&w, &cli);
            }
            ipc::pass_token(&w, activate::given());
            let actions = if cli.actions.is_empty() { vec![Action::simple("newTab")] } else { cli.actions.clone() };
            match ipc::send(&w, &actions) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(e) => eprintln!("sashlight: window {} didn't answer ({e}), opening a new one", w.id),
            }
        }
        ipc::Target::New(n) => name = n,
    }
    match run(settings, cli, name, adopted, restore) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sashlight: could not open a window: {e}");
            ExitCode::FAILURE
        }
    }
}

fn save_snippets(mut s: settings::Settings, actions: &[Action]) -> ExitCode {
    for a in actions {
        if let Err(e) = s.add_snippet(a.str("name").unwrap_or(""), a.str("commandline").unwrap_or(""), a.str("keyChord")) {
            eprintln!("sashlight: {e}");
            return ExitCode::FAILURE;
        }
    }
    println!("Saved to {}", s.path.display());
    ExitCode::SUCCESS
}

/// Show or toggle a quake window that is already running.
fn summon(w: &ipc::Window, cli: &cli::Cli) -> ExitCode {
    // With something to run, the window should end up visible
    let toggle = cli.quake && cli.actions.is_empty();
    ipc::pass_token(w, activate::given());
    let mut r = Ok(());
    if !toggle {
        let actions = if cli.actions.is_empty() { vec![Action::simple("newTab")] } else { cli.actions.clone() };
        r = ipc::send(w, &actions).map_err(|e| e.to_string());
    }
    let r = r.and_then(|()| match w.pid() {
        Some(pid) if quake::on_hyprland() => quake::show(if toggle { quake::Show::Toggle } else { quake::Show::On }, pid),
        _ if toggle => ipc::send(w, &[Action::simple("quakeMode")]).map_err(|e| e.to_string()),
        _ => Ok(()),
    });
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sashlight: quake window: {e}");
            ExitCode::FAILURE
        }
    }
}

type Adopted = Option<(transfer::Package, std::os::unix::net::UnixStream)>;

fn run(
    settings: settings::Settings,
    cli: cli::Cli,
    name: String,
    adopted: Adopted,
    restore: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let g = &settings.globals;
    let mode = g.launch_mode;
    let (cols, rows) = cli.size.unwrap_or((g.initial_cols, g.initial_rows));
    let mut engine = text::Engine::new();
    // The scale isn't known yet, so the first frames may correct this a little
    let profile = settings.default_profile();
    let bar = if g.always_show_tabs || g.show_tabs_in_titlebar { app::TAB_BAR } else { 0.0 };
    let size = (app::grid_size(&mut engine, profile, cols, rows, 1.0) + egui::vec2(0.0, bar)).ceil();
    let mut viewport = egui::ViewportBuilder::default()
        // Rules for windows may look at these before the first frame
        .with_title(cli.actions.first().and_then(|a| a.str("tabTitle")).unwrap_or("Sashlight"))
        .with_app_id(cli.app_id.as_deref().unwrap_or("sashlight"))
        .with_inner_size(size)
        // Its idea of the monitor's size is wrong when that is scaled by a fraction
        .with_clamp_size_to_monitor_size(false)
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
    let mut placing = None;
    if let Some(id) = &restore
        && quake::on_hyprland()
        && let Some(at) = state::window(id).and_then(|w| w.place())
    {
        match place::Placing::prepare(id, at) {
            Ok(p) => {
                viewport = viewport.with_title(place::title(id));
                placing = Some(p);
            }
            Err(e) => eprintln!("sashlight: could not open the window where it was: {e}"),
        }
    }
    if g.always_on_top {
        viewport = viewport.with_always_on_top();
    }
    let is_quake = name == quake::NAME;
    if is_quake {
        // Hyprland needs to tell it apart. Elsewhere it should have our icon in the taskbar
        viewport = viewport
            .with_app_id(if quake::on_hyprland() { quake::APP_ID } else { "sashlight" })
            .with_maximized(false)
            .with_fullscreen(false)
            .with_position([0.0, 0.0]);
        if quake::on_hyprland()
            && let Err(e) = quake::prepare()
        {
            eprintln!("sashlight: quake window: {e}");
        }
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, persist_window: false, ..Default::default() };
    let bridge = Arc::new(input::Bridge::default());
    let app_bridge = bridge.clone();
    let mut event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event();
    if is_quake && quake::through_x11() {
        use winit::platform::x11::EventLoopBuilderExtX11;
        event_loop.with_x11();
    }
    let event_loop = event_loop.build()?;
    let inner = eframe::create_native(
        "sashlight",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let server = ipc::Server::start(name, cli.temporary, move || ctx.request_repaint())
                .inspect_err(|e| eprintln!("sashlight: other instances can't reach this window: {e}"))
                .ok();
            let (tab, confirm) = adopted.unzip();
            let origin = tab.map(Origin::Tab).or(restore.map(|id| Origin::Window(id, placing))).unwrap_or(Origin::Nothing);
            let sized = matches!(origin, Origin::Nothing) && !is_quake;
            let mut app = app::App::new(&cc.egui_ctx, engine, settings, app_bridge, server, cli.actions, cli.focus || is_quake, origin);
            // Safe: eframe drops the app before the window
            app.activator = unsafe { activate::Activator::new(cc) };
            if sized && !app.restored {
                app.fit = Some((size, cols, rows, 8));
            }
            if let Some(mut s) = confirm {
                use std::io::Write;
                writeln!(s, "ok")?;
            }
            Ok(Box::new(app))
        }),
        &event_loop,
    );
    let mut wrapper = input::Wrapper { inner, bridge, mods: Default::default() };
    event_loop.run_app(&mut wrapper)?;
    Ok(())
}
