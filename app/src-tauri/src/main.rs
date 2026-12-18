// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Started by an AI assistant as its MCP server: no window, just stdio.
    if std::env::args().any(|a| a == "--mcp") {
        return obelisk_lib::mcp_serve();
    }
    // Any assistant tool from a shell, for when the assistant's MCP link dropped: obelisk-mcp.exe --call <tool> [json].
    if std::env::args().nth(1).as_deref() == Some("--call") {
        std::process::exit(obelisk_lib::mcp_call_cli(std::env::args().skip(2).collect()));
    }
    // Asked by the installer (clean install) and the uninstaller, while no Obelisk window runs.
    if std::env::args().any(|a| a == "--reset-data") {
        return obelisk_lib::reset_data();
    }
    if std::env::args().any(|a| a == "--uninstall-cleanup") {
        let keep_data = std::env::args().any(|a| a == "--keep-data");
        if let Err(e) = obelisk_lib::uninstall_cleanup(keep_data) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    // A chat that must start Obelisk through explorer.exe (which drops arguments) says so first: the next start is quiet.
    if std::env::args().nth(1).is_some_and(|a| a.eq_ignore_ascii_case("--quiet-next")) {
        std::process::exit(if obelisk_lib::quiet_next() { 0 } else { 1 });
    }
    // Obelisk's window must see the real AppData (Prism's config, its modpacks), not another app's private copy.
    // Every start that opens the window leaves the sandbox, whatever its options (a boxed Obelisk has no chat link);
    // only the print-and-exit options below stay.
    if !std::env::args().skip(1).any(|a| a == "--build-id") && obelisk_lib::leave_sandbox() {
        return;
    }
    if std::env::args().any(|a| a == "--build-id") {
        return println!("{}", obelisk_lib::build_id());
    }
    obelisk_lib::run()
}
