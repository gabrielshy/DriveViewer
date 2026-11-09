fn main() {
    rune::App::new(dv_app::spec())
        .titlebar(rune::Titlebar::new(dv_app::view::TITLEBAR_HEIGHT))
        .run();
}
