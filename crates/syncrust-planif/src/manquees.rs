//! Exécutions planifiées manquées (`PLAN_v0.5.md` §5.3) : occurrence `t`
//! postérieure à l'enregistrement, `t + 12 min < maintenant`, et aucune
//! exécution réelle (hors simulation) commencée dans `[t − 1 min, t + 12 min]`.
//!
//! Lot C : le lot 0 ne fige que la signature.

use chrono::{DateTime, Duration, Local};
use syncrust_core::historique::EntreeHistorique;
use syncrust_core::{Erreur, Planification, Result};

/// Délai de grâce après une occurrence.
pub const GRACE: Duration = Duration::minutes(12);

/// Occurrences manquées de `p` entre `enregistree` et `maintenant`, d'après
/// l'historique `h`. Écart au plan §9 : `Result` (voir
/// [`crate::calendrier::occurrences`]).
pub fn manquees(
    p: &Planification,
    h: &[EntreeHistorique],
    enregistree: DateTime<Local>,
    maintenant: DateTime<Local>,
) -> Result<Vec<DateTime<Local>>> {
    let _ = (p, h, enregistree, maintenant);
    Err(Erreur::NonImplemente("exécutions manquées (lot C)".into()))
}
