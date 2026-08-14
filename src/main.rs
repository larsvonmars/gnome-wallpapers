mod app;
mod config;
mod rotation;
mod ui;
mod wallpaper;

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--background") {
        app::run_daemon()
    } else {
        app::run_gui()
    }
}
