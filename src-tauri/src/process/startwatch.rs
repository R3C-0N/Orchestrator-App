//! Délai adaptatif de la réponse à `initialize` (démarrage de `claude.exe`).
//!
//! Un délai fixe ne convient pas : sur un projet avec des hooks `SessionStart`
//! de plugins, `claude.exe` met 15 s à répondre à vide et près de 19 s en
//! reprise d'une grosse session ; sous charge il dépasse 20 s. On attend donc
//! tant que le CLI **montre qu'il travaille** :
//!
//! - chaque ligne reçue (stdout, y compris `hook_*` et `mcp_message`, ou
//!   stderr) réarme un délai d'inactivité ([`INITIALIZE_IDLE`], doublé tant
//!   qu'un hook est en cours : un hook ne dit rien entre `hook_started` et
//!   `hook_response`) ;
//! - une limite globale ([`INITIALIZE_LIMIT`]) borne l'attente d'un CLI
//!   bavard qui ne répond jamais.
//!
//! « Réessayer avec plus de temps » multiplie les deux par un facteur de
//! patience ([`MAX_START_PATIENCE`] au plus).
//!
//! [`INITIALIZE_IDLE`]: crate::process::supervisor::INITIALIZE_IDLE
//! [`INITIALIZE_LIMIT`]: crate::process::supervisor::INITIALIZE_LIMIT
//! [`MAX_START_PATIENCE`]: crate::process::supervisor::MAX_START_PATIENCE

use std::time::{Duration, Instant};

use crate::protocol::inbound::HookEvent;

/// Hooks en cours gardés au plus (un CLI qui n'enverrait jamais de
/// `hook_response` ne fait pas grossir la liste sans fin).
const MAX_HOOKS: usize = 32;

/// Début du message d'un abandon pour délai ; l'interface s'y fie pour
/// proposer « Réessayer avec plus de temps » (`src/lib/core/client.ts`,
/// `isStartTimeout`).
pub const INIT_TIMEOUT_PREFIX: &str = "pas de réponse à initialize (délai dépassé)";

#[derive(Debug, Clone)]
struct RunningHook {
    id: Option<String>,
    name: String,
    since: Instant,
}

/// Activité de `claude.exe` pendant l'attente de la réponse à `initialize`.
/// Partagée par le lecteur de stdout, celui de stderr et l'attente ; plus
/// rien n'est noté après [`StartWatch::finish`].
#[derive(Debug, Clone)]
pub struct StartWatch {
    active: bool,
    last_output: Option<Instant>,
    lines: u64,
    hooks: Vec<RunningHook>,
}

impl Default for StartWatch {
    fn default() -> Self {
        StartWatch {
            active: true,
            last_output: None,
            lines: 0,
            hooks: Vec::new(),
        }
    }
}

/// Décision de l'attente à l'instant `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartVerdict {
    /// Continuer jusqu'à cette échéance au plus (puis réexaminer).
    Wait(Instant),
    /// Abandonner : ce qui était en cours (sans le préfixe).
    GiveUp(String),
}

impl StartWatch {
    /// Une ligne reçue du CLI (stdout ou stderr).
    pub fn output(&mut self, now: Instant) {
        if self.active {
            self.last_output = Some(now);
            self.lines += 1;
        }
    }

    /// `system/hook_*` reçu (après [`StartWatch::output`]).
    pub fn hook(&mut self, h: &HookEvent, now: Instant) {
        if !self.active {
            return;
        }
        match h.subtype.as_deref() {
            Some("hook_started") => {
                if self.hooks.len() == MAX_HOOKS {
                    self.hooks.remove(0);
                }
                self.hooks.push(RunningHook {
                    id: h.hook_id.clone(),
                    name: h
                        .hook_name
                        .clone()
                        .or_else(|| h.hook_event.clone())
                        .unwrap_or_else(|| "?".into()),
                    since: now,
                });
            }
            Some("hook_response") => {
                let pos = match &h.hook_id {
                    Some(id) => self.hooks.iter().position(|x| x.id.as_ref() == Some(id)),
                    None => self
                        .hooks
                        .iter()
                        .position(|x| Some(&x.name) == h.hook_name.as_ref()),
                };
                if let Some(p) = pos {
                    self.hooks.remove(p);
                }
            }
            _ => {}
        }
    }

    /// Fin de l'attente : plus rien n'est noté.
    pub fn finish(&mut self) {
        self.active = false;
        self.hooks.clear();
    }

    /// Lignes reçues pendant l'attente.
    pub fn lines(&self) -> u64 {
        self.lines
    }

    /// Hook en cours le plus ancien.
    fn oldest_hook(&self) -> Option<&RunningHook> {
        self.hooks.iter().min_by_key(|h| h.since)
    }

    /// Faut-il continuer d'attendre ? `started` : envoi d'`initialize`.
    pub fn verdict(
        &self,
        started: Instant,
        now: Instant,
        idle: Duration,
        limit: Duration,
    ) -> StartVerdict {
        let limit_at = started + limit;
        let last = self.last_output.unwrap_or(started).max(started);
        let hook = self.oldest_hook();
        // Un hook ne dit rien entre son début et sa fin : délai doublé.
        let idle_eff = if hook.is_some() { idle * 2 } else { idle };
        let idle_at = last + idle_eff;
        let elapsed = now.saturating_duration_since(started);
        let hook_note = hook.map(|h| {
            format!(
                "hook {} en cours depuis {}",
                h.name,
                human(now.saturating_duration_since(h.since))
            )
        });
        let silence = now.saturating_duration_since(last);
        if now >= limit_at {
            let mut parts = vec![format!("limite de {} atteinte", human(limit))];
            parts.extend(hook_note);
            parts.push(match self.last_output {
                Some(_) => format!("dernière sortie de claude.exe il y a {}", human(silence)),
                None => "aucune sortie de claude.exe".into(),
            });
            return StartVerdict::GiveUp(parts.join(" ; "));
        }
        if now >= idle_at {
            let mut parts = vec![match self.last_output {
                Some(_) => format!("aucune sortie de claude.exe depuis {}", human(silence)),
                None => format!(
                    "aucune sortie de claude.exe depuis le lancement ({})",
                    human(silence)
                ),
            }];
            parts.extend(hook_note);
            parts.push(format!("abandon après {}", human(elapsed)));
            return StartVerdict::GiveUp(parts.join(" ; "));
        }
        StartVerdict::Wait(idle_at.min(limit_at))
    }
}

/// Durée lisible : « 850 ms », « 32 s », « 3 min », « 2 min 5 s ».
pub fn human(d: Duration) -> String {
    let s = d.as_secs();
    if s == 0 {
        return format!("{} ms", d.as_millis());
    }
    if s < 120 {
        return format!("{s} s");
    }
    match (s / 60, s % 60) {
        (m, 0) => format!("{m} min"),
        (m, r) => format!("{m} min {r} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(sub: &str, id: &str, name: &str) -> HookEvent {
        HookEvent {
            subtype: Some(sub.into()),
            hook_id: Some(id.into()),
            hook_name: Some(name.into()),
            hook_event: Some("SessionStart".into()),
            ..HookEvent::default()
        }
    }

    const IDLE: Duration = Duration::from_secs(30);
    const LIMIT: Duration = Duration::from_secs(180);

    #[test]
    fn each_line_rearms_the_idle_delay() {
        let t0 = Instant::now();
        let mut w = StartWatch::default();
        assert_eq!(
            w.verdict(t0, t0, IDLE, LIMIT),
            StartVerdict::Wait(t0 + IDLE)
        );
        let t = t0 + Duration::from_secs(25);
        w.output(t);
        // 40 s après le lancement, 15 s après la dernière ligne : on attend.
        assert_eq!(
            w.verdict(t0, t0 + Duration::from_secs(40), IDLE, LIMIT),
            StartVerdict::Wait(t + IDLE)
        );
        let StartVerdict::GiveUp(why) = w.verdict(t0, t + IDLE, IDLE, LIMIT) else {
            panic!("abandon attendu");
        };
        assert_eq!(
            why,
            "aucune sortie de claude.exe depuis 30 s ; abandon après 55 s"
        );
    }

    #[test]
    fn silent_from_the_start() {
        let t0 = Instant::now();
        let w = StartWatch::default();
        let StartVerdict::GiveUp(why) = w.verdict(t0, t0 + IDLE, IDLE, LIMIT) else {
            panic!("abandon attendu");
        };
        assert!(
            why.starts_with("aucune sortie de claude.exe depuis le lancement (30 s)"),
            "{why}"
        );
    }

    #[test]
    fn running_hook_doubles_idle_and_is_named() {
        let t0 = Instant::now();
        let mut w = StartWatch::default();
        let t = t0 + Duration::from_secs(18);
        w.output(t);
        w.hook(&hook("hook_started", "h1", "SessionStart:resume"), t);
        assert_eq!(
            w.verdict(t0, t + IDLE, IDLE, LIMIT),
            StartVerdict::Wait(t + IDLE * 2)
        );
        let StartVerdict::GiveUp(why) = w.verdict(t0, t + IDLE * 2, IDLE, LIMIT) else {
            panic!("abandon attendu");
        };
        assert_eq!(
            why,
            "aucune sortie de claude.exe depuis 60 s ; hook SessionStart:resume en cours depuis 60 s ; abandon après 78 s"
        );
        // Réponse du hook : délai normal.
        w.hook(&hook("hook_response", "h1", "SessionStart:resume"), t);
        assert_eq!(w.verdict(t0, t, IDLE, LIMIT), StartVerdict::Wait(t + IDLE));
    }

    #[test]
    fn global_limit_wins_over_chatter() {
        let t0 = Instant::now();
        let mut w = StartWatch::default();
        let mut t = t0;
        while t < t0 + LIMIT {
            t += Duration::from_secs(5);
            w.output(t);
        }
        assert_eq!(
            w.verdict(t0, t0 + LIMIT - Duration::from_secs(10), IDLE, LIMIT),
            StartVerdict::Wait(t0 + LIMIT)
        );
        let StartVerdict::GiveUp(why) = w.verdict(t0, t0 + LIMIT, IDLE, LIMIT) else {
            panic!("abandon attendu");
        };
        assert!(why.starts_with("limite de 3 min atteinte"), "{why}");
        assert!(
            why.contains("dernière sortie de claude.exe il y a"),
            "{why}"
        );
    }

    #[test]
    fn nothing_noted_after_finish() {
        let t0 = Instant::now();
        let mut w = StartWatch::default();
        w.finish();
        w.output(t0 + Duration::from_secs(1));
        w.hook(&hook("hook_started", "h", "X"), t0);
        assert_eq!(w.lines(), 0);
        assert!(w.oldest_hook().is_none());
    }

    #[test]
    fn hook_list_is_bounded() {
        let t0 = Instant::now();
        let mut w = StartWatch::default();
        for i in 0..100 {
            w.hook(&hook("hook_started", &format!("h{i}"), "X"), t0);
        }
        assert_eq!(w.hooks.len(), MAX_HOOKS);
    }

    #[test]
    fn human_durations() {
        assert_eq!(human(Duration::from_millis(850)), "850 ms");
        assert_eq!(human(Duration::from_secs(32)), "32 s");
        assert_eq!(human(Duration::from_secs(180)), "3 min");
        assert_eq!(human(Duration::from_secs(125)), "2 min 5 s");
    }
}
