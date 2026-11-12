fn main() {
    // Headless runs (`--snap`, `--tree`, `--script`) skip the single-instance claim, so
    // acceptance scripts and tests run alongside an open app.
    let headless = std::env::args().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script"));
    // A later launch hands over to the running instance, which Rune brings forward.
    if !headless && !rune::single_instance("com.driveviewer.app") {
        return;
    }
    rune::App::new(dv_app::spec())
        .titlebar(rune::Titlebar::new(dv_app::view::TITLEBAR_HEIGHT))
        .run();
}
