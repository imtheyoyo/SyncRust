//! Rendu HTML autonome du journal (`docs/PLAN_v0.5.md` §4.3) : CSS en ligne,
//! aucun script ni ressource externe, CSP restrictive, tout texte échappé.
//!
//! Lot A : le lot 0 ne fige que la signature.

use super::schema::Evenement;
use crate::erreur::{Erreur, Result};

/// Page HTML autonome produite depuis les événements d'une exécution.
pub fn rendre(evenements: &[Evenement]) -> Result<String> {
    let _ = evenements;
    Err(Erreur::NonImplemente("journal HTML (lot A)".into()))
}
