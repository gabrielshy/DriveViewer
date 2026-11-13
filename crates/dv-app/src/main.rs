// Release builds are GUI programs: Start with Windows (`--background`) must not open a console
// window at login. Debug builds keep the console for development output; acceptance scripts
// redirect stderr either way.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Headless runs (`--snap`, `--tree`, `--script`) skip the single-instance claim, the tray
    // and the app handle, so acceptance scripts and tests run alongside an open app.
    let headless = args
        .iter()
        .any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script"));
    // Start with Windows launches with `--background`: tray only, no window until the user
    // opens it or a drive is plugged in. Rune ignores flags it does not know.
    let background = !headless && args.iter().any(|a| a == "--background");
    // A later launch hands over to the running instance, which Rune brings forward.
    if !headless && !rune::single_instance("com.driveviewer.app") {
        return;
    }
    // The quit link with no running instance to hand it to: nothing to quit.
    if !headless && args.iter().any(|a| dv_app::is_quit_link(a)) {
        return;
    }
    let mut app =
        rune::App::new(dv_app::spec()).titlebar(rune::Titlebar::new(dv_app::view::TITLEBAR_HEIGHT));
    if headless {
        app.run();
        return;
    }
    dv_app::logging::init(&dv_app::state::cache_dir());
    // Only a normal launch may write the Start with Windows registry value; tests and
    // headless runs never install the writer.
    dv_app::state::install_autostart_writer(dv_app::settings::set_autostart);
    app = app
        .keep_running()
        .on_close(dv_app::on_close)
        .on_quit(dv_app::on_quit)
        .on_reopen(dv_app::on_reopen)
        .on_open_url(dv_app::on_open_url);
    if background {
        app = app.windowless();
        dv_app::logging::log("dv: started in the background");
    }
    let handle = app.handle();
    dv_app::state::set_app_handle(handle.clone(), background);
    match dv_app::tray::start(handle) {
        Ok(tray) => dv_app::tray::keep(tray),
        Err(e) => dv_app::logging::log(format!("dv: no tray icon: {e}")),
    }
    app.run();
    // `on_quit` already took the icon down; this covers a loop that ended without it. After a
    // window existed the process can end within a moment of `run` returning, so nothing that
    // must happen belongs here.
    dv_app::tray::remove();
    dv_app::logging::log("dv: exited");
}
