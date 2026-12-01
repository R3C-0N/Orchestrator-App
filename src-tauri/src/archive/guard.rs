//! Garde-fous de l'archivage (J21, décision 30) : noms, chemins, session
//! vivante ou ouverte, âges.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Un fil d'agent n'est archivé que s'il n'a pas été modifié depuis 7 jours
/// (décision de l'utilisateur, 2026-12-01).
pub const MIN_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Refus si un fichier de la session a été modifié depuis moins de 10 min
/// (session peut-être en cours hors de l'app).
pub const QUIET: Duration = Duration::from_secs(10 * 60);

/// `<id>` d'un fil d'agent : `[a-z0-9]{1,64}` (forme constatée
/// `agent-a1b398e8aace011e1`). Les autres fils (`agent-aside_question-…`,
/// `.forked-skill…`) ne sont jamais archivés.
pub fn is_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Nom d'un résultat d'outil archivable : `[A-Za-z0-9_-]{1,64}.txt`.
pub fn is_tool_result_name(name: &str) -> bool {
    name.strip_suffix(".txt").is_some_and(|stem| {
        !stem.is_empty()
            && stem.len() <= 64
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// Nom de dossier de projet encodé : `[A-Za-z0-9-]{1,255}`.
pub fn is_project_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Vrai si `p` est un point d'analyse (lien symbolique, jonction, …) ou
/// n'existe pas.
pub fn is_link(p: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return true;
    };
    if m.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Fichier ordinaire, pas un lien.
pub fn is_plain_file(p: &Path) -> bool {
    !is_link(p) && p.is_file()
}

/// `path` existe, n'est pas un lien, pas plus que ses parents jusqu'à
/// `root` (exclu), et sa forme résolue est sous la forme résolue de `root`.
/// Renvoie la forme résolue.
pub fn checked_under(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let root_c = std::fs::canonicalize(root).map_err(|e| format!("{} : {e}", root.display()))?;
    let rel = path
        .strip_prefix(root)
        .map_err(|_| format!("{} hors de {}", path.display(), root.display()))?;
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(n) => cur.push(n),
            _ => return Err(format!("chemin refusé : {}", path.display())),
        }
        if is_link(&cur) {
            return Err(format!("lien ou jonction refusé : {}", cur.display()));
        }
    }
    let c = std::fs::canonicalize(path).map_err(|e| format!("{} : {e}", path.display()))?;
    if !c.starts_with(&root_c) || c == root_c {
        return Err(format!("{} hors de {}", c.display(), root_c.display()));
    }
    Ok(c)
}

/// Âge d'un fichier (0 si la date est dans le futur ou illisible : traité
/// comme récent).
pub fn age(p: &Path) -> Duration {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .unwrap_or(Duration::ZERO)
}

/// Vrai si un fichier sous `dir` (récursivement, sans suivre les liens) a
/// été modifié depuis moins de `quiet`.
pub fn recently_modified(dir: &Path, quiet: Duration) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in rd.flatten() {
        let p = e.path();
        if is_link(&p) {
            continue;
        }
        if p.is_dir() {
            if recently_modified(&p, quiet) {
                return true;
            }
        } else if age(&p) < quiet {
            return true;
        }
    }
    false
}

/// La session `session_id` tourne dans un processus du CLI : un fichier
/// `<config>/sessions/<pid>.json` la cite et son `pid` vit avec la même
/// date de création (`procStart`, FILETIME). Constat de J21 : seules les
/// sessions interactives y figurent, pas celles en `-p` (l'app) ; d'où les
/// autres garde-fous (onglets ouverts, fichiers modifiés depuis 10 min).
pub fn session_is_live(sessions_dir: &Path, session_id: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(sessions_dir) else {
        return false;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(v) = std::fs::read(&p)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            continue;
        };
        if v.get("sessionId").and_then(|s| s.as_str()) != Some(session_id) {
            continue;
        }
        let Some(pid) = v
            .get("pid")
            .and_then(|p| p.as_u64())
            .and_then(|p| u32::try_from(p).ok())
        else {
            // Fichier qui cite la session sans pid lisible : prudence.
            return true;
        };
        let start = v.get("procStart").and_then(|s| match s {
            serde_json::Value::String(s) => s.parse::<u64>().ok(),
            serde_json::Value::Number(n) => n.as_u64(),
            _ => None,
        });
        if process_alive(pid, start) {
            return true;
        }
    }
    false
}

/// Le processus `pid` vit ; si `start` (FILETIME) est donné, sa date de
/// création doit être la même (pid réutilisé sinon).
#[cfg(windows)]
pub fn process_alive(pid: u32, start: Option<u64>) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const STILL_ACTIVE: u32 = 259;
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return false;
    }
    let mut code = 0u32;
    let alive = unsafe { GetExitCodeProcess(h, &mut code) } != 0 && code == STILL_ACTIVE;
    let mut same = true;
    if alive {
        if let Some(start) = start {
            let z = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut c, mut x, mut k, mut u) = (z, z, z, z);
            if unsafe { GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) } != 0 {
                let ft = (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime);
                same = ft == start;
            }
        }
    }
    unsafe { CloseHandle(h) };
    alive && same
}

#[cfg(not(windows))]
pub fn process_alive(pid: u32, _start: Option<u64>) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_agent_id("a1b398e8aace011e1"));
        for bad in [
            "",
            "A1",
            "aside_question-x",
            "a-b",
            "../x",
            "a.b",
            &"a".repeat(65),
        ] {
            assert!(!is_agent_id(bad), "{bad}");
        }
        assert!(is_tool_result_name("bct6c1b9t.txt"));
        assert!(is_tool_result_name("a_B-9.txt"));
        for bad in [
            "x.png",
            ".txt",
            "..\\x.txt",
            "a/b.txt",
            "a b.txt",
            "x.txt.exe",
        ] {
            assert!(!is_tool_result_name(bad), "{bad}");
        }
        assert!(is_project_dir_name("H--user-Code-x"));
        assert!(!is_project_dir_name(".."));
        assert!(!is_project_dir_name("a\\b"));
    }

    #[test]
    fn checked_under_refuses_escapes() {
        let root = std::env::temp_dir().join(format!("orch-j21-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("p/s")).unwrap();
        assert!(checked_under(&root, &root.join("p/s")).is_ok());
        assert!(checked_under(&root, &root.join("p/../p/s")).is_err(), "..");
        assert!(
            checked_under(&root, &std::env::temp_dir()).is_err(),
            "hors racine"
        );
        assert!(checked_under(&root, &root).is_err(), "la racine elle-même");
        assert!(checked_under(&root, &root.join("absent")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Jonction (Windows, sans droit d'administrateur) : refusée.
    #[cfg(windows)]
    #[test]
    fn junction_is_refused() {
        let root = std::env::temp_dir().join(format!("orch-j21-junc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("in")).unwrap();
        let outside =
            std::env::temp_dir().join(format!("orch-j21-junc-out-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("in").join("j"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");
        assert!(is_link(&root.join("in/j")));
        assert!(checked_under(&root, &root.join("in/j")).is_err());
        let _ = std::fs::remove_dir(root.join("in/j"));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn live_session_file() {
        let dir = std::env::temp_dir().join(format!("orch-j21-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let id = "11111111-2222-4333-8444-555555555555";
        assert!(!session_is_live(&dir, id));
        // Ce processus : vivant (sans date de création donnée).
        let me = std::process::id();
        std::fs::write(
            dir.join(format!("{me}.json")),
            format!("{{\"pid\":{me},\"sessionId\":\"{id}\"}}"),
        )
        .unwrap();
        assert!(session_is_live(&dir, id));
        assert!(!session_is_live(
            &dir,
            "22222222-2222-4333-8444-555555555555"
        ));
        // Même pid, autre date de création : pid réutilisé, pas vivant.
        std::fs::write(
            dir.join(format!("{me}.json")),
            format!("{{\"pid\":{me},\"sessionId\":\"{id}\",\"procStart\":\"12345\"}}"),
        )
        .unwrap();
        #[cfg(windows)]
        assert!(!session_is_live(&dir, id));
        // Pid mort.
        std::fs::write(
            dir.join(format!("{me}.json")),
            format!("{{\"pid\":4294967290,\"sessionId\":\"{id}\"}}"),
        )
        .unwrap();
        assert!(!session_is_live(&dir, id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
