#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(err) = cairn_desktop_lib::run() {
        eprintln!("cairn failed to start: {err}");
        std::process::exit(1);
    }
}
