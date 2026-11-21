//! Hôte de sessions (jalon J17) : processus d'arrière-plan qui possède les
//! `claude.exe`, leurs journaux et leurs Job Objects, et survit au
//! redémarrage de l'app pour une mise à jour du cœur.
//!
//! Forme : le même exe, lancé avec `--host` depuis une copie versionnée
//! (`%LOCALAPPDATA%\orchestrator\host\<empreinte>\orchestrator.exe`), jamais
//! depuis l'exe installé (que l'installeur tuerait et qui ne peut être ni
//! écrasé ni supprimé pendant qu'il tourne). Serveur : [`server`] ; client
//! (côté app) : [`client`] et `api::remote`.

pub mod client;
pub mod lifecycle;
pub mod proto;
pub mod registry;
pub mod runner;
pub mod security;
pub mod server;

/// Argument qui lance l'exe en hôte de sessions.
pub const HOST_ARG: &str = "--host";

/// Argument qui imprime [`crate::build_info::VersionInfo`] en JSON et sort.
pub const VERSION_JSON_ARG: &str = "--version-json";

/// Argument donné au nouvel exe par le lanceur de mise à jour :
/// `--restored <restart_id>` (état des onglets dans `restart.json`).
pub const RESTORED_ARG: &str = "--restored";

/// Point d'entrée de l'hôte (`orchestrator.exe --host`) ; renvoie le code
/// de sortie ([`server::main`], qui installe aussi le journal de l'hôte).
pub fn run(args: &[String]) -> i32 {
    server::main(args)
}

/// Texte imprimé par `--version-json`.
pub fn version_json() -> String {
    serde_json::to_string(&crate::build_info::version_info()).expect("VersionInfo est sérialisable")
}

/// Mode de lancement d'après les arguments (sans le nom du programme).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Application normale.
    App,
    /// `--host` : hôte de sessions.
    Host,
    /// `--version-json` : identité de l'exe, puis sortie.
    VersionJson,
}

/// Mode d'après le premier argument seulement (`<app> --host`,
/// `<app> --version-json`) ; tout le reste est l'application normale.
pub fn mode(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some(HOST_ARG) => Mode::Host,
        Some(VERSION_JSON_ARG) => Mode::VersionJson,
        _ => Mode::App,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_from_first_argument() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(mode(&a(&[])), Mode::App);
        assert_eq!(mode(&a(&["."])), Mode::App);
        assert_eq!(mode(&a(&["--host"])), Mode::Host);
        assert_eq!(mode(&a(&["--version-json"])), Mode::VersionJson);
        assert_eq!(mode(&a(&[".", "--host"])), Mode::App);
    }

    #[test]
    fn version_json_has_the_four_fields() {
        let v: serde_json::Value = serde_json::from_str(&version_json()).unwrap();
        for k in ["build_commit", "contract", "host_fp", "proto"] {
            assert!(v.get(k).is_some(), "{k}");
        }
    }
}
