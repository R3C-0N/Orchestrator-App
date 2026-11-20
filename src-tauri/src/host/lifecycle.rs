//! Hôte de sessions (J17, agent A) : durée de vie (`proto::IDLE_EXIT`,
//! `ORPHAN_GRACE`, `RESTART_HOLD_MAX`, `ShutdownWhenIdle`).
//!
//! Règles (plan J17, décisions 4 et « forme de l'hôte ») :
//! - sans session vivante ni client connecté pendant `idle_exit` : l'hôte
//!   sort ;
//! - `ShutdownWhenIdle` reçu : l'hôte sort dès qu'aucune session ne vit ;
//! - sessions sans interface rattachée (client perdu, ou page détachée sans
//!   nouvel `Attach`) : arrêtées, comme une fermeture normale, après
//!   `orphan_grace` (app plantée) ; si un redémarrage a été annoncé
//!   (`HoldForRestart`), gardées jusqu'à l'échéance annoncée (au plus
//!   `restart_hold_max`) ou jusqu'au retour d'un client (`Attach`) ;
//! - un lanceur de mise à jour en cours ([`Lifecycle::busy`]) empêche la
//!   sortie et l'arrêt des sessions.
//!
//! Logique pure ([`Lifecycle::tick`], horloge donnée) : le serveur l'appelle
//! périodiquement et applique l'[`Action`].

use std::time::{Duration, Instant};

/// Délais de la durée de vie (production : constantes de `proto` ; tests :
/// raccourcis).
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub idle_exit: Duration,
    pub orphan_grace: Duration,
    pub restart_hold_max: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            idle_exit: super::proto::IDLE_EXIT,
            orphan_grace: super::proto::ORPHAN_GRACE,
            restart_hold_max: super::proto::RESTART_HOLD_MAX,
        }
    }
}

/// Ce que l'hôte doit faire après un [`Lifecycle::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Keep,
    /// Arrêter toutes les sessions (sans interface depuis l'échéance).
    StopSessions,
    /// Sortir du processus.
    Exit,
}

/// État observé par le serveur à chaque passe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    /// Sessions dont le processus vit.
    pub sessions: usize,
    /// Un client « interface » est connecté.
    pub client: bool,
    /// … et rattaché (pas de `Detach` en cours).
    pub attached: bool,
}

/// Durée de vie de l'hôte.
#[derive(Debug)]
pub struct Lifecycle {
    t: Timeouts,
    idle_since: Option<Instant>,
    orphan_since: Option<Instant>,
    hold_until: Option<Instant>,
    shutdown_when_idle: bool,
    busy: u32,
}

impl Lifecycle {
    pub fn new(t: Timeouts, now: Instant) -> Self {
        Lifecycle {
            t,
            // Démarré sans client : l'attente commence tout de suite (un
            // hôte lancé puis jamais rejoint sort seul).
            idle_since: Some(now),
            orphan_since: None,
            hold_until: None,
            shutdown_when_idle: false,
            busy: 0,
        }
    }

    pub fn timeouts(&self) -> Timeouts {
        self.t
    }

    /// `HoldForRestart { secs }` : garde annoncée, bornée par
    /// `restart_hold_max` ; remplace la précédente. Durée nulle : garde
    /// annulée, régime normal (client présent, sinon `orphan_grace` depuis
    /// la perte du client).
    pub fn hold(&mut self, now: Instant, within: Duration) {
        self.hold_until = if within.is_zero() {
            None
        } else {
            Some(now + within.min(self.t.restart_hold_max))
        };
    }

    /// Échéance de la garde annoncée, s'il y en a une.
    pub fn hold_until(&self) -> Option<Instant> {
        self.hold_until
    }

    /// Un client s'est rattaché (`Attach`) : la garde est consommée.
    pub fn attached(&mut self) {
        self.hold_until = None;
        self.orphan_since = None;
    }

    /// `ShutdownWhenIdle` reçu.
    pub fn shutdown_when_idle(&mut self) {
        self.shutdown_when_idle = true;
    }

    pub fn wants_shutdown(&self) -> bool {
        self.shutdown_when_idle
    }

    /// Lanceur de mise à jour en cours (début / fin).
    pub fn busy(&mut self, on: bool) {
        if on {
            self.busy += 1;
        } else {
            self.busy = self.busy.saturating_sub(1);
        }
    }

    /// Une passe : décide d'après l'état observé.
    pub fn tick(&mut self, now: Instant, o: Observed) -> Action {
        if self.busy > 0 {
            self.idle_since = None;
            return Action::Keep;
        }
        if self.shutdown_when_idle && o.sessions == 0 {
            return Action::Exit;
        }
        // Sortie au repos.
        if o.sessions == 0 && !o.client {
            let since = *self.idle_since.get_or_insert(now);
            if now.duration_since(since) >= self.t.idle_exit {
                return Action::Exit;
            }
        } else {
            self.idle_since = None;
        }
        // Garde des sessions sans interface.
        if o.client && o.attached {
            self.orphan_since = None;
            // Garde annoncée échue pendant que l'interface est encore là :
            // elle ne vaudra pas pour une perte ultérieure.
            if self.hold_until.is_some_and(|h| now >= h) {
                self.hold_until = None;
            }
            return Action::Keep;
        }
        if o.sessions == 0 {
            self.orphan_since = None;
            return Action::Keep;
        }
        let since = *self.orphan_since.get_or_insert(now);
        let deadline = self.hold_until.unwrap_or(since + self.t.orphan_grace);
        if now >= deadline {
            self.hold_until = None;
            self.orphan_since = None;
            return Action::StopSessions;
        }
        Action::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn t() -> Timeouts {
        Timeouts {
            idle_exit: 30 * S,
            orphan_grace: 300 * S,
            restart_hold_max: 600 * S,
        }
    }

    fn obs(sessions: usize, client: bool, attached: bool) -> Observed {
        Observed {
            sessions,
            client,
            attached,
        }
    }

    #[test]
    fn exits_after_idle_without_client() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        assert_eq!(l.tick(t0 + 29 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 30 * S, obs(0, false, false)), Action::Exit);
        // Un client remet le compteur à zéro.
        let mut l = Lifecycle::new(t(), t0);
        assert_eq!(l.tick(t0 + 20 * S, obs(0, true, true)), Action::Keep);
        assert_eq!(l.tick(t0 + 40 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 69 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 70 * S, obs(0, false, false)), Action::Exit);
    }

    #[test]
    fn orphan_sessions_stopped_after_grace() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        assert_eq!(l.tick(t0, obs(2, true, true)), Action::Keep);
        assert_eq!(l.tick(t0 + S, obs(2, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 300 * S, obs(2, false, false)), Action::Keep);
        assert_eq!(
            l.tick(t0 + 301 * S, obs(2, false, false)),
            Action::StopSessions
        );
        // Sessions arrêtées, plus de client : sortie après `idle_exit`.
        assert_eq!(l.tick(t0 + 302 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 332 * S, obs(0, false, false)), Action::Exit);
    }

    #[test]
    fn hold_keeps_sessions_until_deadline_or_attach() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        l.hold(t0, 10_000 * S);
        assert_eq!(l.hold_until(), Some(t0 + 600 * S), "borné");
        assert_eq!(l.tick(t0 + S, obs(1, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 599 * S, obs(1, false, false)), Action::Keep);
        assert_eq!(
            l.tick(t0 + 600 * S, obs(1, false, false)),
            Action::StopSessions
        );

        let mut l = Lifecycle::new(t(), t0);
        l.hold(t0, 60 * S);
        assert_eq!(l.tick(t0 + 30 * S, obs(1, false, false)), Action::Keep);
        // Retour d'un client : garde consommée, règle ordinaire ensuite.
        l.attached();
        assert_eq!(l.tick(t0 + 31 * S, obs(1, true, true)), Action::Keep);
        assert_eq!(l.hold_until(), None);
        assert_eq!(l.tick(t0 + 100 * S, obs(1, false, false)), Action::Keep);
        assert_eq!(
            l.tick(t0 + 400 * S, obs(1, false, false)),
            Action::StopSessions
        );
    }

    #[test]
    fn expired_hold_does_not_shorten_a_later_loss() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        l.hold(t0, 10 * S);
        assert_eq!(l.tick(t0 + 20 * S, obs(1, true, true)), Action::Keep);
        assert_eq!(l.tick(t0 + 21 * S, obs(1, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 200 * S, obs(1, false, false)), Action::Keep);
    }

    #[test]
    fn new_hold_replaces_and_zero_cancels() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        l.hold(t0, 60 * S);
        l.hold(t0, 120 * S);
        assert_eq!(l.hold_until(), Some(t0 + 120 * S), "remplacée");
        l.hold(t0, 10 * S);
        assert_eq!(
            l.hold_until(),
            Some(t0 + 10 * S),
            "remplacée, même plus courte"
        );
        l.hold(t0, Duration::ZERO);
        assert_eq!(l.hold_until(), None, "annulée");
        // Client perdu ensuite : régime ordinaire (`orphan_grace`), pas
        // d'arrêt immédiat.
        assert_eq!(l.tick(t0 + S, obs(1, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 300 * S, obs(1, false, false)), Action::Keep);
        assert_eq!(
            l.tick(t0 + 301 * S, obs(1, false, false)),
            Action::StopSessions
        );
        // Annulée après la perte du client : délai compté depuis la perte.
        let mut l = Lifecycle::new(t(), t0);
        l.hold(t0, 600 * S);
        assert_eq!(l.tick(t0 + S, obs(1, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 400 * S, obs(1, false, false)), Action::Keep);
        l.hold(t0 + 400 * S, Duration::ZERO);
        assert_eq!(
            l.tick(t0 + 401 * S, obs(1, false, false)),
            Action::StopSessions
        );
    }

    #[test]
    fn shutdown_when_idle_waits_for_sessions() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        l.shutdown_when_idle();
        assert_eq!(l.tick(t0, obs(1, true, true)), Action::Keep);
        assert_eq!(l.tick(t0 + S, obs(0, true, true)), Action::Exit);
    }

    #[test]
    fn busy_runner_blocks_everything() {
        let t0 = Instant::now();
        let mut l = Lifecycle::new(t(), t0);
        l.busy(true);
        assert_eq!(l.tick(t0 + 1000 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 2000 * S, obs(1, false, false)), Action::Keep);
        l.busy(false);
        assert_eq!(l.tick(t0 + 2001 * S, obs(0, false, false)), Action::Keep);
        assert_eq!(l.tick(t0 + 2031 * S, obs(0, false, false)), Action::Exit);
    }
}
