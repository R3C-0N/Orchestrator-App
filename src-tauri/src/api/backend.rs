//! Jalon J17 (étape 0, figé) : où vivent les sessions principales.
//!
//! Les commandes Tauri de sessions passent par [`SessionBackend`] :
//! - [`AppState`] (ci-dessous) : sessions dans le processus de l'app, comme
//!   aujourd'hui ; secours si l'hôte est indisponible, développement, tests ;
//! - le backend distant (agent B, `api/remote.rs`) : sessions dans l'hôte de
//!   sessions (`host/`), par le named pipe (`host::proto`).
//!
//! Le texte d'un message arrive déjà développé (images collées écrites sur
//! disque par l'app, `pasted.rs`). Les sessions d'amélioration ne passent
//! pas par ce trait : leurs tours restent lancés par l'app.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use super::commands::AppState;
use super::types::{
    Answers, BridgeInfo, CoreError, ExitInfo, FormAnswer, HistoryLoaded, InterruptAck,
    RemoteControlRequest, SessionKey, SessionResync, SessionStarted, SkipReason,
};
use crate::host::proto::StartMain;
use crate::process::supervisor::Attachment;

/// Futur renvoyé par les méthodes de [`SessionBackend`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Nature du backend (diagnostics, interface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Sessions dans le processus de l'app.
    Local,
    /// Sessions dans l'hôte de pid `pid`.
    Host { pid: u32 },
}

/// Opérations sur les sessions principales, dans l'app ou dans l'hôte.
pub trait SessionBackend: Send + Sync {
    fn kind(&self) -> BackendKind;

    /// `start_session` : lance une session principale, dont les événements
    /// partent vers `page`.
    fn start_main(
        &self,
        req: StartMain,
        page: Attachment,
    ) -> BoxFuture<'_, Result<SessionStarted, CoreError>>;

    fn send_message(
        &self,
        session: SessionKey,
        text: String,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    fn interrupt(
        &self,
        session: SessionKey,
        cancel_queued: bool,
    ) -> BoxFuture<'_, Result<InterruptAck, CoreError>>;

    fn set_model(
        &self,
        session: SessionKey,
        model: String,
    ) -> BoxFuture<'_, Result<String, CoreError>>;

    /// J18 : `remote_control` (accès mobile par claude.ai/code).
    fn remote_control(
        &self,
        session: SessionKey,
        req: RemoteControlRequest,
    ) -> BoxFuture<'_, Result<BridgeInfo, CoreError>>;

    fn answer_question(
        &self,
        session: SessionKey,
        request_id: String,
        answers: Answers,
        response: Option<String>,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    fn skip_question(
        &self,
        session: SessionKey,
        request_id: String,
        reason: SkipReason,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    /// J19 : `form_answer` : réponse de l'utilisateur à un formulaire
    /// dynamique (version de la question comprise).
    fn answer_form(
        &self,
        session: SessionKey,
        form_id: String,
        answer: FormAnswer,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    /// J19 : `form_resend` : réponses d'un formulaire interrompu renvoyées
    /// au fil principal.
    fn resend_form(
        &self,
        session: SessionKey,
        form_id: String,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    fn stop_session(&self, session: SessionKey) -> BoxFuture<'_, Result<ExitInfo, CoreError>>;

    /// `load_history` : historique repris (cache de la session, sinon
    /// transcript).
    fn history(
        &self,
        session: SessionKey,
        session_id: String,
    ) -> BoxFuture<'_, Result<HistoryLoaded, CoreError>>;

    /// `attach_sessions` : `page` devient la destination de toutes les
    /// sessions ; rend de quoi les reconstruire, sans trou de `seq`.
    fn attach_all(&self, page: Attachment) -> BoxFuture<'_, Result<Vec<SessionResync>, CoreError>>;

    /// Page rechargée (`on_page_load`) : sessions détachées. Synchrone :
    /// la génération de page doit avancer avant le prochain `attach_all`.
    fn detach_all(&self) -> usize;

    /// Vrai si toutes les sessions principales vivantes sont au repos.
    fn all_idle(&self) -> BoxFuture<'_, Result<bool, CoreError>>;

    /// Redémarrage annoncé : garder les sessions sans client jusqu'à
    /// `within` (hôte seulement).
    fn hold_for_restart(&self, within: Duration) -> BoxFuture<'_, Result<(), CoreError>>;

    /// Fermeture normale de l'app : arrêter toutes les sessions.
    fn stop_all(&self) -> BoxFuture<'_, ()>;
}

impl SessionBackend for AppState {
    fn kind(&self) -> BackendKind {
        BackendKind::Local
    }

    fn start_main(
        &self,
        req: StartMain,
        page: Attachment,
    ) -> BoxFuture<'_, Result<SessionStarted, CoreError>> {
        Box::pin(async move {
            AppState::start_main(self, &req.cwd, req.resume, req.model, req.patience, page).await
        })
    }

    fn send_message(
        &self,
        session: SessionKey,
        text: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { AppState::send_message(self, &session, &text) })
    }

    fn interrupt(
        &self,
        session: SessionKey,
        cancel_queued: bool,
    ) -> BoxFuture<'_, Result<InterruptAck, CoreError>> {
        Box::pin(async move { AppState::interrupt(self, &session, cancel_queued).await })
    }

    fn set_model(
        &self,
        session: SessionKey,
        model: String,
    ) -> BoxFuture<'_, Result<String, CoreError>> {
        Box::pin(async move { AppState::set_model(self, &session, &model).await })
    }

    fn remote_control(
        &self,
        session: SessionKey,
        req: RemoteControlRequest,
    ) -> BoxFuture<'_, Result<BridgeInfo, CoreError>> {
        Box::pin(async move { AppState::remote_control(self, &session, &req).await })
    }

    fn answer_question(
        &self,
        session: SessionKey,
        request_id: String,
        answers: Answers,
        response: Option<String>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            AppState::answer_question(self, &session, &request_id, &answers, response.as_deref())
        })
    }

    fn skip_question(
        &self,
        session: SessionKey,
        request_id: String,
        reason: SkipReason,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { AppState::skip_question(self, &session, &request_id, reason) })
    }

    fn answer_form(
        &self,
        session: SessionKey,
        form_id: String,
        answer: FormAnswer,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { AppState::answer_form(self, &session, &form_id, &answer) })
    }

    fn resend_form(
        &self,
        session: SessionKey,
        form_id: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { AppState::resend_form(self, &session, &form_id) })
    }

    fn stop_session(&self, session: SessionKey) -> BoxFuture<'_, Result<ExitInfo, CoreError>> {
        Box::pin(async move { AppState::stop_session(self, &session).await })
    }

    fn history(
        &self,
        session: SessionKey,
        session_id: String,
    ) -> BoxFuture<'_, Result<HistoryLoaded, CoreError>> {
        Box::pin(async move { AppState::history(self, &session, session_id).await })
    }

    fn attach_all(&self, page: Attachment) -> BoxFuture<'_, Result<Vec<SessionResync>, CoreError>> {
        Box::pin(async move { Ok(AppState::attach_all(self, page)) })
    }

    fn detach_all(&self) -> usize {
        AppState::detach_all(self)
    }

    fn all_idle(&self) -> BoxFuture<'_, Result<bool, CoreError>> {
        Box::pin(async move { Ok(self.main_idle()) })
    }

    fn hold_for_restart(&self, _within: Duration) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            Err(CoreError::NotImplemented(
                "sessions dans l'app : rien ne survit au redémarrage".into(),
            ))
        })
    }

    fn stop_all(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { AppState::stop_all(self).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_state_is_a_local_backend() {
        let state = AppState::new(std::env::temp_dir());
        let b: &dyn SessionBackend = &state;
        assert_eq!(b.kind(), BackendKind::Local);
    }
}
