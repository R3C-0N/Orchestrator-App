//! Client de l'hôte de sessions (J17, étape B) : copie versionnée et
//! lancement de l'hôte, connexion au pipe, vérification de l'hôte (image du
//! processus serveur), `Hello`, refus d'un `proto` différent, requêtes
//! numérotées, messages spontanés, détection du pipe coupé.
//!
//! Le backend distant (`api/remote.rs`) s'appuie sur [`Connection`] ; ce
//! module ne connaît ni Tauri ni les sessions de l'app (il fait partie des
//! fichiers de l'hôte, `HOST_FILES` : il n'importe que des modules de cette
//! liste).
//!
//! Cycle : [`connect`] ouvre le pipe [`ClientConfig::pipe`] ; absent, et si
//! [`ClientConfig::spawn`] le permet, l'hôte est copié dans
//! `host\<empreinte>\orchestrator.exe` ([`ensure_host_copy`], SHA-256
//! vérifié) puis lancé ([`spawn_host`]) avec `--host`, détaché de l'app. Le
//! pid du serveur (`GetNamedPipeServerProcessId`) et l'image de ce
//! processus sont vérifiés ([`HostCheck`]) avant d'envoyer quoi que ce
//! soit. Un hôte d'une autre version de protocole donne une connexion
//! [`HostStatus::Incompatible`] : seul [`Connection::shutdown_when_idle`]
//! y est permis. Pipe coupé : [`HostStatus::Lost`], requêtes en attente
//! échouées ; le backend se reconnecte (et relance l'hôte) à la requête
//! suivante.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

use crate::api::types::CoreError;
use crate::host::proto::{self, Frame, Push, Request, Response, PROTOCOL_VERSION};

/// Nom du fichier de l'hôte dans sa copie versionnée.
pub const HOST_EXE: &str = "orchestrator.exe";

/// Fichier voisin qui garde le SHA-256 de la copie (vérifié à chaque
/// réutilisation).
pub const HOST_SHA_FILE: &str = "orchestrator.exe.sha256";

/// Délai de réponse à `Hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Délai d'apparition du pipe après le lancement de l'hôte.
pub const SPAWN_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// `ERROR_FILE_NOT_FOUND` : pas de pipe de ce nom.
const ERROR_FILE_NOT_FOUND: i32 = 2;
/// `ERROR_ACCESS_DENIED` (lancement refusé avec `CREATE_BREAKAWAY_FROM_JOB`).
const ERROR_ACCESS_DENIED: i32 = 5;
/// `ERROR_PIPE_BUSY` : toutes les instances sont occupées.
const ERROR_PIPE_BUSY: i32 = 231;

/// Erreurs de connexion à l'hôte.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("hôte de sessions absent (pipe {0} introuvable)")]
    NotFound(String),
    #[error("lancement de l'hôte de sessions : {0}")]
    Spawn(String),
    #[error("hôte non reconnu : le serveur du pipe (pid {pid}, image {image}) n'est pas une copie connue de l'hôte de sessions")]
    ImageRefused { pid: u32, image: String },
    #[error("hôte de sessions refusé : {0}")]
    Refused(String),
    #[error("hôte de sessions injoignable dans le délai : {0}")]
    Timeout(String),
    #[error("hôte de sessions : {0}")]
    Io(String),
}

impl From<HostError> for CoreError {
    fn from(e: HostError) -> Self {
        match e {
            HostError::Timeout(_) => CoreError::Timeout(e.to_string()),
            _ => CoreError::Io(e.to_string()),
        }
    }
}

/// État de la connexion, pour l'interface (bandeaux « hôte arrêté »,
/// « hôte incompatible ») et les diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HostStatus {
    /// Connecté à un hôte de même version de protocole.
    Connected { pid: u32 },
    /// Hôte d'une autre version : aucune commande sauf `ShutdownWhenIdle`.
    Incompatible {
        pid: u32,
        proto: u32,
        reason: Option<String>,
    },
    /// Pipe coupé (hôte arrêté ou planté) : ses `claude.exe` sont morts
    /// avec son Job.
    Lost { reason: String },
    /// Un autre client a pris la place de celui-ci (`Push::Replaced`).
    Replaced,
    /// Hôte demandé mais injoignable au choix du backend (pipe absent,
    /// lancement raté, délai, hôte non reconnu : `refused`) : sessions dans
    /// l'app. Jamais l'état d'une connexion.
    Unavailable { reason: String, refused: bool },
}

impl HostStatus {
    /// État « injoignable » d'après l'erreur de connexion.
    pub fn unavailable(e: &HostError) -> Self {
        HostStatus::Unavailable {
            reason: e.to_string(),
            refused: matches!(e, HostError::ImageRefused { .. }),
        }
    }
}

/// Début du message d'une requête dont la réponse est perdue avec le pipe
/// (envoyée, résultat inconnu).
pub const IN_FLIGHT_LOST: &str = "hôte de sessions arrêté pendant la requête";

/// Vérification de l'image du processus serveur du pipe.
#[derive(Debug, Clone)]
pub enum HostCheck {
    /// Production : `<racine>\<empreinte>\orchestrator.exe`.
    UnderRoot(PathBuf),
    /// Tests : exactement cet exe.
    Exact(PathBuf),
}

impl HostCheck {
    /// Vrai si `image` est acceptable.
    pub fn accepts(&self, image: &Path) -> bool {
        let Some(image) = norm(image) else {
            return false;
        };
        match self {
            HostCheck::Exact(p) => norm(p).is_some_and(|p| p == image),
            HostCheck::UnderRoot(root) => {
                let Some(root) = norm(root) else {
                    return false;
                };
                let name_ok = image
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(HOST_EXE));
                let parent = image.parent().and_then(Path::parent);
                name_ok && parent.is_some_and(|p| p == root)
            }
        }
    }
}

/// Chemin canonique en minuscules (comparaison insensible à la casse, comme
/// Windows) ; `None` s'il n'existe pas.
fn norm(p: &Path) -> Option<PathBuf> {
    let c = std::fs::canonicalize(p).ok()?;
    Some(PathBuf::from(c.to_string_lossy().to_lowercase()))
}

/// Copie versionnée de l'hôte à créer et lancer si le pipe est absent.
#[derive(Debug, Clone)]
pub struct SpawnPlan {
    /// Exe source (l'exe de l'app).
    pub source: PathBuf,
    /// `%LOCALAPPDATA%\orchestrator\host`.
    pub root: PathBuf,
    /// Empreinte de l'hôte (`HOST_FINGERPRINT`).
    pub host_fp: String,
}

/// Identité envoyée dans `Hello`.
#[derive(Debug, Clone)]
pub struct HelloInfo {
    pub proto: u32,
    pub build_commit: String,
    pub host_fp: String,
    pub pid: u32,
}

impl HelloInfo {
    /// Identité de cet exe.
    pub fn current() -> Self {
        let v = crate::build_info::version_info();
        HelloInfo {
            proto: PROTOCOL_VERSION,
            build_commit: v.build_commit,
            host_fp: v.host_fp,
            pid: std::process::id(),
        }
    }
}

/// Paramètres de connexion.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub pipe: String,
    pub check: HostCheck,
    /// `None` : ne jamais lancer l'hôte (tests, ou hôte attendu).
    pub spawn: Option<SpawnPlan>,
    pub hello: HelloInfo,
    /// Délai d'apparition du pipe après le lancement de l'hôte.
    pub connect_timeout: Duration,
}

impl ClientConfig {
    /// Configuration de production : pipe de l'utilisateur courant, hôte
    /// dans `%LOCALAPPDATA%\orchestrator\host\<empreinte>\`.
    pub fn for_current_user() -> Result<Self, HostError> {
        let sid = current_user_sid()?;
        let root = crate::selfupdate::data_dir()
            .ok_or_else(|| HostError::Io("LOCALAPPDATA introuvable".into()))?
            .join("host");
        let source = std::env::current_exe().map_err(|e| HostError::Io(e.to_string()))?;
        Ok(ClientConfig {
            pipe: proto::pipe_name(&sid),
            check: HostCheck::UnderRoot(root.clone()),
            spawn: Some(SpawnPlan {
                source,
                root,
                host_fp: crate::build_info::HOST_FINGERPRINT.to_string(),
            }),
            hello: HelloInfo::current(),
            connect_timeout: SPAWN_CONNECT_TIMEOUT,
        })
    }
}

/// SHA-256 d'un fichier, en hexadécimal minuscule.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Copie versionnée `<root>\<host_fp>\orchestrator.exe` de `source`,
/// réutilisée si son SHA-256 est celui noté à côté (`orchestrator.exe.sha256`)
/// ; sinon recopiée (fichier temporaire, SHA-256 comparé à la source, puis
/// renommage). Une copie abîmée qui tourne encore est mise de côté par
/// renommage (permis sur un exe en cours d'exécution, essai 3 de l'étape 0).
pub fn ensure_host_copy(plan: &SpawnPlan) -> Result<PathBuf, HostError> {
    let io = |what: &str, e: std::io::Error| HostError::Io(format!("{what} : {e}"));
    let dir = plan.root.join(&plan.host_fp);
    let target = dir.join(HOST_EXE);
    let sha_file = dir.join(HOST_SHA_FILE);
    if target.is_file() {
        if let (Ok(noted), Ok(actual)) = (std::fs::read_to_string(&sha_file), sha256_file(&target))
        {
            if noted.trim() == actual {
                return Ok(target);
            }
        }
        tracing::warn!(copy = %target.display(), "copie de l'hôte abîmée ou sans empreinte : recopiée");
    }
    std::fs::create_dir_all(&dir).map_err(|e| io("création du dossier de l'hôte", e))?;
    let source_sha = sha256_file(&plan.source).map_err(|e| io("lecture de l'exe", e))?;
    let tmp = dir.join(format!("{HOST_EXE}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::copy(&plan.source, &tmp).map_err(|e| io("copie de l'exe", e))?;
    let copied = sha256_file(&tmp).map_err(|e| io("relecture de la copie", e))?;
    if copied != source_sha {
        let _ = std::fs::remove_file(&tmp);
        return Err(HostError::Io(format!(
            "copie de l'hôte différente de l'exe (SHA-256 {copied} au lieu de {source_sha})"
        )));
    }
    if target.exists() {
        let aside = dir.join(format!("{HOST_EXE}.{}.old", uuid::Uuid::new_v4()));
        let _ = std::fs::rename(&target, aside);
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        // Copie concurrente (deux apps) : bonne si l'empreinte est la même.
        if sha256_file(&target).is_ok_and(|s| s == source_sha) {
            let _ = std::fs::write(&sha_file, &source_sha);
            return Ok(target);
        }
        return Err(io("mise en place de la copie de l'hôte", e));
    }
    std::fs::write(&sha_file, &source_sha).map_err(|e| io("empreinte de la copie", e))?;
    Ok(target)
}

/// Supprime sous `root\<empreinte>\` les copies mises de côté (`*.old`) et
/// les copies temporaires abandonnées (`*.tmp`) ; une copie encore en
/// cours d'exécution est laissée (suppression refusée). Renvoie le nombre
/// de fichiers supprimés.
pub fn clean_old_copies(root: &Path) -> usize {
    let Ok(dirs) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut n = 0;
    for d in dirs.flatten() {
        let Ok(files) = std::fs::read_dir(d.path()) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().to_lowercase();
            if (name.ends_with(".old") || name.ends_with(".tmp"))
                && name.starts_with(&HOST_EXE.to_lowercase())
                && std::fs::remove_file(f.path()).is_ok()
            {
                n += 1;
            }
        }
    }
    n
}

/// Vrai si le processus `pid` tourne encore (hôte planté ou seulement
/// injoignable).
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    win::process_alive(pid)
}

#[cfg(not(windows))]
pub fn process_alive(_pid: u32) -> bool {
    false
}

/// Hôte lancé.
#[derive(Debug)]
pub struct SpawnedHost {
    pub child: std::process::Child,
    /// Faux si `CREATE_BREAKAWAY_FROM_JOB` a été refusé : l'hôte mourra
    /// alors avec le Job de l'app (risque 10 du jalon).
    pub breakaway: bool,
}

/// Lance `exe --host`, détaché de l'app (`CREATE_NO_WINDOW |
/// DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB`) ; sans
/// `CREATE_BREAKAWAY_FROM_JOB` si le Job de l'app l'interdit (accès refusé),
/// en le disant au journal.
pub fn spawn_host(exe: &Path) -> Result<SpawnedHost, HostError> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let base = CREATE_NO_WINDOW | DETACHED_PROCESS;
    let run = |flags: u32| {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(crate::host::HOST_ARG)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = flags;
        cmd.spawn()
    };
    match run(base | CREATE_BREAKAWAY_FROM_JOB) {
        Ok(child) => Ok(SpawnedHost {
            child,
            breakaway: true,
        }),
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            tracing::warn!(
                "CREATE_BREAKAWAY_FROM_JOB refusé (Job de l'app) : hôte lancé sans, \
                 il s'arrêtera avec l'app"
            );
            run(base)
                .map(|child| SpawnedHost {
                    child,
                    breakaway: false,
                })
                .map_err(|e| HostError::Spawn(e.to_string()))
        }
        Err(e) => Err(HostError::Spawn(e.to_string())),
    }
}

/// Informations sur l'hôte connecté (`HelloAck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub pid: u32,
    pub proto: u32,
    pub build_commit: String,
    pub host_fp: String,
    /// `Some` si l'hôte vient d'être lancé par ce client.
    pub breakaway: Option<bool>,
}

/// Rappel appelé par le fil de lecture **avant** de rendre une réponse, et
/// avant de lire la trame suivante : le backend y change ses routes
/// d'événements sans trou ni doublon.
pub type Hook = Box<dyn FnOnce(&Result<Response, CoreError>) + Send>;

/// Traitement des messages spontanés, dans l'ordre du pipe.
pub type PushHandler = Arc<dyn Fn(Push) + Send + Sync>;

struct Pending {
    /// `None` après le délai : la réponse tardive ne sert plus qu'au rappel.
    tx: Option<oneshot::Sender<Result<Response, CoreError>>>,
    hook: Option<Hook>,
}

type PendingMap = Arc<Mutex<HashMap<u64, Pending>>>;

/// Connexion à un hôte vérifié.
pub struct Connection {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: PendingMap,
    next_id: AtomicU64,
    status: Arc<watch::Sender<HostStatus>>,
    info: HostInfo,
}

impl Connection {
    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    pub fn status(&self) -> HostStatus {
        self.status.borrow().clone()
    }

    /// Suivi de l'état (bandeaux).
    pub fn subscribe(&self) -> watch::Receiver<HostStatus> {
        self.status.subscribe()
    }

    /// Vrai si des requêtes peuvent partir.
    pub fn is_usable(&self) -> bool {
        matches!(self.status(), HostStatus::Connected { .. })
    }

    fn refuse(&self) -> Option<CoreError> {
        match self.status() {
            HostStatus::Connected { .. } => None,
            HostStatus::Incompatible { proto, .. } => Some(CoreError::Unsupported(format!(
                "hôte de sessions incompatible (protocole {proto}, attendu {PROTOCOL_VERSION})"
            ))),
            HostStatus::Lost { reason } => {
                Some(CoreError::Io(format!("hôte de sessions arrêté : {reason}")))
            }
            HostStatus::Replaced => Some(CoreError::Io(
                "hôte de sessions : une autre fenêtre de l'app a pris la main".into(),
            )),
            HostStatus::Unavailable { reason, .. } => Some(CoreError::Io(format!(
                "hôte de sessions injoignable : {reason}"
            ))),
        }
    }

    /// Requête numérotée ; réponse attendue au plus `timeout`.
    pub async fn request(&self, req: Request, timeout: Duration) -> Result<Response, CoreError> {
        self.request_with(req, None, timeout).await
    }

    /// Comme [`Connection::request`], avec un rappel exécuté par le fil de
    /// lecture avant toute trame suivante ([`Hook`]).
    pub async fn request_with(
        &self,
        req: Request,
        hook: Option<Hook>,
        timeout: Duration,
    ) -> Result<Response, CoreError> {
        if let Some(e) = self.refuse() {
            return Err(e);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let bytes = proto::encode(&Frame::Request { id, req }).map_err(CoreError::Io)?;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap()
            .insert(id, Pending { tx: Some(tx), hook });
        // Pipe coupé entre la vérification et l'inscription : les requêtes
        // en attente ont peut-être déjà été échouées.
        if let Some(e) = self.refuse() {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        if self.out.send(bytes).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(CoreError::Io(
                "hôte de sessions : écriture impossible".into(),
            ));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            // Envoyée, puis pipe coupé : résultat inconnu.
            Ok(Err(_)) => Err(CoreError::Io(match self.refuse() {
                Some(e) => format!("{IN_FLIGHT_LOST} : {e}"),
                None => format!("{IN_FLIGHT_LOST} : réponse perdue"),
            })),
            Err(_) => {
                // Rappel gardé : une réponse tardive pose quand même la
                // route ou l'attache (`Started`, `Attached`).
                let mut map = self.pending.lock().unwrap();
                if let Some(p) = map.get_mut(&id) {
                    p.tx = None;
                    if p.hook.is_none() {
                        map.remove(&id);
                    }
                }
                drop(map);
                Err(CoreError::Timeout(format!(
                    "réponse de l'hôte de sessions ({} s)",
                    timeout.as_secs()
                )))
            }
        }
    }

    /// Requête sans attente de réponse (`Detach`, appelé hors runtime).
    pub fn post(&self, req: Request) -> Result<(), CoreError> {
        if let Some(e) = self.refuse() {
            return Err(e);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let bytes = proto::encode(&Frame::Request { id, req }).map_err(CoreError::Io)?;
        self.out
            .send(bytes)
            .map_err(|_| CoreError::Io("hôte de sessions : écriture impossible".into()))
    }

    /// Enveloppe figée : demande à l'hôte de s'arrêter dès qu'aucune session
    /// ne vit plus. Permis quelle que soit la version.
    pub fn shutdown_when_idle(&self) -> Result<(), CoreError> {
        let bytes = proto::encode(&Frame::ShutdownWhenIdle).map_err(CoreError::Io)?;
        self.out
            .send(bytes)
            .map_err(|_| CoreError::Io("hôte de sessions : écriture impossible".into()))
    }
}

type BoxRead = Box<dyn AsyncRead + Send + Unpin>;
type BoxWrite = Box<dyn AsyncWrite + Send + Unpin>;

/// Lit une trame (longueur little-endian + JSON).
pub async fn read_frame<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<Frame, String> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header).await.map_err(|e| e.to_string())?;
    let n = proto::frame_len(header)?;
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await.map_err(|e| e.to_string())?;
    proto::decode(&body)
}

/// Écrit une trame.
pub async fn write_frame<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    frame: &Frame,
) -> Result<(), String> {
    let bytes = proto::encode(frame)?;
    w.write_all(&bytes).await.map_err(|e| e.to_string())?;
    w.flush().await.map_err(|e| e.to_string())
}

/// Se connecte à l'hôte (en le lançant au besoin, [`ClientConfig::spawn`]),
/// le vérifie, échange `Hello`/`HelloAck` puis démarre les fils de lecture
/// et d'écriture. `on_push` reçoit les messages spontanés dans l'ordre du
/// pipe. Hôte d'une autre version : connexion rendue avec l'état
/// [`HostStatus::Incompatible`] (seul `ShutdownWhenIdle` y passe).
pub async fn connect(cfg: &ClientConfig, on_push: PushHandler) -> Result<Connection, HostError> {
    let (opened, breakaway) = open_or_spawn(cfg).await?;
    let (mut rd, mut wr) = (opened.read, opened.write);
    let server_pid = opened.server_pid;
    let image = opened.image;
    if !cfg.check.accepts(&image) {
        tracing::error!(pid = server_pid, image = %image.display(), "serveur du pipe refusé");
        return Err(HostError::ImageRefused {
            pid: server_pid,
            image: image.display().to_string(),
        });
    }
    let h = &cfg.hello;
    write_frame(
        &mut wr,
        &Frame::Hello {
            proto: h.proto,
            build_commit: h.build_commit.clone(),
            host_fp: h.host_fp.clone(),
            pid: h.pid,
        },
    )
    .await
    .map_err(HostError::Io)?;
    let ack = tokio::time::timeout(HELLO_TIMEOUT, read_frame(&mut rd))
        .await
        .map_err(|_| HostError::Timeout("réponse à Hello".into()))?
        .map_err(HostError::Io)?;
    let Frame::HelloAck {
        proto: host_proto,
        build_commit,
        host_fp,
        pid,
        accepted,
        reason,
    } = ack
    else {
        return Err(HostError::Io(format!(
            "première trame de l'hôte inattendue : {ack:?}"
        )));
    };
    if pid != server_pid {
        return Err(HostError::Refused(format!(
            "pid annoncé {pid} différent du serveur du pipe {server_pid}"
        )));
    }
    let status = if host_proto != PROTOCOL_VERSION {
        tracing::warn!(
            pid,
            host_proto,
            expected = PROTOCOL_VERSION,
            "hôte de sessions incompatible : aucune commande"
        );
        HostStatus::Incompatible {
            pid,
            proto: host_proto,
            reason: reason.clone(),
        }
    } else if !accepted {
        return Err(HostError::Refused(
            reason.unwrap_or_else(|| "raison non donnée".into()),
        ));
    } else {
        HostStatus::Connected { pid }
    };
    let info = HostInfo {
        pid,
        proto: host_proto,
        build_commit,
        host_fp,
        breakaway,
    };
    tracing::info!(?info, "hôte de sessions connecté");
    let status = Arc::new(watch::channel(status).0);
    let pending: PendingMap = Arc::default();
    let (out, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    // Écriture.
    {
        let status = status.clone();
        let pending = pending.clone();
        tokio::spawn(async move {
            while let Some(bytes) = out_rx.recv().await {
                if let Err(e) = wr.write_all(&bytes).await {
                    mark_lost(&status, format!("écriture : {e}"));
                    // Requêtes en attente : échouées tout de suite.
                    pending.lock().unwrap().clear();
                    break;
                }
                let _ = wr.flush().await;
            }
        });
    }
    // Lecture.
    {
        let status = status.clone();
        let pending = pending.clone();
        tokio::spawn(async move {
            let reason = loop {
                let frame = match read_frame(&mut rd).await {
                    Ok(f) => f,
                    Err(e) => break e,
                };
                match frame {
                    Frame::Response { id, res } => {
                        let p = pending.lock().unwrap().remove(&id);
                        if let Some(p) = p {
                            if let Some(hook) = p.hook {
                                hook(&res);
                            }
                            if let Some(tx) = p.tx {
                                let _ = tx.send(res);
                            }
                        }
                    }
                    Frame::Push(Push::Replaced) => {
                        tracing::warn!("hôte de sessions : remplacé par un autre client");
                        status.send_replace(HostStatus::Replaced);
                    }
                    Frame::Push(p) => {
                        if matches!(*status.borrow(), HostStatus::Connected { .. }) {
                            on_push(p);
                        }
                    }
                    other => {
                        tracing::warn!(?other, "trame inattendue de l'hôte : ignorée");
                    }
                }
            };
            mark_lost(&status, reason);
            // Requêtes en attente : échouées (l'expéditeur lâché).
            pending.lock().unwrap().clear();
        });
    }
    Ok(Connection {
        out,
        pending,
        next_id: AtomicU64::new(1),
        status,
        info,
    })
}

fn mark_lost(status: &watch::Sender<HostStatus>, reason: String) {
    status.send_if_modified(|s| match s {
        HostStatus::Connected { .. } | HostStatus::Incompatible { .. } => {
            tracing::error!(%reason, "hôte de sessions : pipe coupé");
            *s = HostStatus::Lost { reason };
            true
        }
        _ => false,
    });
}

struct Opened {
    read: BoxRead,
    write: BoxWrite,
    server_pid: u32,
    image: PathBuf,
}

/// Ouvre le pipe ; absent : lance l'hôte (si permis) et attend le pipe.
async fn open_or_spawn(cfg: &ClientConfig) -> Result<(Opened, Option<bool>), HostError> {
    if let Some(plan) = &cfg.spawn {
        let n = clean_old_copies(&plan.root);
        if n > 0 {
            tracing::info!(n, "anciennes copies de l'hôte supprimées");
        }
    }
    let mut spawned: Option<SpawnedHost> = None;
    let mut deadline: Option<Instant> = None;
    loop {
        match open_pipe(&cfg.pipe) {
            Ok(o) => return Ok((o, spawned.map(|s| s.breakaway))),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {}
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                if spawned.is_none() {
                    let Some(plan) = &cfg.spawn else {
                        return Err(HostError::NotFound(cfg.pipe.clone()));
                    };
                    let exe = ensure_host_copy(plan)?;
                    let s = spawn_host(&exe)?;
                    tracing::info!(
                        pid = s.child.id(),
                        exe = %exe.display(),
                        breakaway = s.breakaway,
                        "hôte de sessions lancé"
                    );
                    spawned = Some(s);
                    deadline = Some(Instant::now() + cfg.connect_timeout);
                } else if let Some(s) = spawned.as_mut() {
                    if let Ok(Some(code)) = s.child.try_wait() {
                        return Err(HostError::Spawn(format!(
                            "l'hôte est sorti aussitôt ({code})"
                        )));
                    }
                }
            }
            Err(e) => return Err(HostError::Io(format!("ouverture du pipe : {e}"))),
        }
        let limit = deadline.unwrap_or_else(|| {
            let d = Instant::now() + cfg.connect_timeout;
            deadline = Some(d);
            d
        });
        if Instant::now() >= limit {
            return Err(HostError::Timeout(cfg.pipe.clone()));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(windows)]
fn open_pipe(name: &str) -> std::io::Result<Opened> {
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::ClientOptions;
    let pipe = ClientOptions::new().open(name)?;
    let server_pid = win::server_pid(pipe.as_raw_handle())?;
    let image = win::process_image(server_pid)?;
    let (r, w) = tokio::io::split(pipe);
    Ok(Opened {
        read: Box::new(r),
        write: Box::new(w),
        server_pid,
        image,
    })
}

#[cfg(not(windows))]
fn open_pipe(_name: &str) -> std::io::Result<Opened> {
    Err(std::io::Error::from_raw_os_error(ERROR_FILE_NOT_FOUND))
}

/// SID texte de l'utilisateur courant (`S-1-5-21-…`), pour [`proto::pipe_name`].
#[cfg(windows)]
pub fn current_user_sid() -> Result<String, HostError> {
    win::current_user_sid().map_err(|e| HostError::Io(format!("SID de l'utilisateur : {e}")))
}

#[cfg(not(windows))]
pub fn current_user_sid() -> Result<String, HostError> {
    Err(HostError::Io("hôte de sessions : Windows seulement".into()))
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
        QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub fn server_pid(pipe: std::os::windows::io::RawHandle) -> std::io::Result<u32> {
        let mut pid = 0u32;
        if unsafe { GetNamedPipeServerProcessId(pipe as HANDLE, &mut pid) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(pid)
    }

    pub fn process_alive(pid: u32) -> bool {
        const STILL_ACTIVE: u32 = 259;
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return false;
        }
        let h = Owned(h);
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(h.0, &mut code) };
        ok != 0 && code == STILL_ACTIVE
    }

    pub fn process_image(pid: u32) -> std::io::Result<PathBuf> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let h = Owned(h);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }

    pub fn current_user_sid() -> std::io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let token = Owned(token);
        let mut len = 0u32;
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // Tampon aligné pour `TOKEN_USER`.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buf.as_mut_ptr() as *mut c_void,
                len,
                &mut len,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let mut s: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut n = 0;
        while unsafe { *s.add(n) } != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, n) });
        unsafe { LocalFree(s as *mut c_void) };
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_check_under_root_wants_fingerprint_dir_and_exe_name() {
        let root = std::env::temp_dir().join(format!("orch-hostcheck-{}", uuid::Uuid::new_v4()));
        let good = root.join("0123456789abcdef").join(HOST_EXE);
        let deep = root.join("a").join("b").join(HOST_EXE);
        let other = root.join("0123456789abcdef").join("autre.exe");
        for p in [&good, &deep, &other] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        }
        let c = HostCheck::UnderRoot(root.clone());
        assert!(c.accepts(&good));
        assert!(!c.accepts(&deep));
        assert!(!c.accepts(&other));
        assert!(!c.accepts(&std::env::current_exe().unwrap()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_copy_is_versioned_and_verified() {
        let root = std::env::temp_dir().join(format!("orch-hostcopy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let src = root.join("src.exe");
        std::fs::write(&src, b"exe v1").unwrap();
        let plan = SpawnPlan {
            source: src.clone(),
            root: root.join("host"),
            host_fp: "00000000000000aa".into(),
        };
        let a = ensure_host_copy(&plan).unwrap();
        assert_eq!(a, root.join("host").join("00000000000000aa").join(HOST_EXE));
        assert_eq!(std::fs::read(&a).unwrap(), b"exe v1");
        let noted = std::fs::read_to_string(a.with_file_name(HOST_SHA_FILE)).unwrap();
        assert_eq!(noted, sha256_file(&src).unwrap());
        // Copie abîmée : recopiée.
        std::fs::write(&a, b"abime").unwrap();
        let b = ensure_host_copy(&plan).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"exe v1");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn old_and_temporary_copies_are_cleaned() {
        let root = std::env::temp_dir().join(format!("orch-hostold-{}", uuid::Uuid::new_v4()));
        let dir = root.join("00000000000000aa");
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "orchestrator.exe",
            "orchestrator.exe.sha256",
            "orchestrator.exe.1.old",
            "orchestrator.exe.2.tmp",
        ] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        assert_eq!(clean_old_copies(&root), 2);
        assert!(dir.join("orchestrator.exe").exists());
        assert!(dir.join("orchestrator.exe.sha256").exists());
        assert!(!dir.join("orchestrator.exe.1.old").exists());
        assert!(process_alive(std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn current_user_sid_is_a_sid() {
        #[cfg(windows)]
        {
            let sid = current_user_sid().unwrap();
            assert!(sid.starts_with("S-1-5-"), "{sid}");
        }
    }
}
