//! Watchdog du signal « prêt » (J14, étape 2), sans Tauri : un numéro de
//! génération par armement, de sorte qu'un minuteur périmé (réarmé,
//! désarmé par `ready`) ne déclenche rien. `ready` et `expire` passent par
//! le même verrou : à l'échéance, un seul des deux l'emporte.
//!
//! Verdict (correctif du 2026-12-10) : chaque armement a un numéro
//! ([`Watchdog::arm`]) dont l'issue se lit par [`Watchdog::verdict`]. Elle
//! est fixée sous le verrou, par `ready` (prêt) ou `expire` (échec) : ne
//! plus rien attendre ne veut pas dire « prêt » (le retour arrière qui suit
//! une échéance change la version active un peu plus tard).
//!
//! Prolongation : un minuteur a son propre numéro de génération, distinct
//! du numéro d'armement ; [`Watchdog::extend`] périme le minuteur en cours
//! (une seule fois par armement) sans changer l'armement attendu.

use std::sync::Mutex;
use std::time::Duration;

/// Contexte de l'armement, qui fixe la sanction d'un dépassement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Après une bascule (`activate`, retour arrière) : version fautive
    /// dès le premier dépassement.
    Switch,
    /// Au démarrage de l'app : fautive au deuxième échec consécutif ; au
    /// premier, interface embarquée pour cette exécution seulement.
    Startup,
}

/// Issue d'un armement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Ni « prêt » ni échéance encore.
    Pending,
    /// « Prêt » reçu à temps.
    Ready,
    /// Échéance sans « prêt », ou armement remplacé (bascule, désarmement)
    /// avant tout « prêt ».
    Failed,
}

/// Armements « prêts » retenus pour [`Watchdog::verdict`].
const READY_KEPT: usize = 16;

#[derive(Debug, Default)]
struct Armed {
    /// Génération du minuteur en cours (change à chaque armement,
    /// prolongation, « prêt », échéance, désarmement).
    generation: u64,
    /// Numéro de l'armement en cours (attendu ou non).
    arm_id: u64,
    /// Armement en cours déjà prolongé.
    extended: bool,
    /// Hash attendu et contexte (`None` : rien d'attendu).
    expected: Option<(String, Mode)>,
    /// Derniers armements conclus par un « prêt ».
    ready: Vec<u64>,
}

/// État du watchdog.
#[derive(Debug, Default)]
pub struct Watchdog {
    state: Mutex<Armed>,
}

impl Watchdog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attend `hash` ; remplace l'armement précédent. Renvoie le jeton à
    /// passer à [`Watchdog::expire`], qui est aussi le numéro de
    /// l'armement pour [`Watchdog::verdict`].
    pub fn arm(&self, hash: &str, mode: Mode) -> u64 {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.generation += 1;
        s.arm_id = s.generation;
        s.extended = false;
        s.expected = Some((hash.to_string(), mode));
        s.generation
    }

    /// Prolonge l'armement en cours, une seule fois : le minuteur en cours
    /// est périmé, le nouveau jeton (à passer à [`Watchdog::expire`]) est
    /// renvoyé, l'armement attendu ne change pas. `None` : rien d'attendu,
    /// déjà prolongé, ou armement de démarrage (son délai de 15 s couvre
    /// déjà le rattachement ; il reste tel quel).
    pub fn extend(&self) -> Option<(u64, String, Mode)> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.extended {
            return None;
        }
        let (hash, mode) = s.expected.clone()?;
        if mode != Mode::Switch {
            return None;
        }
        s.extended = true;
        s.generation += 1;
        Some((s.generation, hash, mode))
    }

    /// Issue de l'armement `arm_id`.
    pub fn verdict(&self, arm_id: u64) -> Verdict {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.ready.contains(&arm_id) {
            Verdict::Ready
        } else if s.arm_id == arm_id && s.expected.is_some() {
            Verdict::Pending
        } else {
            Verdict::Failed
        }
    }

    /// N'attend plus rien (les minuteurs en cours deviennent périmés).
    pub fn disarm(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.generation += 1;
        s.expected = None;
    }

    /// Hash attendu et contexte, s'il y en a un.
    pub fn expected(&self) -> Option<(String, Mode)> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expected
            .clone()
    }

    /// Signal « prêt » de l'interface `hash` (`None` : embarquée). Désarme
    /// et renvoie le contexte si c'est le hash attendu ; sinon ne change
    /// rien.
    pub fn ready(&self, hash: Option<&str>) -> Option<Mode> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match (&s.expected, hash) {
            (Some((want, mode)), Some(got)) if want == got => {
                let mode = *mode;
                s.generation += 1;
                s.expected = None;
                let id = s.arm_id;
                if s.ready.len() >= READY_KEPT {
                    s.ready.remove(0);
                }
                s.ready.push(id);
                Some(mode)
            }
            _ => None,
        }
    }

    /// Délai écoulé pour l'armement `token` : renvoie le hash attendu et
    /// le contexte (et désarme) si cet armement est toujours en cours.
    pub fn expire(&self, token: u64) -> Option<(String, Mode)> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.generation != token {
            return None;
        }
        s.generation += 1;
        s.expected.take()
    }
}

/// Lance `f` après `timeout` sur un fil à part.
pub fn after(timeout: Duration, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name("ui-watchdog".into())
        .spawn(move || {
            std::thread::sleep(timeout);
            f();
        })
        .expect("fil du watchdog d'interface");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Incident du 2026-12-10 : entre l'échéance (`expire`) et le retour
    /// arrière, plus rien n'est attendu alors que la version active n'a pas
    /// encore changé ; l'ancienne attente de la bascule y lisait « prêt ».
    #[test]
    fn echeance_donne_echec_meme_avant_le_retour_arriere() {
        let w = Watchdog::new();
        let id = w.arm("fcd21c5", Mode::Switch);
        assert_eq!(w.verdict(id), Verdict::Pending);
        assert!(w.expire(id).is_some());
        assert_eq!(w.expected(), None, "plus rien d'attendu");
        assert_eq!(w.verdict(id), Verdict::Failed);
        // Le retour arrière réarme pour la précédente : toujours un échec.
        let prev = w.arm("4c3597e", Mode::Switch);
        assert!(w.ready(Some("4c3597e")).is_some());
        assert_eq!(w.verdict(id), Verdict::Failed);
        assert_eq!(w.verdict(prev), Verdict::Ready);
    }

    #[test]
    fn pret_puis_echeance_perimee() {
        let w = Watchdog::new();
        let id = w.arm("abc1234", Mode::Switch);
        assert_eq!(w.ready(Some("abc1234")), Some(Mode::Switch));
        assert_eq!(w.expire(id), None);
        assert_eq!(w.verdict(id), Verdict::Ready);
        // Remplacé avant tout « prêt » : échec.
        let a = w.arm("abc1234", Mode::Switch);
        let _b = w.arm("def2345", Mode::Switch);
        assert_eq!(w.verdict(a), Verdict::Failed);
    }

    #[test]
    fn prolongation_unique_garde_l_armement() {
        let w = Watchdog::new();
        let id = w.arm("abc1234", Mode::Switch);
        let (t2, hash, mode) = w.extend().expect("prolongé");
        assert_eq!((hash.as_str(), mode), ("abc1234", Mode::Switch));
        assert!(w.extend().is_none(), "une seule prolongation");
        // Le premier minuteur est périmé, le second fait foi.
        assert_eq!(w.expire(id), None);
        assert_eq!(w.verdict(id), Verdict::Pending);
        assert!(w.expire(t2).is_some());
        assert_eq!(w.verdict(id), Verdict::Failed);
        // Rien d'attendu : pas de prolongation.
        assert!(w.extend().is_none());
        w.disarm();
        assert!(w.extend().is_none());
    }

    /// Démarrage : le délai de 15 s n'est pas prolongé.
    #[test]
    fn pas_de_prolongation_au_demarrage() {
        let w = Watchdog::new();
        let id = w.arm("abc1234", Mode::Startup);
        assert!(w.extend().is_none());
        assert!(w.expire(id).is_some(), "le minuteur d'origine fait foi");
    }
}
