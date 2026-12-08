#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    let code = swiftfetch_bridge::host::main_entry();
    if code != 0 {
        std::process::exit(code);
    }
}
