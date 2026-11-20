//! Hôte de sessions (J17, agent A) : table des sessions de l'hôte (`Session`,
//! `Outlet`), client unique avec génération.
//!
//! Même code de sessions que l'app (`process::supervisor` : superviseur,
//! `Outlet`, réducteur, Job Objects ; `spawn.rs` inchangé) ; seule la
//! destination des événements change : un `Sink` qui envoie des
//! [`Push::Events`] au client « interface » courant par le pipe.
//!
//! Ordre et génération : la porte ([`Gate`]) porte la génération interne et
//! le client courant. Un `Sink` vérifie sa génération et met son lot en file
//! sous la porte ; `Attach` change de génération, rattache les journaux et
//! met sa réponse en file sous la même porte. Les lots qui suivent la réponse
//! d'`Attach` commencent donc exactement au `seq` qui suit l'instantané (même
//! garantie que `attach_sessions`, J14), et aucun lot d'un client remplacé
//! ou d'une page détachée ne part plus.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};

use super::proto::{Frame, Push, Response, StartMain};
use crate::api::types::{
    Answers, CoreError, ExitInfo, HistoryLoaded, InterruptAck, SessionKey, SessionResync,
    SessionRole, SessionStarted, SkipReason,
};
use crate::process::locate::{display_path, locate_claude};
use crate::process::spawn::{validate_launch_options, LaunchOptions};
use crate::process::supervisor::{Attachment, Session, SessionConfig};
use crate::state::batcher::Sink;

/// Élément de la file d'écriture d'une connexion.
#[derive(Debug)]
pub enum Out {
    Frame(Frame),
    /// Vider la file puis fermer la connexion.
    Close,
}

/// File d'écriture d'une connexion.
pub type Outbox = mpsc::UnboundedSender<Out>;

/// Client « interface » courant.
struct ClientSlot {
    /// Numéro de connexion (unique dans l'hôte).
    conn: u64,
    pid: u32,
    out: Outbox,
    /// Dernière génération de page annoncée (`Attach`, `Detach`).
    page_gen: u64,
    /// Faux entre un `Detach` et l'`Attach` suivant.
    attached: bool,
}

/// Porte : génération interne et client courant, sous un même verrou.
struct Gate {
    /// Génération interne (page de l'`Outlet`) : avance à chaque changement
    /// de client, `Attach`, `Detach` ou perte du client.
    gen: u64,
    client: Option<ClientSlot>,
}

/// Où l'hôte trouve `claude.exe` : jamais donné par un client.
#[derive(Debug, Clone)]
pub enum ClaudeSource {
    /// `process::locate::locate_claude` (production).
    Locate,
    /// Chemin fixé par l'hôte lui-même (tests : faux CLI).
    Fixed(PathBuf),
}

/// Table des sessions et client unique.
pub struct Registry {
    sessions: Mutex<HashMap<SessionKey, Arc<Session>>>,
    gate: Arc<Mutex<Gate>>,
    claude: ClaudeSource,
    config: SessionConfig,
    /// Un démarrage à la fois (comme `AppState::main_start`).
    start: tokio::sync::Mutex<()>,
    /// Pid du client « interface » courant (lanceur de mise à jour).
    client_pid: watch::Sender<Option<u32>>,
}

/// Erreur d'un client qui n'est plus le client courant.
fn replaced() -> CoreError {
    CoreError::Rejected("client remplacé par un autre".into())
}

impl Registry {
    pub fn new(claude: ClaudeSource, config: SessionConfig) -> Arc<Self> {
        Arc::new(Registry {
            sessions: Mutex::default(),
            gate: Arc::new(Mutex::new(Gate {
                gen: 0,
                client: None,
            })),
            claude,
            config,
            start: tokio::sync::Mutex::new(()),
            client_pid: watch::channel(None).0,
        })
    }

    /// Pid du client courant, à chaque changement.
    pub fn client_pid(&self) -> watch::Receiver<Option<u32>> {
        self.client_pid.subscribe()
    }

    /// Détache tous les journaux de générations antérieures à `gen`.
    fn detach_all_before(&self, gen: u64) {
        for s in self.all() {
            s.outlet().detach_before(gen);
        }
    }

    fn all(&self) -> Vec<Arc<Session>> {
        self.sessions.lock().unwrap().values().cloned().collect()
    }

    /// Nouveau client « interface » accepté : il remplace le précédent, qui
    /// reçoit `Push::Replaced` puis est fermé.
    pub fn connect(&self, conn: u64, pid: u32, out: Outbox) {
        let gen = {
            let mut g = self.gate.lock().unwrap();
            g.gen += 1;
            if let Some(old) = g.client.take() {
                tracing::info!(
                    old = old.conn,
                    old_pid = old.pid,
                    new = conn,
                    pid,
                    "nouveau client : l'ancien est remplacé"
                );
                let _ = old.out.send(Out::Frame(Frame::Push(Push::Replaced)));
                let _ = old.out.send(Out::Close);
            }
            g.client = Some(ClientSlot {
                conn,
                pid,
                out,
                page_gen: 0,
                attached: true,
            });
            g.gen
        };
        self.detach_all_before(gen);
        self.client_pid.send_replace(Some(pid));
    }

    /// Connexion `conn` perdue (ou fermée) : si c'était le client courant,
    /// sessions détachées (gardées selon la durée de vie).
    pub fn disconnect(&self, conn: u64) {
        let gen = {
            let mut g = self.gate.lock().unwrap();
            if g.client.as_ref().is_none_or(|c| c.conn != conn) {
                return;
            }
            g.client = None;
            g.gen += 1;
            g.gen
        };
        tracing::info!(conn, "client perdu : sessions détachées");
        self.detach_all_before(gen);
        self.client_pid.send_replace(None);
    }

    /// Vrai si `conn` est le client courant.
    pub fn is_current(&self, conn: u64) -> bool {
        self.gate
            .lock()
            .unwrap()
            .client
            .as_ref()
            .is_some_and(|c| c.conn == conn)
    }

    /// (sessions vivantes, client connecté, client rattaché).
    pub fn observed(&self) -> (usize, bool, bool) {
        let alive = self.all().iter().filter(|s| s.is_running()).count();
        let g = self.gate.lock().unwrap();
        let (client, attached) = match &g.client {
            Some(c) => (true, c.attached),
            None => (false, false),
        };
        (alive, client, attached)
    }

    /// `Sink` du client courant pour la génération courante (sous la porte).
    fn sink(gate: &Arc<Mutex<Gate>>, g: &Gate) -> Option<(Sink, u64)> {
        let c = g.client.as_ref()?;
        let gen = g.gen;
        let page_gen = c.page_gen;
        let out = c.out.clone();
        let gate = gate.clone();
        let sink: Sink = Arc::new(move |batch| {
            let g = gate.lock().unwrap();
            if g.gen != gen {
                return false;
            }
            out.send(Out::Frame(Frame::Push(Push::Events { page_gen, batch })))
                .is_ok()
        });
        Some((sink, gen))
    }

    /// `Attach { page_gen }` de la connexion `conn`, requête `id` : toutes
    /// les sessions partent vers ce client ; la réponse (instantanés) est
    /// mise en file sous la porte, avant tout lot suivant.
    pub fn attach(&self, conn: u64, id: u64, page_gen: u64) {
        let mut g = self.gate.lock().unwrap();
        let ok = g.client.as_ref().is_some_and(|c| c.conn == conn);
        if !ok {
            return;
        }
        g.gen += 1;
        let c = g.client.as_mut().expect("client courant");
        c.page_gen = page_gen;
        c.attached = true;
        let out = c.out.clone();
        let (sink, gen) = Self::sink(&self.gate, &g).expect("client courant");
        let mut all = self.all();
        all.sort_by_key(|s| s.started_at);
        let sessions: Vec<SessionResync> =
            all.iter().map(|s| s.resync(sink.clone(), gen)).collect();
        // Une session morte est rendue une fois (son `exited` est dans le
        // journal), puis oubliée.
        self.forget_dead();
        let _ = out.send(Out::Frame(Frame::Response {
            id,
            res: Ok(Response::Attached { sessions }),
        }));
        drop(g);
        tracing::info!(conn, page_gen, gen, "client rattaché");
    }

    /// `Detach { page_gen }` : page rechargée, sessions détachées jusqu'au
    /// prochain `Attach`.
    pub fn detach(&self, conn: u64, page_gen: u64) -> Result<(), CoreError> {
        let gen = {
            let mut g = self.gate.lock().unwrap();
            let Some(c) = g.client.as_mut().filter(|c| c.conn == conn) else {
                return Err(replaced());
            };
            c.page_gen = page_gen;
            c.attached = false;
            g.gen += 1;
            g.gen
        };
        self.detach_all_before(gen);
        Ok(())
    }

    fn forget_dead(&self) {
        self.sessions.lock().unwrap().retain(|_, s| s.is_running());
    }

    fn get(&self, key: &SessionKey) -> Result<Arc<Session>, CoreError> {
        self.sessions
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or(CoreError::NotRunning)
    }

    fn claude(&self) -> Result<PathBuf, CoreError> {
        match &self.claude {
            ClaudeSource::Fixed(p) => Ok(p.clone()),
            ClaudeSource::Locate => {
                locate_claude().map_err(|tried| CoreError::ClaudeNotFound(tried.join(" ; ")))
            }
        }
    }

    /// `StartMain` de la connexion `conn` : session principale dont les
    /// événements partent vers ce client. Aucun argument libre ni
    /// environnement du client : `resume` et `model` validés
    /// (`validate_launch_options`), `claude.exe` trouvé par l'hôte.
    pub async fn start_main(&self, conn: u64, req: StartMain) -> Result<SessionStarted, CoreError> {
        let opts = LaunchOptions {
            resume: req.resume,
            model: req.model,
            ..LaunchOptions::default()
        };
        validate_launch_options(&opts).map_err(CoreError::InvalidArgument)?;
        let exe = self.claude()?;
        let cwd = PathBuf::from(&req.cwd);
        let _one = self.start.lock().await;
        let (sink, gen) = {
            let g = self.gate.lock().unwrap();
            if g.client.as_ref().is_none_or(|c| c.conn != conn) {
                return Err(replaced());
            }
            Self::sink(&self.gate, &g).expect("client courant")
        };
        self.forget_dead();
        let key = SessionKey(uuid::Uuid::new_v4().to_string());
        let session = Session::start_role(
            key.clone(),
            &exe,
            &cwd,
            opts,
            SessionRole::Main,
            Some(Attachment {
                sink,
                page_gen: gen,
            }),
            self.config.clone(),
        )
        .await?;
        self.sessions
            .lock()
            .unwrap()
            .insert(key.clone(), session.clone());
        // Client remplacé, page rechargée ou rattachée pendant le démarrage :
        // la page qui a demandé la session n'est plus là, et l'`Attach`
        // suivant ne l'a peut-être pas rendue. Elle est arrêtée (comme une
        // session jamais rattachée dans l'app). Après ce contrôle, la
        // session est dans la table : tout `Attach` la rendra.
        let same = {
            let g = self.gate.lock().unwrap();
            g.gen == gen && g.client.as_ref().is_some_and(|c| c.conn == conn)
        };
        if !same {
            self.sessions.lock().unwrap().remove(&key);
            session.stop().await;
            return Err(CoreError::Rejected(
                "page rechargée ou client remplacé pendant le démarrage".into(),
            ));
        }
        Ok(SessionStarted {
            session: key,
            pid: session.pid,
            claude_path: display_path(&exe),
        })
    }

    pub fn send(&self, key: &SessionKey, text: &str) -> Result<(), CoreError> {
        self.get(key)?.send_message(text)
    }

    pub async fn interrupt(
        &self,
        key: &SessionKey,
        cancel_queued: bool,
    ) -> Result<InterruptAck, CoreError> {
        self.get(key)?.interrupt(cancel_queued).await
    }

    pub async fn set_model(&self, key: &SessionKey, model: &str) -> Result<String, CoreError> {
        validate_launch_options(&LaunchOptions {
            model: Some(model.to_string()),
            ..LaunchOptions::default()
        })
        .map_err(CoreError::InvalidArgument)?;
        self.get(key)?.set_model(model).await
    }

    pub fn answer(
        &self,
        key: &SessionKey,
        request_id: &str,
        answers: &Answers,
        response: Option<&str>,
    ) -> Result<(), CoreError> {
        self.get(key)?
            .answer_question(request_id, answers, response)
    }

    pub fn skip(
        &self,
        key: &SessionKey,
        request_id: &str,
        reason: SkipReason,
    ) -> Result<(), CoreError> {
        self.get(key)?.skip_question(request_id, reason)
    }

    /// Arrête une session et la retire de la table.
    pub async fn stop(&self, key: &SessionKey) -> Result<ExitInfo, CoreError> {
        let s = self
            .sessions
            .lock()
            .unwrap()
            .remove(key)
            .ok_or(CoreError::NotRunning)?;
        Ok(s.stop().await)
    }

    /// Arrête toutes les sessions (en parallèle) ; renvoie leur nombre.
    pub async fn stop_all(&self) -> usize {
        let all: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        let n = all.len();
        let mut set = tokio::task::JoinSet::new();
        for s in all {
            set.spawn(async move {
                s.stop().await;
            });
        }
        while set.join_next().await.is_some() {}
        n
    }

    /// Tue immédiatement toutes les sessions (sortie de l'hôte).
    pub fn kill_all(&self) {
        for s in self.sessions.lock().unwrap().drain().map(|(_, s)| s) {
            s.kill();
        }
    }

    /// Vrai si toutes les sessions principales vivantes sont au repos.
    pub fn all_idle(&self) -> bool {
        self.all()
            .iter()
            .filter(|s| s.role == SessionRole::Main && s.is_running())
            .all(|s| s.is_idle())
    }

    /// Historique repris (cache de la session, sinon transcript).
    pub async fn history(
        &self,
        key: &SessionKey,
        session_id: String,
    ) -> Result<HistoryLoaded, CoreError> {
        validate_launch_options(&LaunchOptions {
            resume: Some(session_id.clone()),
            ..LaunchOptions::default()
        })
        .map_err(CoreError::InvalidArgument)?;
        let s = self.get(key)?;
        if let Some(h) = s.cached_history(&session_id) {
            return Ok(h);
        }
        let cwd = display_path(&s.cwd);
        let root = crate::sessions::paths::projects_root()
            .ok_or_else(|| CoreError::Io("dossier personnel introuvable (USERPROFILE)".into()))?;
        let k = key.clone();
        let h = tokio::task::spawn_blocking(move || {
            let dir = crate::sessions::paths::find_project_dir(&root, &cwd)
                .ok_or_else(|| CoreError::Io(format!("aucun transcript pour le dossier {cwd}")))?;
            crate::sessions::transcript::load_history(&dir, &session_id, &k)
        })
        .await
        .map_err(|e| CoreError::Io(e.to_string()))??;
        Ok(s.keep_history(h))
    }
}
