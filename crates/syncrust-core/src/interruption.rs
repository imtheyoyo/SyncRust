//! Échéance (`duree_max`) et annulation d'une exécution (v0.5, lot B,
//! `docs/PLAN_v0.5.md` §5.7).
//!
//! Une [`Interruption`] regroupe l'instant limite et le drapeau d'annulation
//! d'[`OptionsLancement`]. Elle est contrôlée :
//!
//! - **entre deux actions** par les exécuteurs (disque, archive, emplacements),
//!   jamais au milieu d'un fichier : une copie commencée se termine
//!   (temporaire puis renommage) ;
//! - **entre deux dossiers** par les scans (disque et distant). Le scan ne
//!   reçoit pas l'interruption en paramètre : le moteur l'active pour le fil
//!   courant le temps du scan ([`Interruption::activer`]), et le parcours
//!   appelle [`verifier_scan`]. Les scans sont faits sur le fil de l'appelant.
//!
//! Un abandon donne le code 3 et laisse les actions restantes non exécutées ;
//! l'état de base n'enregistre que les actions réussies (comme `max_erreurs`,
//! voir [`crate::etat::EtatEnCours`]).

use crate::erreur::{Erreur, Result};
use crate::journal::Journal;
use crate::session::OptionsLancement;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Message d'abandon d'une exécution annulée.
pub const MESSAGE_ANNULEE: &str = "exécution annulée";
/// Message d'abandon d'une exécution qui a dépassé sa durée maximale.
pub const MESSAGE_DUREE: &str = "durée maximale dépassée";

/// Échéance et drapeau d'annulation d'une exécution. Sans l'un ni l'autre
/// ([`Interruption::aucune`]), [`Interruption::verifier`] ne renvoie jamais
/// rien : comportement v0.4.
#[derive(Debug, Clone, Default)]
pub struct Interruption {
    echeance: Option<Instant>,
    annulation: Option<Arc<AtomicBool>>,
}

impl Interruption {
    /// Aucune échéance, aucune annulation.
    pub fn aucune() -> Self {
        Interruption::default()
    }

    /// Échéance et annulation fournies.
    pub fn nouvelle(echeance: Option<Instant>, annulation: Option<Arc<AtomicBool>>) -> Self {
        Interruption {
            echeance,
            annulation,
        }
    }

    /// Celles des options de lancement.
    pub fn depuis_options(o: &OptionsLancement) -> Self {
        Interruption::nouvelle(o.echeance, o.annulation.clone())
    }

    /// Ni échéance, ni annulation.
    pub fn est_inactive(&self) -> bool {
        self.echeance.is_none() && self.annulation.is_none()
    }

    /// Message d'abandon si l'exécution doit s'arrêter maintenant.
    /// L'annulation l'emporte sur l'échéance.
    pub fn verifier(&self) -> Option<String> {
        if self
            .annulation
            .as_ref()
            .is_some_and(|a| a.load(Ordering::SeqCst))
        {
            return Some(MESSAGE_ANNULEE.into());
        }
        if self.echeance.is_some_and(|e| Instant::now() >= e) {
            return Some(MESSAGE_DUREE.into());
        }
        None
    }

    /// Active cette interruption pour les scans du fil courant, jusqu'à la
    /// destruction de la garde renvoyée (l'interruption précédente est alors
    /// rétablie). Une interruption inactive ne change rien.
    pub fn activer(&self) -> PorteeScan {
        let precedente = SCAN_COURANT.with(|c| {
            if self.est_inactive() {
                c.borrow().clone()
            } else {
                c.replace(Some(self.clone()))
            }
        });
        PorteeScan { precedente }
    }
}

thread_local! {
    /// Interruption contrôlée par les scans du fil courant.
    static SCAN_COURANT: RefCell<Option<Interruption>> = const { RefCell::new(None) };
}

/// Garde de [`Interruption::activer`] : rétablit l'interruption précédente.
#[must_use = "l'interruption n'est active que tant que la garde vit"]
pub struct PorteeScan {
    precedente: Option<Interruption>,
}

impl Drop for PorteeScan {
    fn drop(&mut self) {
        let precedente = self.precedente.take();
        SCAN_COURANT.with(|c| *c.borrow_mut() = precedente);
    }
}

/// Contrôle d'un scan, entre deux dossiers : `Err(Erreur::Interrompue)` si
/// l'interruption active sur ce fil demande l'arrêt.
pub fn verifier_scan() -> Result<()> {
    let message = SCAN_COURANT.with(|c| c.borrow().as_ref().and_then(Interruption::verifier));
    match message {
        Some(m) => Err(Erreur::Interrompue(m)),
        None => Ok(()),
    }
}

/// Contrôle d'un exécuteur avant une action : si l'exécution doit
/// s'arrêter, écrit l'abandon et le nombre d'actions restantes au journal et
/// renvoie le message d'abandon (à mettre dans `Rapport::abandon`).
pub(crate) fn controler_action(
    i: &Interruption,
    journal: &mut Journal,
    restantes: usize,
) -> Option<String> {
    let msg = i.verifier()?;
    journal.erreur(&msg);
    journal.info(&format!("{restantes} action(s) non exécutée(s)"));
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn aucune_ne_demande_jamais_l_arret() {
        assert!(Interruption::aucune().verifier().is_none());
        assert!(Interruption::aucune().est_inactive());
    }

    #[test]
    fn echeance_passee_et_future() {
        let passee = Instant::now() - Duration::from_millis(1);
        let future = Instant::now() + Duration::from_secs(3600);
        assert_eq!(
            Interruption::nouvelle(Some(passee), None)
                .verifier()
                .as_deref(),
            Some(MESSAGE_DUREE)
        );
        assert!(Interruption::nouvelle(Some(future), None)
            .verifier()
            .is_none());
    }

    #[test]
    fn annulation_l_emporte_sur_l_echeance() {
        let drapeau = Arc::new(AtomicBool::new(false));
        let passee = Instant::now() - Duration::from_millis(1);
        let i = Interruption::nouvelle(None, Some(drapeau.clone()));
        assert!(i.verifier().is_none());
        drapeau.store(true, Ordering::SeqCst);
        assert_eq!(i.verifier().as_deref(), Some(MESSAGE_ANNULEE));
        let j = Interruption::nouvelle(Some(passee), Some(drapeau));
        assert_eq!(j.verifier().as_deref(), Some(MESSAGE_ANNULEE));
    }

    #[test]
    fn portee_du_scan_retablie_a_la_destruction() {
        assert!(verifier_scan().is_ok());
        let drapeau = Arc::new(AtomicBool::new(true));
        let i = Interruption::nouvelle(None, Some(drapeau));
        {
            let _g = i.activer();
            assert!(matches!(verifier_scan(), Err(Erreur::Interrompue(_))));
            {
                // Une interruption inactive garde celle du dessus.
                let _h = Interruption::aucune().activer();
                assert!(verifier_scan().is_err());
            }
            assert!(verifier_scan().is_err());
        }
        assert!(verifier_scan().is_ok());
        // Autre fil : rien d'actif.
        let _g = i.activer();
        std::thread::spawn(|| assert!(verifier_scan().is_ok()))
            .join()
            .unwrap();
    }
}
