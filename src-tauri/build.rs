// Déclare les commandes de l'app : tauri-build génère pour chacune une
// permission `allow-<commande>` / `deny-<commande>` (kebab-case). Une commande
// absente de la capability de la fenêtre est alors refusée à l'appel.
//
// J14 (spec, décisions 16 et 18) : injecte aussi deux constantes de
// compilation, lues par `crate::build_info` :
// - `ORCH_BUILD_COMMIT` : commit à partir duquel l'exe est compilé (le clone
//   de l'app s'y place) ; `unknown` hors dépôt git ; remplaçable par la
//   variable d'environnement du même nom ;
// - `ORCH_CONTRACT` : empreinte du contrat interface <-> cœur (FNV-1a 64 bits
//   des fichiers de `CONTRACT_FILES`, fins de ligne `\r` retirées). Le même
//   calcul est fait côté interface par `tools/contract-fingerprint.mjs`.
//
// J17 (hôte de sessions) : deux constantes de plus :
// - `ORCH_HOST_FP` : empreinte du code de l'hôte (même FNV-1a, fichiers `.rs`
//   des dossiers de `HOST_FILES`, récursivement, et fichiers cités). Deux exe
//   de même empreinte ont le même hôte : la nouvelle app se rattache à
//   l'hôte en cours ; sinon repli (attente du repos, puis `--resume`) ;
// - `ORCH_HOST_FILES` : la liste elle-même, séparée par `;`, lue par le
//   test qui vérifie que le code de l'hôte n'importe rien d'autre
//   (`build_info::tests`).
use std::path::{Path, PathBuf};

const COMMANDS: &[&str] = &[
    "get_launch_info",
    "start_session",
    "send_message",
    "interrupt",
    "set_model",
    "answer_question",
    "skip_question",
    "list_projects",
    "list_sessions",
    "load_history",
    "stop_session",
    "get_diagnostics",
    // J14 : auto-amélioration.
    "attach_sessions",
    "ui_ready",
    "get_ui_info",
    "improve_start",
    "improve_cancel",
    "ui_rollback",
    // J16 : onglet d'amélioration (conversation avec la session dédiée).
    "improve_send",
    "improve_validate",
    "improve_interrupt",
    "improve_dismiss",
    // J17 : mise à jour du cœur en arrière-plan et redémarrage.
    "prepare_restart",
    "restart_now",
    "core_build_retry",
    // J18 : accès mobile (Remote Control de claude.ai/code).
    "remote_control",
    "open_url",
    // J19 : formulaire dynamique natif.
    "form_answer",
    "form_resend",
    // J20 : fiche d'un fichier de l'orbe (éditeur associé ou Explorateur).
    "open_path",
    // J21 : archivage des fils des anciens sous-agents (décision 30).
    "session_footprint",
    "archive_subagents",
    "restore_archive",
    "clear_archives",
    "archived_threads",
];

/// Fichiers du contrat, relatifs à la racine du dépôt. Un dossier compte pour
/// ses fichiers `.ts` directs.
const CONTRACT_FILES: &[&str] = &[
    "src-tauri/build.rs",
    "src-tauri/capabilities/default.json",
    "src/lib/core/bindings",
];

/// Code de l'hôte de sessions (J17), relatif à la racine du dépôt : un
/// dossier compte pour ses fichiers `.rs`, récursivement. Garder en accord
/// avec les `use crate::…` de ces modules (test `host_files_are_closed`).
const HOST_FILES: &[&str] = &[
    "src-tauri/src/host",
    "src-tauri/src/process",
    "src-tauri/src/protocol",
    "src-tauri/src/state",
    "src-tauri/src/sessions",
    "src-tauri/src/api/types.rs",
    "src-tauri/src/api/events.rs",
    "src-tauri/src/errors.rs",
    "src-tauri/src/build_info.rs",
    "src-tauri/src/logging.rs",
    "src-tauri/src/colors.rs",
    "src-tauri/Cargo.toml",
    "src-tauri/Cargo.lock",
];

fn fnv1a(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= u64::from(*b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn contract_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for rel in CONTRACT_FILES {
        let p = root.join(rel);
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.ends_with(".ts") {
                        out.push((format!("{rel}/{name}"), e.path()));
                    }
                }
            }
        } else {
            out.push((rel.to_string(), p));
        }
    }
    out.sort();
    out
}

fn contract_fingerprint(root: &Path) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (rel, path) in contract_files(root) {
        println!("cargo:rerun-if-changed={}", path.display());
        let content: Vec<u8> = std::fs::read(&path)
            .unwrap_or_default()
            .into_iter()
            .filter(|b| *b != b'\r')
            .collect();
        fnv1a(&mut h, rel.as_bytes());
        fnv1a(&mut h, &[0]);
        fnv1a(&mut h, &content);
        fnv1a(&mut h, &[0]);
    }
    format!("{h:016x}")
}

fn rs_files(rel: &str, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = format!("{rel}/{name}");
        let path = e.path();
        if path.is_dir() {
            rs_files(&rel, &path, out);
        } else if name.ends_with(".rs") {
            out.push((rel, path));
        }
    }
}

fn host_fingerprint(root: &Path) -> String {
    let mut files = Vec::new();
    for rel in HOST_FILES {
        let p = root.join(rel);
        if p.is_dir() {
            println!("cargo:rerun-if-changed={}", p.display());
            rs_files(rel, &p, &mut files);
        } else {
            files.push((rel.to_string(), p));
        }
    }
    files.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (rel, path) in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let content: Vec<u8> = std::fs::read(&path)
            .unwrap_or_default()
            .into_iter()
            .filter(|b| *b != b'\r')
            .collect();
        fnv1a(&mut h, rel.as_bytes());
        fnv1a(&mut h, &[0]);
        fnv1a(&mut h, &content);
        fnv1a(&mut h, &[0]);
    }
    format!("{h:016x}")
}

fn build_commit(root: &Path) -> String {
    println!("cargo:rerun-if-env-changed=ORCH_BUILD_COMMIT");
    if let Ok(c) = std::env::var("ORCH_BUILD_COMMIT") {
        if !c.trim().is_empty() {
            return c.trim().to_string();
        }
    }
    let git = root.join(".git");
    if git.is_dir() {
        for p in ["HEAD", "refs/heads", "packed-refs"] {
            let p = git.join(p);
            if p.exists() {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
    }
    std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().expect("racine du dépôt").to_path_buf();
    println!("cargo:rustc-env=ORCH_BUILD_COMMIT={}", build_commit(&root));
    println!(
        "cargo:rustc-env=ORCH_CONTRACT={}",
        contract_fingerprint(&root)
    );
    println!("cargo:rustc-env=ORCH_HOST_FP={}", host_fingerprint(&root));
    println!("cargo:rustc-env=ORCH_HOST_FILES={}", HOST_FILES.join(";"));

    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("échec de tauri-build");
}
