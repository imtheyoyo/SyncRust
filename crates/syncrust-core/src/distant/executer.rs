//! Exécuteur générique entre deux emplacements (lot B, `docs/PLAN_v0.4.md`
//! §5), emprunté dès qu'un côté du profil est distant.
//!
//! Toutes les actions du plan dans les deux sens, versions (`$SRV$`) et purge,
//! vérification après copie, `max_erreurs`, arrêt sur une erreur fatale
//! (connexion perdue : abandon, code 3, état de base non enregistré),
//! restauration des mises de côté, reprise d'une exécution à l'autre. Respecte
//! la simulation : aucun appel d'écriture.
//!
//! Lot 0 : corps provisoire (abandon « non implémenté »).

use crate::distant::dates::TableDates;
use crate::distant::reprise::RegistreReprise;
use crate::emplacement::Emplacement;
use crate::executer::Rapport;
use crate::journal::Journal;
use crate::plan::Plan;
use crate::profil::Profil;

/// Suivi d'une exécution distante, chargé et enregistré par le moteur : table
/// des dates et registre de reprise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuiviDistant {
    pub dates: TableDates,
    pub reprise: RegistreReprise,
}

/// Exécute `plan` entre `gauche` et `droite`.
pub fn executer_entre_emplacements(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    gauche: &mut dyn Emplacement,
    droite: &mut dyn Emplacement,
    suivi: &mut SuiviDistant,
) -> Rapport {
    let _ = (p, suivi);
    let msg = format!(
        "exécution entre {} et {} : non implémentée (lot B), {} action(s) non exécutée(s)",
        gauche.description(),
        droite.description(),
        plan.actions.len()
    );
    j.erreur(&msg);
    Rapport {
        simulation,
        abandon: Some(msg),
        ..Rapport::default()
    }
}
