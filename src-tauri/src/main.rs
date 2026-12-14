// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args();
    let _exe = args.next();
    if args.next().as_deref() == Some("mcp-bridge") {
        let code = providerdock_lib::run_mcp_bridge_cli(args.collect());
        std::process::exit(code);
    }
    providerdock_lib::run()
}
