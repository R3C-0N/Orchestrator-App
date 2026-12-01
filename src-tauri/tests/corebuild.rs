//! J17, étape C : compilation du cœur en arrière-plan et préparation du
//! redémarrage (`selfupdate::corebuild`), sur un dépôt git temporaire, avec
//! une compilation simulée ([`FakeBuilder`] : aucun `tauri build` réel) et un
//! hôte de sessions simulé ([`FakeHost`]). Chaque test nettoie son dossier.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orchestrator_lib::api::types::{CoreError, CoreUpdateStatus, RestartState, RestartTab};
use orchestrator_lib::build_info::VersionInfo;
use orchestrator_lib::host::proto::{RunUpdate, RESTART_HOLD_MAX};
use orchestrator_lib::selfupdate::corebuild::{
    peek_restart, read_state, sha256_hex, take_restart, write_restart, write_state, BuildPhase,
    BuildRecord, CoreBuilder, CorePaths, CoreUpdater, HostIdentity, RestartHost, MIN_FREE_BYTES,
    RESTART_MAX_AGE, RESTART_MAX_BYTES,
};
use orchestrator_lib::selfupdate::pipeline::{clone_deps_in_use, mark_clone_deps};
use orchestrator_lib::selfupdate::BoxFut;

// --- Outils de test -----------------------------------------------------------

/// Dossier temporaire d'un test, supprimé au drop (même après un échec).
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("orch-corebuild-{name}-{}", std::process::id()));
        if d.exists() {
            let _ = std::fs::remove_dir_all(&d);
        }
        std::fs::create_dir_all(&d).unwrap();
        TempRoot(d)
    }
}

impl std::ops::Deref for TempRoot {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        // `remove_dir_all` ne suit pas les jonctions.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} : {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Clone simulé : un dépôt avec un commit (`marker.txt`, `package-lock.json`
/// si `lock`) ; renvoie le commit.
fn make_clone(dir: &Path, lock: bool) -> String {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@example.invalid"]);
    git(dir, &["config", "user.name", "test"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("marker.txt"), "cœur modifié").unwrap();
    std::fs::write(dir.join(".gitignore"), "node_modules\n").unwrap();
    if lock {
        std::fs::write(dir.join("package-lock.json"), "{\"lock\":1}").unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "c1"]);
    git(dir, &["rev-parse", "HEAD"])
}

const HOST_FP: &str = "0123456789abcdef";
const PROTO: u32 = 1;

/// Compilation simulée : écrit un faux exe dans `target\release`, rend une
/// identité `--version-json` dérivée de son contenu.
#[derive(Default)]
struct FakeBuilder {
    builds: AtomicUsize,
    deps: AtomicUsize,
    fail: Mutex<Option<String>>,
    /// Commit annoncé par l'exe (sinon celui demandé).
    announce: Mutex<Option<String>>,
    /// À chaque build : `marker.txt` présent, `node_modules` est un lien.
    seen: Mutex<Vec<(bool, bool)>>,
    /// Retarde le build (ms).
    delay_ms: u64,
    /// Build de ce commit très lent (60 s) : sert à vérifier l'abandon.
    slow: Mutex<Option<String>>,
    /// Builds dont le futur a été abandonné avant sa fin.
    aborted: Arc<AtomicUsize>,
    /// Clone observé à chaque build : bail tenu sur son `node_modules`.
    watch_clone: Mutex<Option<PathBuf>>,
    leased: Mutex<Vec<bool>>,
}

/// Compte un abandon si le futur du build est détruit avant sa fin.
struct AbortFlag(Arc<AtomicUsize>, bool);

impl Drop for AbortFlag {
    fn drop(&mut self) {
        if self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn is_reparse(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
    }
}

impl CoreBuilder for FakeBuilder {
    fn install_deps<'a>(&'a self, tree: &'a Path) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            self.deps.fetch_add(1, Ordering::SeqCst);
            std::fs::create_dir_all(tree.join("node_modules")).map_err(|e| e.to_string())
        })
    }

    fn build<'a>(
        &'a self,
        tree: &'a Path,
        target: &'a Path,
        commit: &'a str,
    ) -> BoxFut<'a, Result<PathBuf, String>> {
        Box::pin(async move {
            self.builds.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push((
                tree.join("marker.txt").is_file(),
                is_reparse(&tree.join("node_modules")),
            ));
            if let Some(c) = self.watch_clone.lock().unwrap().clone() {
                self.leased.lock().unwrap().push(clone_deps_in_use(&c));
            }
            let mut flag = AbortFlag(self.aborted.clone(), true);
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            if self.slow.lock().unwrap().as_deref() == Some(commit) {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            flag.1 = false;
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(format!("tauri build a échoué :\n{e}"));
            }
            let dir = target.join("release");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let exe = dir.join("orchestrator.exe");
            let announced = self
                .announce
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| commit.to_string());
            std::fs::write(&exe, format!("exe {announced}")).map_err(|e| e.to_string())?;
            Ok(exe)
        })
    }

    fn version<'a>(&'a self, exe: &'a Path) -> BoxFut<'a, Result<VersionInfo, String>> {
        Box::pin(async move {
            let text = std::fs::read_to_string(exe).map_err(|e| e.to_string())?;
            Ok(VersionInfo {
                build_commit: text.trim_start_matches("exe ").to_string(),
                contract: "fedcba9876543210".into(),
                host_fp: HOST_FP.into(),
                proto: PROTO,
            })
        })
    }
}

/// Hôte de sessions simulé.
#[derive(Default)]
struct FakeHost {
    identity: Option<HostIdentity>,
    idle: AtomicBool,
    calls: Mutex<Vec<String>>,
    updates: Mutex<Vec<RunUpdate>>,
    fail_update: Option<String>,
    /// Retarde la réponse à `all_idle` (ms).
    idle_delay_ms: u64,
}

impl FakeHost {
    fn with(fp: Option<&str>, idle: bool) -> Arc<Self> {
        Arc::new(FakeHost {
            identity: fp.map(|f| HostIdentity {
                host_fp: f.into(),
                proto: PROTO,
            }),
            idle: AtomicBool::new(idle),
            ..Default::default()
        })
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl RestartHost for FakeHost {
    fn identity(&self) -> Option<HostIdentity> {
        self.identity.clone()
    }
    fn all_idle(&self) -> BoxFut<'_, Result<bool, CoreError>> {
        Box::pin(async move {
            if self.idle_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.idle_delay_ms)).await;
            }
            Ok(self.idle.load(Ordering::SeqCst))
        })
    }
    fn hold_for_restart(&self, within: Duration) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(format!("hold {}", within.as_secs()));
            Ok(())
        })
    }
    fn run_update(&self, update: RunUpdate) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("run_update".into());
            if let Some(e) = &self.fail_update {
                return Err(CoreError::Io(e.clone()));
            }
            self.updates.lock().unwrap().push(update);
            Ok(())
        })
    }
}

struct Setup {
    root: TempRoot,
    commit: String,
    paths: CorePaths,
    builder: Arc<FakeBuilder>,
}

fn setup(name: &str, lock: bool, builder: FakeBuilder) -> Setup {
    let root = TempRoot::new(name);
    let clone = root.join("repo");
    let commit = make_clone(&clone, lock);
    let paths = CorePaths::new(root.join("data"), clone);
    Setup {
        root,
        commit,
        paths,
        builder: Arc::new(builder),
    }
}

impl Setup {
    fn updater(&self) -> CoreUpdater {
        CoreUpdater::new(self.paths.clone(), self.builder.clone())
            .with_free_space(Arc::new(|_| Some(MIN_FREE_BYTES + 1)))
            .with_current_commit("unknown")
            .with_installed(self.root.join("install").join("orchestrator.exe"))
            .with_idle_poll(Duration::from_millis(20))
    }

    fn arc(&self) -> Arc<CoreUpdater> {
        Arc::new(self.updater())
    }
}

/// Attend la fin de la compilation (au plus 60 s).
async fn settled(core: &CoreUpdater) -> CoreUpdateStatus {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let st = core.status();
        if !matches!(st, CoreUpdateStatus::Building { .. }) {
            return st;
        }
        assert!(Instant::now() < deadline, "compilation sans fin : {st:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn worktrees(clone: &Path) -> usize {
    git(clone, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count()
}

fn sample_state(draft: &str) -> RestartState {
    RestartState {
        tabs: vec![RestartTab {
            session: None,
            cli_session_id: Some("11111111-2222-3333-4444-555555555555".into()),
            cwd: Some("C:\\projet".into()),
            draft: draft.into(),
            sent: vec!["bonjour".into()],
        }],
        active: 0,
        ui: "{}".into(),
    }
}

// --- Compilation --------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn build_success_copies_exe_with_sha_and_removes_worktree() {
    let s = setup("ok", true, FakeBuilder::default());
    // `node_modules` du clone, à jour (témoin du dernier `npm ci`), relié au
    // worktree (même package-lock.json), sous bail pendant le build.
    std::fs::create_dir_all(s.paths.clone.join("node_modules").join("pkg")).unwrap();
    std::fs::write(
        s.paths.clone.join("node_modules").join("pkg").join("a.js"),
        "1",
    )
    .unwrap();
    mark_clone_deps(&s.paths.clone).unwrap();
    *s.builder.watch_clone.lock().unwrap() = Some(s.paths.clone.clone());
    // Ancienne version de `update\` : supprimée après le succès.
    let old = s.paths.update_dir().join("abcdef1234567");
    std::fs::create_dir_all(&old).unwrap();

    let core = s.arc();
    assert!(core.request(&s.commit));
    assert!(matches!(core.status(), CoreUpdateStatus::Building { .. }));
    // Même commit redemandé : pas de seconde compilation.
    assert!(!core.request(&s.commit));
    let st = settled(&core).await;
    assert_eq!(
        st,
        CoreUpdateStatus::Ready {
            commit: s.commit.clone(),
            reattach: false
        }
    );

    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 1);
    assert_eq!(
        s.builder.deps.load(Ordering::SeqCst),
        0,
        "node_modules relié"
    );
    let seen = s.builder.seen.lock().unwrap().clone();
    assert_eq!(seen, vec![(true, true)], "worktree sur le commit, jonction");
    assert_eq!(
        *s.builder.leased.lock().unwrap(),
        [true],
        "bail pendant le build"
    );
    assert!(!clone_deps_in_use(&s.paths.clone), "bail rendu");

    let exe = s.paths.exe_for(&s.commit);
    assert!(exe.is_file());
    let rec = read_state(&s.paths.state_file()).unwrap();
    assert_eq!(rec.commit, s.commit);
    let BuildPhase::Ready(b) = &rec.phase else {
        panic!("{rec:?}")
    };
    assert_eq!(b.sha256, sha256_hex(&exe).unwrap());
    assert_eq!(b.sha256.len(), 64);
    assert_eq!(b.version.build_commit, s.commit);
    assert_eq!(PathBuf::from(&b.exe), exe);

    // Worktree supprimé, clone et son `node_modules` intacts.
    assert!(!s.paths.worktree_for(&s.commit).exists());
    assert_eq!(worktrees(&s.paths.clone), 1);
    assert!(s
        .paths
        .clone
        .join("node_modules")
        .join("pkg")
        .join("a.js")
        .is_file());
    assert!(!old.exists(), "ancienne version de update\\ supprimée");
}

/// `node_modules` du clone périmé (installé pour un autre `package-lock.json`,
/// ou sans témoin) : pas de jonction, `npm ci` dans le worktree de build.
#[tokio::test(flavor = "multi_thread")]
async fn stale_clone_deps_are_not_linked_into_build() {
    let s = setup("stale-deps", true, FakeBuilder::default());
    std::fs::create_dir_all(s.paths.clone.join("node_modules").join("pkg")).unwrap();
    *s.builder.watch_clone.lock().unwrap() = Some(s.paths.clone.clone());
    let core = s.arc();
    assert!(core.request(&s.commit));
    assert!(matches!(
        settled(&core).await,
        CoreUpdateStatus::Ready { .. }
    ));
    assert_eq!(
        s.builder.deps.load(Ordering::SeqCst),
        1,
        "npm ci du worktree"
    );
    assert_eq!(
        *s.builder.seen.lock().unwrap(),
        [(true, false)],
        "pas de jonction"
    );
    assert_eq!(*s.builder.leased.lock().unwrap(), [false], "pas de bail");
}

#[tokio::test(flavor = "multi_thread")]
async fn build_failure_has_reason_then_retry_rebuilds() {
    let s = setup("fail", false, FakeBuilder::default());
    *s.builder.fail.lock().unwrap() = Some("error[E0308]: mismatched types".into());
    let core = s.arc();
    core.request(&s.commit);
    let st = settled(&core).await;
    let CoreUpdateStatus::Failed { commit, reason } = &st else {
        panic!("{st:?}")
    };
    assert_eq!(commit, &s.commit);
    assert!(reason.contains("E0308"), "{reason}");
    assert_eq!(s.builder.deps.load(Ordering::SeqCst), 1, "npm ci sans lock");
    assert!(
        !s.paths.worktree_for(&s.commit).exists(),
        "worktree supprimé"
    );
    assert_eq!(worktrees(&s.paths.clone), 1);
    assert!(matches!(
        read_state(&s.paths.state_file()).unwrap().phase,
        BuildPhase::Failed { .. }
    ));
    // Pas de redémarrage possible.
    assert!(core.restart_now(false, false).await.is_err());

    // « Réessayer » : recompilation.
    *s.builder.fail.lock().unwrap() = None;
    let st = core.retry().unwrap();
    assert!(matches!(st, CoreUpdateStatus::Building { .. }), "{st:?}");
    assert!(matches!(
        settled(&core).await,
        CoreUpdateStatus::Ready { .. }
    ));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn exe_announcing_another_commit_is_refused() {
    let s = setup("announce", false, FakeBuilder::default());
    *s.builder.announce.lock().unwrap() = Some("unknown".into());
    let core = s.arc();
    core.request(&s.commit);
    let st = settled(&core).await;
    let CoreUpdateStatus::Failed { reason, .. } = &st else {
        panic!("{st:?}")
    };
    assert!(reason.contains("annonce le commit unknown"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn disk_guard_refuses_below_10_go() {
    let s = setup("disk", false, FakeBuilder::default());
    let seen = Arc::new(Mutex::new(None::<PathBuf>));
    let seen2 = seen.clone();
    let core = Arc::new(s.updater().with_free_space(Arc::new(move |p: &Path| {
        *seen2.lock().unwrap() = Some(p.to_path_buf());
        Some(4 * 1024 * 1024 * 1024)
    })));
    core.request(&s.commit);
    let st = settled(&core).await;
    let CoreUpdateStatus::Failed { reason, .. } = &st else {
        panic!("{st:?}")
    };
    assert!(reason.contains("place insuffisante"), "{reason}");
    assert!(reason.contains("4.0 Go libres"), "{reason}");
    assert!(reason.contains("10 Go requis"), "{reason}");
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 0);
    assert_eq!(worktrees(&s.paths.clone), 1, "aucun worktree créé");
    // La garde porte sur le disque de CARGO_TARGET_DIR.
    assert_eq!(seen.lock().unwrap().clone(), Some(s.paths.target.clone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn newer_commit_supersedes_a_running_build() {
    let s = setup(
        "newer",
        false,
        FakeBuilder {
            delay_ms: 300,
            ..Default::default()
        },
    );
    std::fs::write(s.paths.clone.join("marker.txt"), "v2").unwrap();
    git(&s.paths.clone, &["commit", "-q", "-am", "c2"]);
    let c2 = git(&s.paths.clone, &["rev-parse", "HEAD"]);
    let core = s.arc();
    core.request(&s.commit);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(core.request(&c2));
    let st = settled(&core).await;
    assert_eq!(
        st,
        CoreUpdateStatus::Ready {
            commit: c2.clone(),
            reattach: false
        }
    );
    assert!(!s.paths.update_dir().join(&s.commit).exists());
    assert!(s.paths.exe_for(&c2).is_file());
}

/// Deuxième commit (enfant du premier) dans le clone.
fn second_commit(clone: &Path) -> String {
    std::fs::write(clone.join("marker.txt"), "v2").unwrap();
    git(clone, &["commit", "-q", "-am", "c2"]);
    git(clone, &["rev-parse", "HEAD"])
}

#[tokio::test(flavor = "multi_thread")]
async fn superseded_build_is_really_aborted() {
    let s = setup("abort", false, FakeBuilder::default());
    *s.builder.slow.lock().unwrap() = Some(s.commit.clone());
    let c2 = second_commit(&s.paths.clone);
    let core = s.arc();
    core.request(&s.commit);
    let deadline = Instant::now() + Duration::from_secs(20);
    while s.builder.builds.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "build de c1 jamais lancé");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let t = Instant::now();
    assert!(core.request(&c2));
    let st = settled(&core).await;
    // Le build de c1 (60 s) n'a pas été attendu : son futur est abandonné.
    assert!(t.elapsed() < Duration::from_secs(30), "{:?}", t.elapsed());
    assert_eq!(
        st,
        CoreUpdateStatus::Ready {
            commit: c2.clone(),
            reattach: false
        }
    );
    assert_eq!(s.builder.aborted.load(Ordering::SeqCst), 1);
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 2);
    assert!(!s.paths.worktree_for(&s.commit).exists());
    assert!(!s.paths.update_dir().join(&s.commit).exists());
    assert_eq!(worktrees(&s.paths.clone), 1);
}

// --- État persistant et reprise -----------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn resume_never_offers_an_older_commit() {
    let s = setup("older", false, FakeBuilder::default());
    let c1 = s.commit.clone();
    let c2 = second_commit(&s.paths.clone);
    // Exe prêt de c1, mais l'exe en cours est c2 (plus récent).
    std::fs::create_dir_all(s.paths.exe_for(&c1).parent().unwrap()).unwrap();
    std::fs::write(s.paths.exe_for(&c1), "exe c1").unwrap();
    let ready = |commit: &str| BuildRecord {
        commit: commit.to_string(),
        since: 1,
        phase: BuildPhase::Ready(orchestrator_lib::selfupdate::corebuild::BuiltExe {
            exe: s.paths.exe_for(commit).to_string_lossy().into_owned(),
            sha256: sha256_hex(&s.paths.exe_for(commit)).unwrap_or_default(),
            version: VersionInfo {
                build_commit: commit.into(),
                contract: "c".into(),
                host_fp: HOST_FP.into(),
                proto: PROTO,
            },
        }),
    };
    write_state(&s.paths.state_file(), &ready(&c1)).unwrap();
    let core = Arc::new(s.updater().with_current_commit(c2.clone()));
    assert_eq!(core.resume().await, None);
    assert_eq!(core.status(), CoreUpdateStatus::Idle);
    assert!(!s.paths.update_dir().exists());

    // L'inverse (exe en cours c1, prêt c2) reste proposé.
    std::fs::create_dir_all(s.paths.exe_for(&c2).parent().unwrap()).unwrap();
    std::fs::write(s.paths.exe_for(&c2), "exe c2").unwrap();
    write_state(&s.paths.state_file(), &ready(&c2)).unwrap();
    let core = Arc::new(s.updater().with_current_commit(c1.clone()));
    assert_eq!(core.resume().await.as_deref(), Some(c2.as_str()));
    assert!(matches!(core.status(), CoreUpdateStatus::Ready { .. }));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_required_is_cleared_once_the_exe_is_on_the_commit() {
    use orchestrator_lib::api::self_update::{settle_restart_required, visible_restart_required};
    let s = setup("required", false, FakeBuilder::default());
    let core = ready(&s).await;
    // Avant le redémarrage : le commit attend une relance.
    let slot = Mutex::new(None);
    settle_restart_required(&slot, core.resume().await);
    assert_eq!(slot.lock().unwrap().as_deref(), Some(s.commit.as_str()));
    // Après : l'exe en cours est ce commit.
    let after = Arc::new(s.updater().with_current_commit(s.commit.clone()));
    let slot = Mutex::new(Some(s.commit.clone()));
    settle_restart_required(&slot, after.resume().await);
    assert_eq!(*slot.lock().unwrap(), None);
    assert_eq!(after.status(), CoreUpdateStatus::Idle);
    // Et jamais affiché pour le commit de l'exe en cours.
    assert_eq!(
        visible_restart_required(Some(s.commit.clone()), &s.commit[..12]),
        None
    );
    assert_eq!(
        visible_restart_required(Some(s.commit.clone()), "unknown"),
        Some(s.commit.clone())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn state_is_persistent_and_unfinished_build_resumes() {
    let s = setup("resume", false, FakeBuilder::default());
    // App fermée pendant une compilation : état `building`, worktree resté.
    write_state(
        &s.paths.state_file(),
        &BuildRecord {
            commit: s.commit.clone(),
            since: 1,
            phase: BuildPhase::Building,
        },
    )
    .unwrap();
    let left = s.paths.worktree_for(&s.commit);
    git(
        &s.paths.clone,
        &[
            "worktree",
            "add",
            "--detach",
            &left.to_string_lossy(),
            &s.commit,
        ],
    );
    assert_eq!(worktrees(&s.paths.clone), 2);

    let core = s.arc();
    assert_eq!(core.resume().await.as_deref(), Some(s.commit.as_str()));
    assert!(matches!(
        settled(&core).await,
        CoreUpdateStatus::Ready { .. }
    ));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 1);
    assert_eq!(worktrees(&s.paths.clone), 1);
    assert!(
        core.record().unwrap().since > 1,
        "compilation reprise : nouveau départ"
    );

    // Relance de l'app : exe prêt retrouvé, sans recompiler.
    let core2 = s.arc();
    assert_eq!(core2.resume().await.as_deref(), Some(s.commit.as_str()));
    assert!(matches!(core2.status(), CoreUpdateStatus::Ready { .. }));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 1);

    // Exe modifié entre-temps : recompilé.
    std::fs::write(s.paths.exe_for(&s.commit), "abîmé").unwrap();
    let core3 = s.arc();
    core3.resume().await;
    assert!(matches!(
        settled(&core3).await,
        CoreUpdateStatus::Ready { .. }
    ));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 2);

    // Lancement sur l'exe mis à jour (même commit) : `update\` vidé.
    let core4 = Arc::new(s.updater().with_current_commit(s.commit.clone()));
    assert_eq!(core4.resume().await, None);
    assert_eq!(core4.status(), CoreUpdateStatus::Idle);
    assert!(!s.paths.update_dir().exists());
    // Et pas de compilation demandée pour le commit de l'exe en cours.
    assert!(!core4.request(&s.commit));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_state_survives_a_restart() {
    let s = setup("failed-persist", false, FakeBuilder::default());
    write_state(
        &s.paths.state_file(),
        &BuildRecord {
            commit: s.commit.clone(),
            since: 5,
            phase: BuildPhase::Failed {
                reason: "place insuffisante".into(),
                built: None,
            },
        },
    )
    .unwrap();
    let core = s.arc();
    core.resume().await;
    assert_eq!(
        core.status(),
        CoreUpdateStatus::Failed {
            commit: s.commit.clone(),
            reason: "place insuffisante".into()
        }
    );
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 0);
}

// --- Rattachement ou repli ----------------------------------------------------

async fn ready(s: &Setup) -> Arc<CoreUpdater> {
    let core = s.arc();
    core.request(&s.commit);
    assert!(matches!(
        settled(&core).await,
        CoreUpdateStatus::Ready { .. }
    ));
    core
}

#[tokio::test(flavor = "multi_thread")]
async fn reattach_or_fallback_follows_host_fp() {
    let s = setup("reattach", false, FakeBuilder::default());
    let core = ready(&s).await;
    // Sans hôte : repli.
    assert!(matches!(
        core.status(),
        CoreUpdateStatus::Ready {
            reattach: false,
            ..
        }
    ));
    core.set_host(FakeHost::with(Some(HOST_FP), true));
    assert!(matches!(
        core.status(),
        CoreUpdateStatus::Ready { reattach: true, .. }
    ));
    core.set_host(FakeHost::with(Some("ffffffffffffffff"), true));
    assert!(matches!(
        core.status(),
        CoreUpdateStatus::Ready {
            reattach: false,
            ..
        }
    ));
    let other_proto = Arc::new(FakeHost {
        identity: Some(HostIdentity {
            host_fp: HOST_FP.into(),
            proto: PROTO + 1,
        }),
        ..Default::default()
    });
    core.set_host(other_proto);
    assert!(matches!(
        core.status(),
        CoreUpdateStatus::Ready {
            reattach: false,
            ..
        }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_now_refused_during_an_improve_cycle() {
    let s = setup("refused", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = FakeHost::with(Some(HOST_FP), true);
    core.set_host(host.clone());
    let err = core.restart_now(false, true).await.unwrap_err();
    assert!(err.to_string().contains("amélioration en cours"), "{err}");
    assert!(host.calls().is_empty());
    assert!(matches!(core.status(), CoreUpdateStatus::Ready { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_now_reattach_holds_then_runs_update() {
    let s = setup("install", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = FakeHost::with(Some(HOST_FP), false);
    core.set_host(host.clone());
    let closed = Arc::new(AtomicUsize::new(0));
    let c2 = closed.clone();
    core.set_on_installing(Arc::new(move || {
        c2.fetch_add(1, Ordering::SeqCst);
    }));
    let id = write_restart(&s.paths.restart_file(), &sample_state("brouillon"), now()).unwrap();

    // Rattachement : pas d'attente du repos (sessions occupées).
    let st = core.restart_now(false, false).await.unwrap();
    assert_eq!(
        st,
        CoreUpdateStatus::Installing {
            commit: s.commit.clone()
        }
    );
    assert!(core.is_installing());
    assert_eq!(
        host.calls(),
        vec![
            format!("hold {}", RESTART_HOLD_MAX.as_secs()),
            "run_update".into()
        ]
    );
    let u = host.updates.lock().unwrap()[0].clone();
    assert_eq!(PathBuf::from(&u.exe), s.paths.exe_for(&s.commit));
    assert_eq!(u.sha256, sha256_hex(&s.paths.exe_for(&s.commit)).unwrap());
    assert_eq!(
        PathBuf::from(&u.installed),
        s.root.join("install").join("orchestrator.exe")
    );
    assert_eq!(u.restart_id, id, "identifiant de restart.json");
    assert_eq!(u.old_pid, std::process::id());
    assert_eq!(closed.load(Ordering::SeqCst), 1, "app fermée");
    // Deuxième clic : refusé, rien de plus.
    let err = core.restart_now(false, false).await.unwrap_err();
    assert!(err.to_string().contains("déjà en cours"), "{err}");
    assert_eq!(host.calls().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_restart_now_installs_once() {
    let s = setup("double", false, FakeBuilder::default());
    let core = ready(&s).await;
    // Repli, sessions au repos, réponse lente : les deux appels se
    // chevauchent pendant `all_idle`.
    let host = Arc::new(FakeHost {
        identity: Some(HostIdentity {
            host_fp: "ffffffffffffffff".into(),
            proto: PROTO,
        }),
        idle: AtomicBool::new(true),
        idle_delay_ms: 200,
        ..Default::default()
    });
    core.set_host(host.clone());
    let (a, b) = tokio::join!(
        core.restart_now(false, false),
        core.restart_now(false, false)
    );
    let oks = [&a, &b].iter().filter(|r| r.is_ok()).count();
    assert_eq!(oks, 1, "{a:?} / {b:?}");
    let err = [a, b].into_iter().find_map(Result::err).unwrap();
    assert!(err.to_string().contains("déjà en cours"), "{err}");
    assert_eq!(host.calls(), vec!["run_update".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sha_is_checked_again_after_waiting_for_idle() {
    let s = setup("sha-wait", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = FakeHost::with(Some("ffffffffffffffff"), false);
    core.set_host(host.clone());
    assert!(matches!(
        core.restart_now(false, false).await.unwrap(),
        CoreUpdateStatus::WaitingIdle { .. }
    ));
    // Exe modifié pendant l'attente, puis repos.
    std::fs::write(s.paths.exe_for(&s.commit), "remplacé").unwrap();
    host.idle.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while matches!(core.status(), CoreUpdateStatus::WaitingIdle { .. }) {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(host.calls().is_empty(), "aucun RunUpdate");
    assert!(matches!(core.status(), CoreUpdateStatus::Failed { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn improve_cycle_started_while_waiting_postpones_install() {
    let s = setup("improve-wait", false, FakeBuilder::default());
    let core = ready(&s).await;
    let improving = Arc::new(AtomicBool::new(false));
    let flag = improving.clone();
    core.set_improve_running(Arc::new(move || flag.load(Ordering::SeqCst)));
    let host = FakeHost::with(Some("ffffffffffffffff"), false);
    core.set_host(host.clone());
    assert!(matches!(
        core.restart_now(false, false).await.unwrap(),
        CoreUpdateStatus::WaitingIdle { .. }
    ));
    // Un cycle démarre pendant l'attente, puis les sessions se reposent.
    improving.store(true, Ordering::SeqCst);
    host.idle.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(host.calls().is_empty(), "installation reportée");
    assert!(matches!(
        core.status(),
        CoreUpdateStatus::WaitingIdle { .. }
    ));
    let err = core.restart_now(true, false).await.unwrap_err();
    assert!(err.to_string().contains("amélioration en cours"), "{err}");
    // Fin du cycle : installation.
    improving.store(false, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !core.is_installing() {
        assert!(Instant::now() < deadline, "{:?}", core.status());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(host.calls(), vec!["run_update".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_now_fallback_waits_for_idle() {
    let s = setup("fallback", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = FakeHost::with(Some("ffffffffffffffff"), false);
    core.set_host(host.clone());
    let st = core.restart_now(false, false).await.unwrap();
    let CoreUpdateStatus::WaitingIdle { force_after_ms, .. } = st else {
        panic!("{st:?}")
    };
    assert_eq!(force_after_ms, 600_000);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        host.calls().is_empty(),
        "rien tant que les sessions travaillent"
    );
    // « Redémarrer quand même » refusé avant 10 min.
    let err = core.restart_now(true, false).await.unwrap_err();
    assert!(err.to_string().contains("10 min"), "{err}");

    // Repos atteint : remplacement sans `HoldForRestart`.
    host.idle.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !core.is_installing() {
        assert!(Instant::now() < deadline, "{:?}", core.status());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(host.calls(), vec!["run_update".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_now_fallback_force_after_the_delay() {
    let s = setup("force", false, FakeBuilder::default());
    let core = s.updater().with_force_after(Duration::from_millis(150));
    let core = Arc::new(core);
    core.request(&s.commit);
    settled(&core).await;
    let host = FakeHost::with(None, false);
    core.set_host(host.clone());
    assert!(matches!(
        core.restart_now(true, false).await.unwrap(),
        CoreUpdateStatus::WaitingIdle {
            force_after_ms: 150,
            ..
        }
    ));
    assert!(core.restart_now(true, false).await.is_err());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(matches!(
        core.restart_now(true, false).await.unwrap(),
        CoreUpdateStatus::Installing { .. }
    ));
    assert_eq!(host.calls(), vec!["run_update".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn replacement_failure_keeps_the_exe_for_retry() {
    let s = setup("runfail", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = Arc::new(FakeHost {
        identity: Some(HostIdentity {
            host_fp: HOST_FP.into(),
            proto: PROTO,
        }),
        fail_update: Some("lanceur indisponible".into()),
        ..Default::default()
    });
    core.set_host(host.clone());
    assert!(core.restart_now(false, false).await.is_err());
    // Maintien de l'hôte libéré : `HoldForRestart(0)` après l'échec.
    assert_eq!(
        host.calls(),
        vec![
            format!("hold {}", RESTART_HOLD_MAX.as_secs()),
            "run_update".into(),
            "hold 0".into()
        ]
    );
    let st = core.status();
    let CoreUpdateStatus::Failed { reason, .. } = &st else {
        panic!("{st:?}")
    };
    assert!(reason.contains("lanceur indisponible"), "{reason}");
    assert!(!core.is_installing());
    // « Réessayer » : exe intact repris, sans recompiler.
    assert!(matches!(
        core.retry().unwrap(),
        CoreUpdateStatus::Ready { .. }
    ));
    assert_eq!(s.builder.builds.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn tampered_exe_is_never_installed() {
    let s = setup("tamper", false, FakeBuilder::default());
    let core = ready(&s).await;
    let host = FakeHost::with(Some(HOST_FP), true);
    core.set_host(host.clone());
    std::fs::write(s.paths.exe_for(&s.commit), "autre chose").unwrap();
    assert!(core.restart_now(false, false).await.is_err());
    assert!(host.calls().is_empty());
    assert!(matches!(core.status(), CoreUpdateStatus::Failed { .. }));
}

// --- restart.json -------------------------------------------------------------

fn now() -> u64 {
    orchestrator_lib::selfupdate::corebuild::now_ms()
}

#[test]
fn restart_json_roundtrip_bounded_and_expired() {
    let root = TempRoot::new("restart");
    let path = root.join("restart.json");
    let t0 = now();
    let state = sample_state("saisie en cours");
    let id = write_restart(&path, &state, t0).unwrap();
    // Réécriture avant le redémarrage : même identifiant.
    assert_eq!(write_restart(&path, &state, t0 + 10).unwrap(), id);
    // Autre identifiant : ignoré, fichier gardé.
    assert_eq!(take_restart(&path, "autre-id", t0), None);
    assert!(path.exists());
    // Bon identifiant : rendu, puis effacé.
    assert_eq!(take_restart(&path, &id, t0 + 1000), Some(state.clone()));
    assert!(!path.exists());
    assert_eq!(take_restart(&path, &id, t0), None);

    // Plus de 1 Mo : refusé, rien d'écrit.
    let big = sample_state(&"x".repeat(RESTART_MAX_BYTES));
    let err = write_restart(&path, &big, t0).unwrap_err();
    assert!(err.to_string().contains("trop grand"), "{err}");
    assert!(!path.exists());

    // Onglet actif hors de la liste : refusé.
    let mut bad = state.clone();
    bad.active = 3;
    assert!(write_restart(&path, &bad, t0).is_err());

    // Au-delà de 15 min : ignoré et effacé.
    let id = write_restart(&path, &state, t0).unwrap();
    let late = t0 + RESTART_MAX_AGE.as_millis() as u64 + 1;
    assert!(peek_restart(&path, late).is_none());
    assert_eq!(take_restart(&path, &id, late), None);
    assert!(!path.exists());

    // Fichier trop grand déposé à la main : ignoré et effacé.
    std::fs::write(&path, vec![b' '; RESTART_MAX_BYTES + 1]).unwrap();
    assert_eq!(take_restart(&path, &id, t0), None);
    assert!(!path.exists());
}
