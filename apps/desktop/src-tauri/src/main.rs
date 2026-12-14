#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--mcp-stdio") {
        if let Err(err) = cairn_desktop_lib::run_mcp_stdio() {
            eprintln!("cairn --mcp-stdio failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(err) = cairn_desktop_lib::run() {
        eprintln!("cairn failed to start: {err}");
        std::process::exit(1);
    }
}
