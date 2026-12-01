//! Le contrat entre le cœur Rust et l'interface (plan 1.5).
/// J21 : archivage des fils des anciens sous-agents.
pub mod archive;
pub mod backend;
pub mod commands;
pub mod events;
/// J20 : fiche d'un fichier de l'orbe (`open_path`).
pub mod files;
pub mod pasted;
pub mod remote;
pub mod self_update;
pub mod types;
