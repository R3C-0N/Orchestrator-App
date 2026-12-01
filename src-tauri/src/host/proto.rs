//! Protocole entre l'app et l'hôte de sessions (jalon J17, étape 0 : figé).
//!
//! Transport : named pipe [`pipe_name`] (DACL limitée au SID de
//! l'utilisateur, `PIPE_REJECT_REMOTE_CLIENTS`, premier exemplaire seulement ;
//! essai de l'étape 0). Trames : longueur sur 4 octets little-endian, puis un
//! objet JSON (serde) de [`Frame`]. Au plus [`MAX_FRAME`] octets.
//!
//! **Enveloppe figée** : [`Frame::Hello`], [`Frame::HelloAck`] et
//! [`Frame::ShutdownWhenIdle`] ne changent jamais de forme, quelle que soit
//! la version : toute app peut lire la version d'un hôte et lui demander de
//! s'arrêter au repos. Tout le reste ([`Request`], [`Response`],
//! [`Push`]) suit [`PROTOCOL_VERSION`] : l'app refuse un hôte d'une autre
//! version (aucune commande sauf `ShutdownWhenIdle`).
//!
//! Sécurité : l'hôte ne lance que `claude.exe` (trouvé par lui-même), avec
//! des options validées (`process::spawn::validate_launch_options`) ; pas
//! d'argument libre, pas d'environnement fourni par le client. Les tours
//! d'amélioration restent lancés par l'app (liste blanche d'environnement,
//! outils refusés : spec, décision 17).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::api::events::CoreEvent;
use crate::api::types::{
    Answers, BridgeInfo, CoreError, ExitInfo, FormAnswer, HistoryLoaded, InterruptAck,
    RemoteControlRequest, SessionKey, SessionResync, SessionStarted, SkipReason,
};

/// Version du protocole (hors enveloppe figée). Incrémentée à chaque
/// changement de [`Request`], [`Response`] ou [`Push`]. 2 : J18
/// ([`Request::RemoteControl`], [`Response::Bridge`]). 3 : J19
/// ([`Request::FormAnswer`], [`Request::FormResend`] ; événements des
/// formulaires dans les lots).
pub const PROTOCOL_VERSION: u32 = 3;

/// Taille maximale d'une trame (un `attach` de 10 000 événements tient
/// largement en dessous).
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// Délai d'arrêt de l'hôte sans session ni client.
pub const IDLE_EXIT: Duration = Duration::from_secs(30);

/// Délai de garde des sessions sans client (app plantée) : arrêtées
/// ensuite, comme `DETACH_GRACE` aujourd'hui.
pub const ORPHAN_GRACE: Duration = Duration::from_secs(5 * 60);

/// Délai de garde maximal annoncé par un redémarrage ([`Request::HoldForRestart`]).
pub const RESTART_HOLD_MAX: Duration = Duration::from_secs(10 * 60);

/// Délai de connexion du nouvel exe après un remplacement : au-delà, le
/// lanceur remet l'ancien exe en place et le relance.
pub const NEW_APP_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Nom du pipe de l'hôte de l'utilisateur `sid` (un seul hôte par
/// utilisateur : `FILE_FLAG_FIRST_PIPE_INSTANCE`).
pub fn pipe_name(sid: &str) -> String {
    format!(r"\\.\pipe\orchestrator-host-{sid}")
}

/// Trame du pipe, dans les deux sens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "f", rename_all = "snake_case")]
pub enum Frame {
    /// Enveloppe figée. Client → hôte, première trame.
    Hello {
        proto: u32,
        build_commit: String,
        host_fp: String,
        /// Pid du client (vérifié par `GetNamedPipeClientProcessId`).
        pid: u32,
    },
    /// Enveloppe figée. Hôte → client, réponse à `Hello`. `accepted` faux :
    /// version différente ou client refusé (`reason`).
    HelloAck {
        proto: u32,
        build_commit: String,
        host_fp: String,
        pid: u32,
        accepted: bool,
        reason: Option<String>,
    },
    /// Enveloppe figée. Client → hôte : s'arrêter dès qu'aucune session
    /// ne vit plus (accepté quelle que soit la version).
    ShutdownWhenIdle,
    /// Client → hôte.
    Request { id: u64, req: Request },
    /// Hôte → client, réponse à `Request { id }`.
    Response {
        id: u64,
        res: Result<Response, CoreError>,
    },
    /// Hôte → client, sans demande.
    Push(Push),
}

/// Lancement d'une session principale (corps de `start_session`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartMain {
    pub cwd: String,
    pub resume: Option<String>,
    pub model: Option<String>,
    /// Facteur de patience de l'attente d'`initialize` (« Réessayer avec
    /// plus de temps ») : `None` = 1. Champ facultatif ajouté sans changer
    /// [`PROTOCOL_VERSION`] : un hôte qui ne le connaît pas l'ignore (délai
    /// normal), une app qui ne l'envoie pas obtient le délai normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patience: Option<u32>,
}

/// Demandes du client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum Request {
    StartMain(StartMain),
    /// Texte déjà développé par l'app (images collées écrites sur disque).
    Send {
        session: SessionKey,
        text: String,
    },
    Interrupt {
        session: SessionKey,
        cancel_queued: bool,
    },
    SetModel {
        session: SessionKey,
        model: String,
    },
    Answer {
        session: SessionKey,
        request_id: String,
        answers: Answers,
        response: Option<String>,
    },
    Skip {
        session: SessionKey,
        request_id: String,
        reason: SkipReason,
    },
    Stop {
        session: SessionKey,
    },
    /// Historique repris (cache de la session, sinon lu dans le transcript).
    History {
        session: SessionKey,
        session_id: String,
    },
    /// Rattachement : ce client devient la destination de toutes les
    /// sessions (il remplace le précédent, génération `page_gen`).
    Attach {
        page_gen: u64,
    },
    /// Page rechargée : sessions détachées jusqu'au prochain `Attach`.
    Detach {
        page_gen: u64,
    },
    /// Vrai si toutes les sessions principales vivantes sont au repos (pas
    /// de tour, pas de question, aucun agent en cours).
    AllIdle,
    /// Redémarrage annoncé : sessions gardées sans client jusqu'à
    /// `secs` (borné par [`RESTART_HOLD_MAX`]).
    HoldForRestart {
        secs: u64,
    },
    /// Fermeture normale de l'app : arrêter toutes les sessions.
    StopAll,
    /// Lanceur de mise à jour : attendre la fin de `old_pid`, remplacer
    /// l'exe installé par `exe` (SHA-256 `sha256`) par renommage, lancer le
    /// nouvel exe avec `--restored <restart_id>` ; s'il ne se connecte pas
    /// dans [`NEW_APP_CONNECT_TIMEOUT`], remettre l'ancien et le relancer.
    RunUpdate(RunUpdate),
    /// J18 : `control_request` `remote_control` vers la session (accès
    /// mobile). L'hôte valide `name` et `reattach_session_id`.
    RemoteControl {
        session: SessionKey,
        req: RemoteControlRequest,
    },
    /// J19 : réponse de l'utilisateur à un formulaire dynamique
    /// ([`Response::Done`]).
    FormAnswer {
        session: SessionKey,
        form_id: String,
        answer: FormAnswer,
    },
    /// J19 : réponses d'un formulaire interrompu renvoyées au fil principal
    /// ([`Response::Done`]).
    FormResend {
        session: SessionKey,
        form_id: String,
    },
}

/// Paramètres de [`Request::RunUpdate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunUpdate {
    /// Exe compilé, sous `%LOCALAPPDATA%\orchestrator\update\<commit>\`.
    pub exe: String,
    pub sha256: String,
    /// Exe installé à remplacer (celui du client, vérifié par l'hôte).
    pub installed: String,
    pub restart_id: String,
    pub old_pid: u32,
}

/// Réponses de l'hôte, une par variante de [`Request`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum Response {
    Started(SessionStarted),
    Done,
    Interrupted(InterruptAck),
    Model {
        model: String,
    },
    Stopped(ExitInfo),
    History(HistoryLoaded),
    Attached {
        sessions: Vec<SessionResync>,
    },
    Idle {
        idle: bool,
    },
    /// Réponse à [`Request::RemoteControl`].
    Bridge(BridgeInfo),
}

/// Messages spontanés de l'hôte.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "p", rename_all = "snake_case")]
pub enum Push {
    /// Lot d'événements (même regroupement qu'aujourd'hui), pour le client
    /// attaché de génération `page_gen`.
    Events {
        page_gen: u64,
        batch: Vec<CoreEvent>,
    },
    /// Un autre client a pris la place de celui-ci.
    Replaced,
}

/// Encode une trame (longueur little-endian + JSON).
pub fn encode(frame: &Frame) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(frame).map_err(|e| e.to_string())?;
    if body.len() > MAX_FRAME {
        return Err(format!("trame trop grande : {} octets", body.len()));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Longueur annoncée par un en-tête de trame, refusée au-delà de [`MAX_FRAME`].
pub fn frame_len(header: [u8; 4]) -> Result<usize, String> {
    let n = u32::from_le_bytes(header) as usize;
    if n > MAX_FRAME {
        return Err(format!("trame annoncée trop grande : {n} octets"));
    }
    Ok(n)
}

/// Décode le corps d'une trame.
pub fn decode(body: &[u8]) -> Result<Frame, String> {
    serde_json::from_slice(body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_frozen_envelope() {
        let f = Frame::Hello {
            proto: PROTOCOL_VERSION,
            build_commit: "abc".into(),
            host_fp: "0123456789abcdef".into(),
            pid: 42,
        };
        let bytes = encode(&f).unwrap();
        let n = frame_len(bytes[..4].try_into().unwrap()).unwrap();
        assert_eq!(n, bytes.len() - 4);
        // Forme figée de l'enveloppe : lue par toutes les versions.
        let v: serde_json::Value = serde_json::from_slice(&bytes[4..]).unwrap();
        assert_eq!(v["f"], "hello");
        assert_eq!(v["proto"], PROTOCOL_VERSION);
        assert!(matches!(
            decode(&bytes[4..]).unwrap(),
            Frame::Hello { pid: 42, .. }
        ));
        let s = serde_json::to_value(Frame::ShutdownWhenIdle).unwrap();
        assert_eq!(s, serde_json::json!({ "f": "shutdown_when_idle" }));
    }

    #[test]
    fn oversized_frame_is_refused() {
        assert!(frame_len(((MAX_FRAME + 1) as u32).to_le_bytes()).is_err());
    }

    #[test]
    fn pipe_name_is_per_user() {
        assert_eq!(
            pipe_name("S-1-5-21-1-2-3-1001"),
            r"\\.\pipe\orchestrator-host-S-1-5-21-1-2-3-1001"
        );
    }
}
