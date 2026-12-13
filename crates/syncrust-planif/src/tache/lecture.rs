//! Relecture et diagnostic d'une tâche, purs (`PLAN_v0.5.md` §5.2).
//!
//! Lot C : le lot 0 ne fige que la signature.

use super::{CibleAction, Diagnostic, TacheLue};
use syncrust_core::{Erreur, Profil, Result};

/// Diagnostic d'une tâche relue : `profil` est le profil désigné par son
/// `<Data>` (absent : `None`), `cible` l'action attendue. La comparaison porte
/// sur des champs normalisés, jamais sur le texte XML brut.
///
/// Écart au plan §9 (qui rendait `Diagnostic`) : `Result`, pour un XML
/// illisible et pour le corps livré au lot C.
pub fn diagnostiquer(
    t: &TacheLue,
    profil: Option<&Profil>,
    cible: &CibleAction,
) -> Result<Diagnostic> {
    let _ = (t, profil, cible);
    Err(Erreur::NonImplemente(
        "diagnostic des tâches (lot C)".into(),
    ))
}
