//! Occurrences d'une planification entre deux instants, en heure locale
//! (`PLAN_v0.5.md` §5.3) : heure inexistante (passage à l'heure d'été)
//! décalée de +1 h, heure ambiguë (retour à l'heure d'hiver) : première
//! occurrence seulement.
//!
//! Lot C : le lot 0 ne fige que la signature.

use chrono::{DateTime, Local};
use syncrust_core::{Erreur, Planification, Result};

/// Occurrences de `p` dans `[depuis, jusqu_a]`, triées.
///
/// Écart au plan §9 (qui rendait `Vec`) : `Result`, car une planification
/// sans `debut` (ouverture de session) n'a pas d'occurrences calculables.
pub fn occurrences(
    p: &Planification,
    depuis: DateTime<Local>,
    jusqu_a: DateTime<Local>,
) -> Result<Vec<DateTime<Local>>> {
    let _ = (p, depuis, jusqu_a);
    Err(Erreur::NonImplemente("calendrier (lot C)".into()))
}
