//! Génération du XML de tâche (schéma 1.3), pure (`PLAN_v0.5.md` §5.2).
//!
//! Lot C : le lot 0 ne fige que la signature.

use super::CibleAction;
use std::path::Path;
use syncrust_core::{Erreur, Profil, Result};

/// XML de la tâche du profil `p` (`[planification]` exigée) : déclencheurs,
/// principal (`utilisateur_sid`), réglages, action (`cible`) et `<Data>`.
/// Toutes les valeurs sont échappées.
pub fn generer_xml(
    p: &Profil,
    chemin_profil: &Path,
    cible: &CibleAction,
    utilisateur_sid: &str,
) -> Result<String> {
    let _ = (p, chemin_profil, cible, utilisateur_sid);
    Err(Erreur::NonImplemente("XML des tâches (lot C)".into()))
}
