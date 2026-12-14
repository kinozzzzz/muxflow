#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--check-fonts")
    {
        muxflow_gpui::fonts::check_embedded_fonts();
        return;
    }
    #[cfg(windows)]
    if let Some(result) = desktop_core::windows::run_open_request() {
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    muxflow_gpui::perf::start_clock();
    muxflow_gpui::app::run();
}
