//! Constantes de compilation injectées par `build.rs` (J14).

/// Commit à partir duquel l'exe a été compilé (`unknown` hors dépôt git).
/// Le clone de l'app se place sur ce commit (spec, décision 16).
pub const BUILD_COMMIT: &str = env!("ORCH_BUILD_COMMIT");

/// Empreinte du contrat interface <-> cœur (spec, décision 18). Même calcul
/// que `tools/contract-fingerprint.mjs`.
pub const CONTRACT: &str = env!("ORCH_CONTRACT");

/// J17 : empreinte du code de l'hôte de sessions (`HOST_FILES` de
/// `build.rs`). La nouvelle app se rattache à un hôte de même empreinte ;
/// sinon repli : attente du repos de toutes les sessions, puis `--resume`.
pub const HOST_FINGERPRINT: &str = env!("ORCH_HOST_FP");

/// J17 : fichiers et dossiers du code de l'hôte, relatifs à la racine du
/// dépôt (séparés par `;`), tels que `build.rs` les a hachés.
pub const HOST_FILES: &str = env!("ORCH_HOST_FILES");

/// Identité de cet exe, imprimée par `orchestrator.exe --version-json`
/// (J17) : la compilation en arrière-plan la lit sur l'exe produit pour
/// choisir entre rattachement à l'hôte en cours et repli.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VersionInfo {
    pub build_commit: String,
    pub contract: String,
    pub host_fp: String,
    pub proto: u32,
}

/// [`VersionInfo`] de cet exe.
pub fn version_info() -> VersionInfo {
    VersionInfo {
        build_commit: BUILD_COMMIT.to_string(),
        contract: CONTRACT.to_string(),
        host_fp: HOST_FINGERPRINT.to_string(),
        proto: crate::host::proto::PROTOCOL_VERSION,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_constants_are_set() {
        assert_eq!(HOST_FINGERPRINT.len(), 16);
        assert!(HOST_FINGERPRINT.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(HOST_FILES.split(';').any(|f| f == "src-tauri/src/host"));
        let v: VersionInfo =
            serde_json::from_str(&serde_json::to_string(&version_info()).unwrap()).unwrap();
        assert_eq!(v, version_info());
    }

    /// Modules (chemins `crate::…`) que le code de l'hôte peut importer :
    /// ceux de `HOST_FILES`. Exception tolérée : `selfupdate::data_dir`
    /// (un chemin, `sessions/list.rs`).
    fn host_module(path: &str) -> Option<String> {
        let p = path.strip_prefix("src-tauri/src/")?;
        let p = p.strip_suffix(".rs").unwrap_or(p);
        Some(p.replace('/', "::"))
    }

    fn rs_under(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                rs_under(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// Le code de l'hôte n'importe que des modules de `HOST_FILES` : sinon
    /// une modification hors de la liste changerait l'hôte sans changer son
    /// empreinte (critère 10 du jalon J17).
    #[test]
    fn host_files_are_closed() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let allowed: Vec<String> = HOST_FILES.split(';').filter_map(host_module).collect();
        let ok = |m: &str| {
            m == "selfupdate::data_dir"
                || allowed
                    .iter()
                    .any(|a| m == a || m.starts_with(&format!("{a}::")))
        };
        let mut files = Vec::new();
        for rel in HOST_FILES.split(';') {
            let p = root.join(rel);
            if p.is_dir() {
                rs_under(&p, &mut files);
            } else if rel.ends_with(".rs") {
                files.push(p);
            }
        }
        assert!(files.len() > 10, "{files:?}");
        let mut bad = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for (i, _) in text.match_indices("crate::") {
                let rest = &text[i + "crate::".len()..];
                let path: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':')
                    .collect();
                let path = path.trim_end_matches(':');
                // Chemin `a::b::Type` après `crate` : on garde les segments
                // en minuscules (modules), pas le nom du type.
                let mods: Vec<&str> = path
                    .split("::")
                    .take_while(|s| s.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
                    .collect();
                let m = mods.join("::");
                if !m.is_empty() && !ok(&m) && !(1..mods.len()).any(|n| ok(&mods[..n].join("::"))) {
                    bad.push(format!("{} : crate::{m}", f.display()));
                }
            }
        }
        assert!(bad.is_empty(), "imports hors de HOST_FILES : {bad:#?}");
    }

    #[test]
    fn constants_are_set() {
        assert!(!BUILD_COMMIT.is_empty());
        assert_eq!(CONTRACT.len(), 16);
        assert!(CONTRACT.chars().all(|c| c.is_ascii_hexdigit()));
    }

    /// Le calcul de Node donne la même empreinte (sauté si `node` manque).
    #[test]
    fn node_fingerprint_matches() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let Ok(out) = std::process::Command::new("node")
            .arg("tools/contract-fingerprint.mjs")
            .current_dir(&root)
            .output()
        else {
            eprintln!("node absent : test sauté");
            return;
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), CONTRACT);
    }
}
