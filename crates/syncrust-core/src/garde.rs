//! Garde-fou contre les suppressions massives.

use crate::plan::Plan;
use std::fmt;

/// Abandon décidé par le garde-fou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Abandon {
    pub suppressions: usize,
    pub total: usize,
    pub pct: u32,
}

impl fmt::Display for Abandon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Trop de fichiers seront supprimés ({} sur {}, seuil {} %) : exécution abandonnée, rien n'a été supprimé",
            self.suppressions, self.total, self.pct
        )
    }
}

impl std::error::Error for Abandon {}

/// Vérifie le plan. `nb_total` est le nombre d'éléments concernés par les
/// suppressions ; `pct` le seuil (0 = désactivé). Avec 100 %, on n'abandonne
/// que si tous les éléments concernés seraient supprimés ; en dessous, dès
/// que les suppressions dépassent `pct` % du total.
pub fn verifier(plan: &Plan, nb_total: usize, pct: u32) -> Result<(), Abandon> {
    let suppressions = plan.nb_suppressions();
    if pct == 0 || suppressions == 0 || nb_total == 0 {
        return Ok(());
    }
    let depasse = if pct >= 100 {
        suppressions >= nb_total
    } else {
        suppressions * 100 > nb_total * pct as usize
    };
    if depasse {
        Err(Abandon {
            suppressions,
            total: nb_total,
            pct,
        })
    } else {
        Ok(())
    }
}

/// Alias accentué de [`verifier`].
pub fn vérifier(plan: &Plan, nb_total: usize, pct: u32) -> Result<(), Abandon> {
    verifier(plan, nb_total, pct)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Action;

    fn plan(n: usize) -> Plan {
        Plan {
            actions: (0..n)
                .map(|i| Action::SupprimerDroite(format!("f{i}")))
                .collect(),
            ..Plan::default()
        }
    }

    #[test]
    fn tout_supprimer_abandonne_a_100() {
        let e = verifier(&plan(4), 4, 100).unwrap_err();
        assert!(e.to_string().contains("Trop de fichiers seront supprimés"));
        assert!(verifier(&plan(3), 4, 100).is_ok());
    }

    #[test]
    fn seuil_en_pourcentage() {
        assert!(verifier(&plan(5), 10, 50).is_ok());
        assert!(verifier(&plan(6), 10, 50).is_err());
    }

    #[test]
    fn desactive_a_zero() {
        assert!(verifier(&plan(4), 4, 0).is_ok());
    }

    #[test]
    fn rien_a_supprimer() {
        assert!(verifier(&plan(0), 0, 100).is_ok());
    }
}
