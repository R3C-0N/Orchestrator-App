//! Archivage et restauration des fichiers d'une session (J21).
//!
//! Archiver : plan (fils archivables, résultats d'outils cités seulement
//! par eux), manifeste `writing`, zip écrit puis relu et vérifié (CRC-32,
//! SHA-256, tailles), manifeste `verified`, originaux inchangés depuis leur
//! lecture (taille, date) supprimés, manifeste `done`. Restaurer : refus si
//! un fichier de même nom existe, manifeste `restoring`, chaque fichier
//! écrit à côté puis renommé avec sa date d'origine, archive supprimée.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::manifest::{self, ArchiveState, Manifest, ManifestFile, MANIFEST_SUFFIX};
use super::{guard, io_err, ms, refused, zip, ArchiveError, Res, Roots, SessionPaths};

/// Plafond d'un fichier lu pour y chercher des citations (au-delà, le
/// fichier compte comme citant tout : rien n'est archivé en doute).
const MAX_SCAN: u64 = 1 << 30;

/// Plafond de la taille d'origine d'une archive (pas de Zip64).
const MAX_ARCHIVE: u64 = 3 * (1 << 30);

/// Étapes où les tests simulent un incident (autre instance, fichier
/// modifié) : appelées sur le fil de l'opération.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Zip vérifié, avant le contrôle des originaux.
    Verified,
    /// Manifeste `verified` écrit, avant le dernier contrôle du zip.
    BeforeDelete,
}

#[cfg(test)]
pub(crate) type Hook = Box<dyn Fn(Stage, &Path)>;

#[cfg(test)]
thread_local! {
    pub(crate) static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn hook(stage: Stage, zip: &Path) {
    HOOK.with(|h| {
        if let Some(f) = h.borrow().as_ref() {
            f(stage, zip)
        }
    });
}

#[cfg(not(test))]
fn hook(_stage: Stage, _zip: &Path) {}

fn sha_hex(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Noms `[A-Za-z0-9_-]+.txt` cités dans `data` (chemins absolus ou noms
/// seuls, échappés ou non).
pub fn cited_txt(data: &[u8]) -> HashSet<String> {
    let mut out = HashSet::new();
    let n = data.len();
    let mut i = 0;
    while i + 4 <= n {
        if data[i] == b'.' && &data[i + 1..i + 4] == b"txt" {
            let after_ok =
                i + 4 == n || !(data[i + 4].is_ascii_alphanumeric() || data[i + 4] == b'_');
            let mut s = i;
            while s > 0
                && (data[s - 1].is_ascii_alphanumeric()
                    || data[s - 1] == b'_'
                    || data[s - 1] == b'-')
            {
                s -= 1;
            }
            if after_ok && s < i {
                out.insert(String::from_utf8_lossy(&data[s..i + 4]).into_owned());
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    out
}

/// Ce qui serait archivé.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// (chemin relatif `subagents/…` ou `tool-results/…`, chemin absolu).
    pub files: Vec<(String, PathBuf)>,
    pub agents: u32,
    pub tool_results: u32,
}

/// Fichiers ordinaires sous `dir` (récursif, liens ignorés).
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if guard::is_link(&p) {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

/// Plan d'archivage d'une session.
pub fn plan(sp: &SessionPaths) -> Res<Plan> {
    let th = super::threads(&sp.session_dir);
    let mut plan = Plan::default();
    if th.archivable.is_empty() {
        return Ok(plan);
    }
    let chosen: HashSet<PathBuf> = th.archivable.iter().map(|a| a.path.clone()).collect();
    for a in &th.archivable {
        plan.files.push((
            format!("subagents/agent-{}.jsonl", a.agent_id),
            a.path.clone(),
        ));
    }
    plan.agents = th.archivable.len() as u32;

    // Résultats d'outils cités par les fils archivés et par rien d'autre.
    let tr_dir = sp.session_dir.join("tool-results");
    let mut candidates: Vec<String> = Vec::new();
    if !guard::is_link(&tr_dir) {
        if let Ok(rd) = std::fs::read_dir(&tr_dir) {
            for e in rd.flatten() {
                if let Some(n) = e.file_name().to_str() {
                    if guard::is_tool_result_name(n) && guard::is_plain_file(&e.path()) {
                        candidates.push(n.to_string());
                    }
                }
            }
        }
    }
    candidates.sort();
    if !candidates.is_empty() {
        let mut by_archived = HashSet::new();
        for a in &th.archivable {
            let d = std::fs::read(&a.path).map_err(|e| io_err("lecture d'un fil", e))?;
            by_archived.extend(cited_txt(&d));
        }
        let mut elsewhere = HashSet::new();
        let mut others = vec![sp.main.clone()];
        walk(&sp.session_dir, &mut others);
        for p in others {
            if chosen.contains(&p) || p.starts_with(&tr_dir) {
                continue;
            }
            let big = std::fs::metadata(&p)
                .map(|m| m.len() > MAX_SCAN)
                .unwrap_or(false);
            if big {
                // Trop gros pour être lu : on suppose qu'il cite tout.
                elsewhere.extend(candidates.iter().cloned());
                break;
            }
            match std::fs::read(&p) {
                Ok(d) => elsewhere.extend(cited_txt(&d)),
                Err(_) if p == sp.main && !p.exists() => {}
                Err(e) => {
                    // Ses citations de résultats d'outils seraient perdues.
                    return refused(format!(
                        "{} illisible ({e}) : archivage refusé, rien n'a été touché",
                        p.strip_prefix(&sp.project_dir).unwrap_or(&p).display()
                    ));
                }
            }
        }
        for n in candidates {
            if by_archived.contains(&n) && !elsewhere.contains(&n) {
                plan.files
                    .push((format!("tool-results/{n}"), tr_dir.join(&n)));
                plan.tool_results += 1;
            }
        }
    }
    Ok(plan)
}

/// Horodatage `AAAAMMJJTHHMMSSmmmZ` (UTC).
fn stamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{day:02}T{:02}{:02}{:02}{:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// Bilan d'un archivage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Archived {
    pub agents: u32,
    pub tool_results: u32,
    pub bytes: u64,
    pub zip_bytes: u64,
}

/// Crée `archives/<projet>/<session>` et le vérifie.
fn archive_dir(roots: &Roots, sp: &SessionPaths) -> Res<PathBuf> {
    std::fs::create_dir_all(&sp.archive_dir).map_err(|e| io_err("dossier des archives", e))?;
    guard::checked_under(&roots.archives, &sp.archive_dir).map_err(ArchiveError::Refused)?;
    Ok(sp.archive_dir.clone())
}

fn write_file_synced(p: &Path, data: &[u8], create_new: bool) -> std::io::Result<std::fs::File> {
    let mut f = if create_new {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)?
    } else {
        std::fs::File::create(p)?
    };
    f.write_all(data)?;
    f.sync_all()?;
    Ok(f)
}

/// Zip relu et vérifié : entrées, taille et SHA-256 des octets vérifiés.
struct VerifiedZip {
    entries: Vec<zip::ZipEntry>,
    len: u64,
    sha256: String,
}

/// Relit le zip et le compare au manifeste. Renvoie les entrées, et la
/// taille et le SHA-256 des octets mêmes qui ont été vérifiés.
fn verify_zip(zip_path: &Path, m: &Manifest) -> Res<VerifiedZip> {
    let bytes = std::fs::read(zip_path).map_err(|e| io_err("relecture du zip", e))?;
    let entries =
        zip::read_zip(&bytes, m.original_bytes()).map_err(|e| io_err("zip invalide", e))?;
    if entries.len() != m.files.len() {
        return Err(ArchiveError::Io(format!(
            "zip invalide : {} entrées au lieu de {}",
            entries.len(),
            m.files.len()
        )));
    }
    for (e, f) in entries.iter().zip(&m.files) {
        if e.name != f.path
            || e.data.len() as u64 != f.size
            || e.crc32 != f.crc32
            || sha_hex(&e.data) != f.sha256
        {
            return Err(ArchiveError::Io(format!(
                "zip invalide : {} diffère",
                f.path
            )));
        }
    }
    Ok(VerifiedZip {
        entries,
        len: bytes.len() as u64,
        sha256: sha_hex(&bytes),
    })
}

/// Zip d'un manifeste : nom `*.zip` sans séparateur, dans le dossier du
/// manifeste.
pub(crate) fn zip_of(man_path: &Path, m: &Manifest) -> Res<PathBuf> {
    if !m.zip.ends_with(".zip") || m.zip.contains(['/', '\\', ':']) || m.zip.starts_with('.') {
        return refused(format!("nom de zip refusé dans le manifeste : {:?}", m.zip));
    }
    Ok(man_path.with_file_name(&m.zip))
}

/// Le zip est toujours celui qui a été vérifié : présent, même taille, même
/// SHA-256 (une autre instance aurait pu le supprimer).
fn zip_unchanged(zip_path: &Path, m: &Manifest) -> bool {
    std::fs::read(zip_path).is_ok_and(|b| {
        b.len() as u64 == m.zip_bytes && !m.zip_sha256.is_empty() && sha_hex(&b) == m.zip_sha256
    })
}

/// Chemin d'origine d'un fichier du manifeste (relatif, vérifié).
fn target_of(session_dir: &Path, rel: &str) -> Res<PathBuf> {
    let ok = match rel.split_once('/') {
        Some(("subagents", n)) => n
            .strip_prefix("agent-")
            .and_then(|x| x.strip_suffix(".jsonl"))
            .is_some_and(guard::is_agent_id),
        Some(("tool-results", n)) => guard::is_tool_result_name(n),
        _ => false,
    };
    if !ok {
        return refused(format!("chemin d'archive refusé : {rel:?}"));
    }
    let (d, n) = rel.split_once('/').unwrap();
    Ok(session_dir.join(d).join(n))
}

/// Archive les anciens fils d'agents de la session (garde-fous vérifiés
/// d'abord ; rien n'est touché en cas de refus). `now` : horloge (tests).
pub fn archive(roots: &Roots, cwd: &str, session_id: &str, open: &[String]) -> Res<Archived> {
    let sp = super::session_paths(roots, cwd, session_id)?;
    if !sp.session_dir.is_dir() {
        return refused("aucun sous-agent dans cette session");
    }
    if let Some(why) = super::blocked(roots, &sp, open) {
        return refused(why);
    }
    let _lock = super::ProcessLock::acquire(roots)?;
    // Archives vérifiées dont la suppression n'a pas abouti : terminées
    // d'abord (mêmes garde-fous, déjà vérifiés ci-dessus).
    let mut finished = Archived::default();
    for (p, m) in manifest::list(&sp.archive_dir) {
        if m.state == ArchiveState::Verified {
            finish_verified(roots, &sp, &p, &m)?;
            finished.agents += m.agents();
            finished.tool_results += m.files.len() as u32 - m.agents();
            finished.bytes += m.original_bytes();
            finished.zip_bytes += m.zip_bytes;
        }
    }
    let plan = plan(&sp)?;
    if plan.agents == 0 {
        if finished.agents > 0 {
            return Ok(finished);
        }
        return refused("aucun fil d'agent archivable (terminé, plus vieux que 7 jours)");
    }

    // Lecture des originaux.
    struct Read {
        rel: String,
        path: PathBuf,
        data: Vec<u8>,
        len: u64,
        mtime: SystemTime,
    }
    let mut read = Vec::new();
    let mut total = 0u64;
    for (rel, path) in &plan.files {
        let md = std::fs::metadata(path).map_err(|e| io_err("lecture", e))?;
        let mtime = md.modified().map_err(|e| io_err("date", e))?;
        let data = std::fs::read(path).map_err(|e| io_err("lecture", e))?;
        total += data.len() as u64;
        if total > MAX_ARCHIVE {
            return refused("plus de 3 Gio à archiver d'un coup");
        }
        read.push(Read {
            rel: rel.clone(),
            path: path.clone(),
            len: data.len() as u64,
            data,
            mtime,
        });
    }

    let dir = archive_dir(roots, &sp)?;
    let mut base = stamp(SystemTime::now());
    while dir.join(format!("{base}.zip")).exists()
        || dir.join(format!("{base}{MANIFEST_SUFFIX}")).exists()
    {
        base.push('x');
    }
    let zip_name = format!("{base}.zip");
    let zip_path = dir.join(&zip_name);
    let man_path = dir.join(format!("{base}{MANIFEST_SUFFIX}"));
    let mut m = Manifest {
        version: manifest::MANIFEST_VERSION,
        state: ArchiveState::Writing,
        session_id: sp.session_id.clone(),
        project_dir: sp.project_name.clone(),
        zip: zip_name,
        created_ms: ms(SystemTime::now()),
        zip_bytes: 0,
        zip_sha256: String::new(),
        files: read
            .iter()
            .map(|r| {
                let d = r.mtime.duration_since(UNIX_EPOCH).unwrap_or_default();
                ManifestFile {
                    path: r.rel.clone(),
                    size: r.len,
                    sha256: sha_hex(&r.data),
                    crc32: zip::crc32(&r.data),
                    mtime_secs: d.as_secs(),
                    mtime_nanos: d.subsec_nanos(),
                }
            })
            .collect(),
    };
    manifest::write(&man_path, &m).map_err(|e| io_err("manifeste", e))?;

    let cancel = |e: ArchiveError| {
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_file(zip_path.with_extension("zip.tmp"));
        let _ = std::fs::remove_file(&man_path);
        e
    };
    let inputs: Vec<zip::ZipInput> = read
        .iter()
        .zip(&m.files)
        .map(|(r, f)| zip::ZipInput {
            name: &r.rel,
            data: &r.data,
            mtime_secs: f.mtime_secs,
        })
        .collect();
    let bytes = zip::write_zip(&inputs).map_err(|e| cancel(io_err("écriture du zip", e)))?;
    drop(inputs);
    let tmp = zip_path.with_extension("zip.tmp");
    write_file_synced(&tmp, &bytes, true).map_err(|e| cancel(io_err("écriture du zip", e)))?;
    std::fs::rename(&tmp, &zip_path).map_err(|e| cancel(io_err("écriture du zip", e)))?;
    drop(bytes);
    let v = verify_zip(&zip_path, &m).map_err(cancel)?;
    m.zip_bytes = v.len;
    m.zip_sha256 = v.sha256;
    hook(Stage::Verified, &zip_path);

    // Originaux inchangés depuis leur lecture ?
    for r in &read {
        let md = std::fs::metadata(&r.path).map_err(|e| cancel(io_err("relecture", e)))?;
        if md.len() != r.len || md.modified().ok() != Some(r.mtime) {
            return Err(cancel(ArchiveError::Refused(format!(
                "{} modifié pendant l'archivage : rien n'a été supprimé",
                r.rel
            ))));
        }
    }
    m.state = ArchiveState::Verified;
    manifest::write(&man_path, &m).map_err(|e| cancel(io_err("manifeste", e)))?;
    hook(Stage::BeforeDelete, &zip_path);
    // Dernier contrôle du zip avant de supprimer quoi que ce soit.
    if !zip_unchanged(&zip_path, &m) {
        return Err(cancel(ArchiveError::Io(
            "le zip a disparu ou changé après sa vérification : archivage annulé, rien n'a été supprimé".into(),
        )));
    }
    for r in &read {
        // Taille et date revérifiées juste avant chaque suppression ; un
        // fichier modifié arrête tout (archive « à terminer », restaurable).
        let same = std::fs::metadata(&r.path)
            .is_ok_and(|md| md.len() == r.len && md.modified().ok() == Some(r.mtime));
        if !same {
            return Err(ArchiveError::Io(format!(
                "{} modifié pendant la suppression : archive à terminer (ou à restaurer)",
                r.rel
            )));
        }
        std::fs::remove_file(&r.path)
            .map_err(|e| io_err(&format!("suppression de {} (archive à terminer)", r.rel), e))?;
    }
    m.state = ArchiveState::Done;
    manifest::write(&man_path, &m).map_err(|e| io_err("manifeste", e))?;
    tracing::info!(
        "archives : {} fil(s) d'agents et {} résultat(s) d'outils de {} archivés ({} → {} octets)",
        plan.agents,
        plan.tool_results,
        sp.session_id,
        m.original_bytes(),
        m.zip_bytes
    );
    Ok(Archived {
        agents: plan.agents,
        tool_results: plan.tool_results,
        bytes: m.original_bytes(),
        zip_bytes: m.zip_bytes,
    })
}

/// Termine une archive `verified` : supprime chaque original encore
/// identique (taille, SHA-256) au contenu archivé, après revérification du
/// zip. Garde-fous de la session à vérifier par l'appelant.
fn finish_verified(roots: &Roots, sp: &SessionPaths, man_path: &Path, m: &Manifest) -> Res<()> {
    let zip_path = zip_of(man_path, m)?;
    verify_zip(&zip_path, m)?;
    if sp.session_dir.exists() {
        guard::checked_under(&roots.projects, &sp.session_dir).map_err(ArchiveError::Refused)?;
    }
    for f in &m.files {
        let t = target_of(&sp.session_dir, &f.path)?;
        if t.exists() && guard::is_plain_file(&t) && file_matches(&t, f) {
            std::fs::remove_file(&t).map_err(|e| io_err("suppression d'un original", e))?;
        }
    }
    let mut m = m.clone();
    m.state = ArchiveState::Done;
    manifest::write(man_path, &m).map_err(|e| io_err("manifeste", e))?;
    tracing::info!("archives : archivage terminé ({})", m.session_id);
    Ok(())
}

/// Bilan d'une restauration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    pub archives: u32,
    pub files: u32,
    pub bytes: u64,
}

fn file_matches(p: &Path, f: &ManifestFile) -> bool {
    std::fs::read(p).is_ok_and(|d| d.len() as u64 == f.size && sha_hex(&d) == f.sha256)
}

/// Remet les fichiers d'une archive en place. `resume` : reprise d'une
/// restauration interrompue (un fichier déjà en place et identique est
/// gardé).
fn restore_one(
    roots: &Roots,
    session_dir: &Path,
    man_path: &Path,
    mut m: Manifest,
) -> Res<(u32, u64)> {
    let zip_path = zip_of(man_path, &m)?;
    let entries = verify_zip(&zip_path, &m)?.entries;
    // `verified` : suppression interrompue, des originaux peuvent rester.
    let resume = matches!(m.state, ArchiveState::Restoring | ArchiveState::Verified);
    let targets: Vec<PathBuf> = m
        .files
        .iter()
        .map(|f| target_of(session_dir, &f.path))
        .collect::<Res<_>>()?;
    for (t, f) in targets.iter().zip(&m.files) {
        if t.exists() && !(resume && file_matches(t, f)) {
            return refused(format!(
                "{} existe déjà : restauration refusée, rien n'a été écrit",
                f.path
            ));
        }
    }
    m.state = ArchiveState::Restoring;
    manifest::write(man_path, &m).map_err(|e| io_err("manifeste", e))?;
    let (mut n, mut bytes) = (0, 0);
    for ((t, f), e) in targets.iter().zip(&m.files).zip(&entries) {
        if t.exists() {
            continue; // reprise : déjà en place et identique
        }
        let parent = t.parent().expect("parent");
        std::fs::create_dir_all(parent).map_err(|e| io_err("dossier", e))?;
        guard::checked_under(&roots.projects, parent).map_err(ArchiveError::Refused)?;
        let tmp = parent.join(format!(
            ".{}.restore",
            t.file_name().and_then(|n| n.to_str()).unwrap_or("x")
        ));
        let _ = std::fs::remove_file(&tmp);
        let file = write_file_synced(&tmp, &e.data, true).map_err(|e| io_err("écriture", e))?;
        let when = UNIX_EPOCH + Duration::new(f.mtime_secs, f.mtime_nanos);
        file.set_modified(when).map_err(|e| io_err("date", e))?;
        drop(file);
        if t.exists() {
            let _ = std::fs::remove_file(&tmp);
            return refused(format!("{} apparu pendant la restauration", f.path));
        }
        std::fs::rename(&tmp, t).map_err(|e| io_err("renommage", e))?;
        n += 1;
        bytes += f.size;
    }
    std::fs::remove_file(&zip_path).map_err(|e| io_err("suppression du zip", e))?;
    std::fs::remove_file(man_path).map_err(|e| io_err("suppression du manifeste", e))?;
    Ok((n, bytes))
}

/// Restaure toutes les archives de la session, de la plus ancienne à la
/// plus récente. Refus (rien d'écrit) si un fichier de même nom existe.
pub fn restore(roots: &Roots, cwd: &str, session_id: &str) -> Res<Restored> {
    let sp = super::session_paths(roots, cwd, session_id)?;
    if !sp.archive_dir.is_dir() {
        return refused("aucune archive pour cette session");
    }
    guard::checked_under(&roots.archives, &sp.archive_dir).map_err(ArchiveError::Refused)?;
    let _lock = super::ProcessLock::acquire(roots)?;
    let list: Vec<(PathBuf, Manifest)> = manifest::list(&sp.archive_dir)
        .into_iter()
        .filter(|(_, m)| {
            matches!(
                m.state,
                ArchiveState::Done | ArchiveState::Restoring | ArchiveState::Verified
            )
        })
        .collect();
    if list.is_empty() {
        return refused("aucune archive terminée pour cette session");
    }
    // Conflits vérifiés pour toutes les archives avant d'écrire quoi que ce soit.
    let mut names = HashSet::new();
    for (_, m) in &list {
        for f in &m.files {
            let t = target_of(&sp.session_dir, &f.path)?;
            if !names.insert(f.path.clone()) {
                return refused(format!(
                    "{} présent dans deux archives de cette session (archivée deux fois ?) : \
                     supprimez l'archive en double (zip et manifeste de même horodatage) dans {}, puis réessayez",
                    f.path,
                    sp.archive_dir.display()
                ));
            }
            let resumable = matches!(m.state, ArchiveState::Restoring | ArchiveState::Verified);
            if t.exists() && !(resumable && file_matches(&t, f)) {
                return refused(format!(
                    "{} existe déjà : restauration refusée, rien n'a été écrit",
                    f.path
                ));
            }
        }
    }
    let mut r = Restored::default();
    for (p, m) in list {
        let (n, b) = restore_one(roots, &sp.session_dir, &p, m)?;
        r.archives += 1;
        r.files += n;
        r.bytes += b;
    }
    let _ = std::fs::remove_dir(&sp.archive_dir);
    if let Some(pd) = sp.archive_dir.parent() {
        let _ = std::fs::remove_dir(pd);
    }
    Ok(r)
}

/// Reprise d'une opération interrompue (voir [`manifest`]).
pub fn recover_one(roots: &Roots, man_path: &Path, m: &Manifest) -> Res<()> {
    if !guard::is_project_dir_name(&m.project_dir)
        || !crate::sessions::paths::is_session_id(&m.session_id)
    {
        return refused("manifeste aux noms refusés");
    }
    let project = roots.projects.join(&m.project_dir);
    let session_dir = project.join(&m.session_id);
    let zip_path = zip_of(man_path, m)?;
    match m.state {
        ArchiveState::Done => Ok(()),
        ArchiveState::Writing => {
            // Une autre instance peut être en train d'écrire (le verrou
            // l'exclut déjà) : seulement un manifeste ancien.
            let recent = |p: &Path| p.exists() && guard::age(p) < guard::QUIET;
            let age_ms = ms(SystemTime::now()).saturating_sub(m.created_ms);
            if age_ms < guard::QUIET.as_millis() as u64
                || recent(man_path)
                || recent(&zip_path)
                || recent(&zip_path.with_extension("zip.tmp"))
            {
                return refused("archivage en cours d'écriture depuis moins de 10 min : laissé");
            }
            // Originaux intacts : on annule.
            let _ = std::fs::remove_file(&zip_path);
            let _ = std::fs::remove_file(zip_path.with_extension("zip.tmp"));
            std::fs::remove_file(man_path).map_err(|e| io_err("manifeste", e))?;
            tracing::info!("archives : archivage interrompu annulé ({})", m.session_id);
            Ok(())
        }
        ArchiveState::Verified => {
            // Zip vérifié : on termine la suppression des originaux encore
            // identiques, avec les garde-fous (session vivante ou récente ;
            // aucun onglet n'est encore ouvert au démarrage).
            let sp = SessionPaths {
                session_id: m.session_id.clone(),
                cwd: String::new(),
                project_name: m.project_dir.clone(),
                main: project.join(format!("{}.jsonl", m.session_id)),
                session_dir,
                archive_dir: man_path.parent().unwrap_or(Path::new("")).to_path_buf(),
                project_dir: project,
            };
            if let Some(why) = super::blocked(roots, &sp, &[]) {
                return refused(format!("archive à terminer plus tard : {why}"));
            }
            finish_verified(roots, &sp, man_path, m)
        }
        ArchiveState::Restoring => {
            if !project.is_dir() {
                return refused("projet absent");
            }
            restore_one(roots, &session_dir, man_path, m.clone()).map(|_| {
                tracing::info!(
                    "archives : restauration interrompue terminée ({})",
                    m.session_id
                );
            })
        }
    }
}

#[cfg(test)]
pub(crate) fn stamp_for_test(t: SystemTime) -> String {
    stamp(t)
}
