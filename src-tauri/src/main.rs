// Pas de console pour l'app en release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use orchestrator_lib::host;

fn main() {
    // J17 : le même exe sert d'hôte de sessions (`--host`) et donne son
    // identité (`--version-json`) ; sinon, l'application.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match host::mode(&args) {
        host::Mode::Host => std::process::exit(host::run(&args[1..])),
        host::Mode::VersionJson => println!("{}", host::version_json()),
        host::Mode::App => orchestrator_lib::run(),
    }
}
