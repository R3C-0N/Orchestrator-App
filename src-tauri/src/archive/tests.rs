//! Tests de l'archivage (J21) sur dossiers temporaires : jamais `~/.claude`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::manifest::{self, ArchiveState};
use super::*;
use crate::api::types::SessionKey;
use crate::sessions::paths::encode_project_dir;
use crate::sessions::transcript::{load_history, read_subagents};

const SID: &str = "0b8f3c2e-1111-4a6b-9c1d-000000000001";
const CWD: &str = r"C:\demo\projet-j21";
const DAY: Duration = Duration::from_secs(86_400);

struct Fx {
    root: PathBuf,
    roots: Roots,
    project: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn set_age(p: &Path, age: Duration) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - age).unwrap();
}

fn write_aged(p: &Path, data: &str, age: Duration) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
    set_age(p, age);
}

/// Session à trois agents : `a1` et `a2` terminés et vieux (archivables),
/// `a3` terminé mais récent ; `a4` non terminé et vieux ; résultats
/// d'outils : `only1.txt` cité seulement par `a1`, `shared1.txt` cité par
/// `a1` et le fil principal, `kept3.txt` cité par `a3`, `image.png`.
fn fixture(tag: &str) -> Fx {
    let root = std::env::temp_dir().join(format!("orch-j21-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let roots = Roots::under(root.join("claude"), root.join("archives"));
    let project = roots.projects.join(encode_project_dir(CWD));
    let sd = project.join(SID);
    let main = format!(
        "{}\n{}\n{}\n",
        r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"bonjour"}}"#,
        r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_A1","name":"Agent","input":{"description":"premier","prompt":"p","subagent_type":"general-purpose"}}]}}"#,
        r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_A1","content":"pong, voir C:\\x\\tool-results\\shared1.txt"}]}}"#,
    );
    write_aged(&project.join(format!("{SID}.jsonl")), &main, DAY);
    let meta = |tu: &str, finished: bool| {
        format!(
            r#"{{"agentType":"general-purpose","description":"d","toolUseId":"{tu}","requestShape":"foreground"{}}}"#,
            if finished { r#","finished":true"# } else { "" }
        )
    };
    let sub = sd.join("subagents");
    write_aged(
        &sub.join("agent-a1.jsonl"),
        "{\"x\":\"lu C:\\\\x\\\\tool-results\\\\only1.txt et shared1.txt\"}\n",
        8 * DAY,
    );
    write_aged(
        &sub.join("agent-a1.meta.json"),
        &meta("toolu_A1", true),
        8 * DAY,
    );
    write_aged(
        &sub.join("agent-a2.jsonl"),
        &"{\"y\":2}\n".repeat(5000),
        9 * DAY,
    );
    write_aged(
        &sub.join("agent-a2.meta.json"),
        &meta("toolu_A2", true),
        9 * DAY,
    );
    write_aged(
        &sub.join("agent-a3.jsonl"),
        "{\"z\":\"kept3.txt\"}\n",
        2 * DAY,
    );
    write_aged(
        &sub.join("agent-a3.meta.json"),
        &meta("toolu_A3", true),
        2 * DAY,
    );
    write_aged(&sub.join("agent-a4.jsonl"), "{}\n", 10 * DAY);
    write_aged(
        &sub.join("agent-a4.meta.json"),
        &meta("toolu_A4", false),
        10 * DAY,
    );
    write_aged(&sub.join("agent-aside_question-x.jsonl"), "{}\n", 10 * DAY);
    let tr = sd.join("tool-results");
    write_aged(&tr.join("only1.txt"), "seul a1", 8 * DAY);
    write_aged(&tr.join("shared1.txt"), "partagé", 8 * DAY);
    write_aged(&tr.join("kept3.txt"), "a3", 8 * DAY);
    write_aged(&tr.join("image.png"), "png", 8 * DAY);
    std::fs::create_dir_all(&roots.sessions).unwrap();
    Fx {
        root,
        roots,
        project,
    }
}

/// (chemin relatif, octets, date) de tous les fichiers sous `dir`.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, SystemTime)> {
    let mut files = Vec::new();
    mover_walk(dir, &mut files);
    let mut out: Vec<_> = files
        .into_iter()
        .map(|p| {
            (
                p.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                std::fs::read(&p).unwrap(),
                std::fs::metadata(&p).unwrap().modified().unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn mover_walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            mover_walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn names(dir: &Path) -> Vec<String> {
    snapshot(dir).into_iter().map(|s| s.0).collect()
}

#[test]
fn archive_then_restore_is_identical() {
    let fx = fixture("roundtrip");
    let before = snapshot(&fx.project);
    let fp = project_footprint(&fx.roots, CWD, &[], 30).unwrap();
    assert_eq!(fp.len(), 1);
    assert_eq!(fp[0].archivable_agents, 2, "{fp:?}");
    assert_eq!(fp[0].agents, 5);
    assert!(fp[0].blocked.is_none(), "{fp:?}");
    assert!(fp[0].purge_at.is_some());

    let a = mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    assert_eq!((a.agents, a.tool_results), (2, 1), "{a:?}");
    assert!(a.zip_bytes < a.bytes, "{a:?}");
    let after = names(&fx.project);
    let sd = format!("{SID}/");
    for gone in [
        "subagents/agent-a1.jsonl",
        "subagents/agent-a2.jsonl",
        "tool-results/only1.txt",
    ] {
        assert!(
            !after.contains(&format!("{sd}{gone}")),
            "{gone} : {after:?}"
        );
    }
    for kept in [
        "subagents/agent-a1.meta.json",
        "subagents/agent-a2.meta.json",
        "subagents/agent-a3.jsonl",
        "subagents/agent-a4.jsonl",
        "subagents/agent-aside_question-x.jsonl",
        "tool-results/shared1.txt",
        "tool-results/kept3.txt",
        "tool-results/image.png",
    ] {
        assert!(after.contains(&format!("{sd}{kept}")), "{kept} : {after:?}");
    }
    assert!(after.contains(&format!("{SID}.jsonl")));
    // Un zip et un manifeste `done`.
    let ms = manifest::list(&fx.roots.archives.join(encode_project_dir(CWD)).join(SID));
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0].1.state, ArchiveState::Done);
    let fp = project_footprint(&fx.roots, CWD, &[], 30).unwrap();
    assert_eq!(
        (
            fp[0].archivable_agents,
            fp[0].archived_agents,
            fp[0].archives
        ),
        (0, 2, 1)
    );
    assert_eq!(fp[0].archive_bytes, a.zip_bytes);
    let mut missing = archived_threads(&fx.roots, CWD, SID).unwrap();
    missing.sort();
    assert_eq!(missing, ["toolu_A1", "toolu_A2"]);
    assert_eq!(archives_bytes(&fx.roots, None), a.zip_bytes);

    // Restauration à l'identique : octets et dates.
    let r = mover::restore(&fx.roots, CWD, SID).unwrap();
    assert_eq!((r.archives, r.files), (1, 3));
    assert_eq!(snapshot(&fx.project), before);
    assert!(!fx.roots.archives.join(encode_project_dir(CWD)).exists());
    assert!(archived_threads(&fx.roots, CWD, SID).unwrap().is_empty());
}

#[test]
fn history_and_subagents_unchanged_after_archiving() {
    let fx = fixture("history");
    let sub = crate::sessions::paths::subagents_dir(&fx.project, SID);
    let key = SessionKey("k".into());
    let (metas, threads) = read_subagents(&sub);
    let h = load_history(&fx.project, SID, &key).unwrap();
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    let (metas2, threads2) = read_subagents(&sub);
    let h2 = load_history(&fx.project, SID, &key).unwrap();
    assert_eq!(metas, metas2, "méta des agents inchangées");
    assert_eq!(
        (threads, threads2),
        (5, 3),
        "seuls les fils archivés manquent"
    );
    assert_eq!(
        serde_json::to_string(&h.events).unwrap(),
        serde_json::to_string(&h2.events).unwrap()
    );
    assert_eq!((h.lines, h.used, h.bad), (h2.lines, h2.used, h2.bad));
}

#[test]
fn refusals_touch_nothing() {
    let fx = fixture("refusals");
    // Dates exclues : le test en change pour simuler l'activité.
    let content = |d: &Path| {
        snapshot(d)
            .into_iter()
            .map(|(n, b, _)| (n, b))
            .collect::<Vec<_>>()
    };
    let before = content(&fx.project);
    let refused = |r: Res<mover::Archived>| match r {
        Err(ArchiveError::Refused(m)) => m,
        other => panic!("refus attendu : {other:?}"),
    };
    // Ouverte dans un onglet (casse indifférente).
    let m = refused(mover::archive(&fx.roots, CWD, SID, &[SID.to_uppercase()]));
    assert!(m.contains("onglet"), "{m}");
    // Vivante dans un processus du CLI.
    let me = std::process::id();
    let live = fx.roots.sessions.join(format!("{me}.json"));
    std::fs::write(&live, format!("{{\"pid\":{me},\"sessionId\":\"{SID}\"}}")).unwrap();
    let m = refused(mover::archive(&fx.roots, CWD, SID, &[]));
    assert!(m.contains("processus"), "{m}");
    std::fs::remove_file(&live).unwrap();
    // Fil principal modifié il y a moins de 10 min.
    let main = fx.project.join(format!("{SID}.jsonl"));
    set_age(&main, Duration::from_secs(60));
    let m = refused(mover::archive(&fx.roots, CWD, SID, &[]));
    assert!(m.contains("10 min"), "{m}");
    let fp = project_footprint(&fx.roots, CWD, &[], 30).unwrap();
    assert!(fp[0].blocked.as_deref().unwrap().contains("10 min"));
    set_age(&main, DAY);
    // Un fichier du dossier de la session récent.
    let meta4 = fx.project.join(SID).join("subagents/agent-a4.meta.json");
    set_age(&meta4, Duration::from_secs(5));
    let m = refused(mover::archive(&fx.roots, CWD, SID, &[]));
    assert!(m.contains("10 min"), "{m}");
    set_age(&meta4, 10 * DAY);
    // Identifiants refusés : `..`, chemin absolu, non UUID.
    for bad in ["..", r"..\..\x", r"C:\Windows", "/etc", "abc"] {
        let m = refused(mover::archive(&fx.roots, CWD, bad, &[]));
        assert!(m.contains("identifiant"), "{bad} : {m}");
    }
    // Projet inconnu.
    refused(mover::archive(&fx.roots, r"C:\autre", SID, &[]));
    // Restaurer sans archive.
    assert!(matches!(
        mover::restore(&fx.roots, CWD, SID),
        Err(ArchiveError::Refused(_))
    ));
    assert_eq!(content(&fx.project), before);
    assert!(!fx.roots.archives.exists(), "aucune archive créée");
}

#[test]
fn only_old_finished_threads_are_candidates() {
    let fx = fixture("candidates");
    let sub = fx.project.join(SID).join("subagents");
    // Tous récents ou non terminés : rien d'archivable, refus.
    set_age(&sub.join("agent-a1.jsonl"), 6 * DAY);
    set_age(&sub.join("agent-a2.jsonl"), 6 * DAY);
    let before = snapshot(&fx.project);
    assert!(matches!(
        mover::archive(&fx.roots, CWD, SID, &[]),
        Err(ArchiveError::Refused(m)) if m.contains("aucun fil")
    ));
    assert_eq!(snapshot(&fx.project), before);
    // Méta illisible : pas archivable.
    set_age(&sub.join("agent-a1.jsonl"), 8 * DAY);
    std::fs::write(sub.join("agent-a1.meta.json"), "pas du json").unwrap();
    set_age(&sub.join("agent-a1.meta.json"), 8 * DAY);
    let plan = mover::plan(&session_paths(&fx.roots, CWD, SID).unwrap()).unwrap();
    assert_eq!(plan.agents, 0);
}

#[test]
fn tool_results_cited_elsewhere_stay() {
    let fx = fixture("cited");
    let sd = fx.project.join(SID);
    // `only1.txt` cité aussi par un fil restant (`a3`, récent) : gardé.
    std::fs::write(
        sd.join("subagents/agent-a3.jsonl"),
        "{\"z\":\"kept3.txt only1.txt\"}\n",
    )
    .unwrap();
    set_age(&sd.join("subagents/agent-a3.jsonl"), 2 * DAY);
    let plan = mover::plan(&session_paths(&fx.roots, CWD, SID).unwrap()).unwrap();
    assert_eq!(plan.tool_results, 0, "{:?}", plan.files);
    assert_eq!(plan.agents, 2);
    // Citations reconnues : chemin échappé, nom seul ; `x.txtz` non.
    let c = mover::cited_txt(br#"a\\tool-results\\b1.txt "c_2-d.txt" e.txtz f.txt"#);
    let mut c: Vec<_> = c.into_iter().collect();
    c.sort();
    assert_eq!(c, ["b1.txt", "c_2-d.txt", "f.txt"]);
}

#[cfg(windows)]
#[test]
fn junctions_are_refused() {
    let fx = fixture("junction");
    let outside = fx.root.join("dehors");
    std::fs::create_dir_all(outside.join("subagents")).unwrap();
    // Dossier de la session remplacé par une jonction vers l'extérieur.
    let sd = fx.project.join(SID);
    std::fs::rename(&sd, fx.root.join("vrai")).unwrap();
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&sd)
        .arg(&outside)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok);
    assert!(matches!(
        mover::archive(&fx.roots, CWD, SID, &[]),
        Err(ArchiveError::Refused(m)) if m.contains("lien")
    ));
    std::fs::remove_dir(&sd).unwrap();
    std::fs::rename(fx.root.join("vrai"), &sd).unwrap();
    // `subagents` en jonction : aucun fil vu.
    let sub = sd.join("subagents");
    std::fs::rename(&sub, fx.root.join("vrai-sub")).unwrap();
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&sub)
        .arg(fx.root.join("vrai-sub"))
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok);
    assert!(matches!(
        mover::archive(&fx.roots, CWD, SID, &[]),
        Err(ArchiveError::Refused(_))
    ));
    std::fs::remove_dir(&sub).unwrap();
    // Racine des archives : dossier de la session en jonction refusé.
    std::fs::rename(fx.root.join("vrai-sub"), &sub).unwrap();
    let ad = fx.roots.archives.join(encode_project_dir(CWD));
    std::fs::create_dir_all(&ad).unwrap();
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(ad.join(SID))
        .arg(&outside)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok);
    let before = snapshot(&fx.project);
    assert!(matches!(
        mover::archive(&fx.roots, CWD, SID, &[]),
        Err(ArchiveError::Refused(m)) if m.contains("lien")
    ));
    assert_eq!(snapshot(&fx.project), before);
    std::fs::remove_dir(ad.join(SID)).unwrap();
}

#[test]
fn restore_refuses_existing_file() {
    let fx = fixture("conflict");
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    let t = fx.project.join(SID).join("subagents/agent-a2.jsonl");
    std::fs::write(&t, "nouveau").unwrap();
    let before = snapshot(&fx.project);
    assert!(matches!(
        mover::restore(&fx.roots, CWD, SID),
        Err(ArchiveError::Refused(m)) if m.contains("existe déjà")
    ));
    assert_eq!(snapshot(&fx.project), before, "rien d'écrit");
    std::fs::remove_file(&t).unwrap();
    assert_eq!(mover::restore(&fx.roots, CWD, SID).unwrap().files, 3);
}

fn only_manifest(fx: &Fx) -> (PathBuf, manifest::Manifest) {
    let ms = manifest::list(&fx.roots.archives.join(encode_project_dir(CWD)).join(SID));
    assert_eq!(ms.len(), 1);
    ms.into_iter().next().unwrap()
}

#[test]
fn interrupted_writing_is_cancelled() {
    let fx = fixture("int-writing");
    let before = snapshot(&fx.project);
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    mover::restore(&fx.roots, CWD, SID).unwrap();
    // Arrêt simulé pendant l'écriture du zip : manifeste `writing`, zip partiel.
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    let (p, mut m) = only_manifest(&fx);
    // On remet les originaux (ils étaient intacts à ce stade).
    mover::restore(&fx.roots, CWD, SID).unwrap();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    m.state = ArchiveState::Writing;
    manifest::write(&p, &m).unwrap();
    std::fs::write(p.with_file_name(&m.zip), b"PK\x03\x04 tronque").unwrap();
    assert_eq!(recover(&fx.roots), 1);
    assert!(manifest::list(p.parent().unwrap()).is_empty());
    assert!(!p.with_file_name(&m.zip).exists());
    assert_eq!(snapshot(&fx.project), before);
}

#[test]
fn interrupted_deletion_is_finished() {
    let fx = fixture("int-verified");
    let before = snapshot(&fx.project);
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    let (p, mut m) = only_manifest(&fx);
    // Arrêt simulé après la vérification, un seul original supprimé.
    let zip = std::fs::read(p.with_file_name(&m.zip)).unwrap();
    let entries = zip::read_zip(&zip, 1 << 30).unwrap();
    let sd = fx.project.join(SID);
    for e in entries.iter().skip(1) {
        let t = sd.join(&e.name);
        std::fs::write(&t, &e.data).unwrap();
    }
    m.state = ArchiveState::Verified;
    manifest::write(&p, &m).unwrap();
    // Un original modifié depuis : gardé.
    let changed = sd.join(&entries[2].name);
    std::fs::write(&changed, "modifié").unwrap();
    assert_eq!(recover(&fx.roots), 1);
    let (_, m2) = only_manifest(&fx);
    assert_eq!(m2.state, ArchiveState::Done);
    assert!(!sd.join(&entries[1].name).exists(), "identique : supprimé");
    assert!(changed.exists(), "modifié : gardé");
    // Restaurer refuse tant que le fichier modifié est là.
    assert!(mover::restore(&fx.roots, CWD, SID).is_err());
    std::fs::remove_file(&changed).unwrap();
    mover::restore(&fx.roots, CWD, SID).unwrap();
    assert_eq!(snapshot(&fx.project), before);
}

#[test]
fn interrupted_restore_is_finished() {
    let fx = fixture("int-restoring");
    let before = snapshot(&fx.project);
    mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    let (p, mut m) = only_manifest(&fx);
    // Arrêt simulé pendant la restauration : un fichier déjà remis.
    let zip = std::fs::read(p.with_file_name(&m.zip)).unwrap();
    let e = &zip::read_zip(&zip, 1 << 30).unwrap()[0];
    let t = fx.project.join(SID).join(&e.name);
    std::fs::write(&t, &e.data).unwrap();
    let f = &m.files[0];
    std::fs::OpenOptions::new()
        .write(true)
        .open(&t)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::new(f.mtime_secs, f.mtime_nanos))
        .unwrap();
    m.state = ArchiveState::Restoring;
    manifest::write(&p, &m).unwrap();
    assert_eq!(recover(&fx.roots), 1);
    assert!(!p.exists());
    assert_eq!(snapshot(&fx.project), before);
}

#[test]
fn clear_removes_done_archives_only() {
    let fx = fixture("clear");
    let a = mover::archive(&fx.roots, CWD, SID, &[]).unwrap();
    // Une archive d'un autre projet, en cours : gardée.
    let other = fx.roots.archives.join("C--autre").join(SID);
    std::fs::create_dir_all(&other).unwrap();
    let (_, mut m) = only_manifest(&fx);
    m.state = ArchiveState::Writing;
    m.project_dir = "C--autre".into();
    manifest::write(&other.join(format!("x{}", manifest::MANIFEST_SUFFIX)), &m).unwrap();
    assert_eq!(
        clear(&fx.roots, Some(r"C:\inconnu")).unwrap(),
        Cleared::default()
    );
    let c = clear(&fx.roots, Some(CWD)).unwrap();
    assert_eq!(
        c,
        Cleared {
            archives: 1,
            bytes: a.zip_bytes
        }
    );
    assert!(!fx.roots.archives.join(encode_project_dir(CWD)).exists());
    assert_eq!(clear(&fx.roots, None).unwrap().archives, 0);
    assert_eq!(manifest::list(&other).len(), 1);
    // Les fils archivés sont perdus, les méta restent : « fil archivé ».
    assert_eq!(archived_threads(&fx.roots, CWD, SID).unwrap().len(), 2);
}

#[test]
fn cleanup_days_from_settings() {
    let fx = fixture("settings");
    assert_eq!(cleanup_period_days(&fx.roots.config), None);
    std::fs::write(
        fx.roots.config.join("settings.json"),
        r#"{"cleanupPeriodDays": 90}"#,
    )
    .unwrap();
    assert_eq!(cleanup_period_days(&fx.roots.config), Some(90));
    std::fs::write(
        fx.roots.config.join("settings.local.json"),
        r#"{"cleanupPeriodDays": 7}"#,
    )
    .unwrap();
    assert_eq!(cleanup_period_days(&fx.roots.config), Some(7));
    let fp = project_footprint(&fx.roots, CWD, &[], 7).unwrap();
    let main = std::fs::metadata(fx.project.join(format!("{SID}.jsonl"))).unwrap();
    assert_eq!(fp[0].purge_at, Some(ms(main.modified().unwrap() + 7 * DAY)));
}

#[test]
fn stamp_format() {
    let t = std::time::UNIX_EPOCH + Duration::from_millis(1_796_140_621_042);
    assert_eq!(mover::stamp_for_test(t), "20261201T155701042Z");
}
