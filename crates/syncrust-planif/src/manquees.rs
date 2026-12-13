//! Exécutions planifiées manquées (`PLAN_v0.5.md` §5.3, P11).
//!
//! Une occurrence `t` est manquée si :
//! - `t` est strictement postérieure à l'enregistrement de la tâche ;
//! - `t + 12 min < maintenant` (délai de grâce) ;
//! - aucune exécution **réelle** (hors simulation) n'a commencé dans
//!   `[t − 1 min, t + 12 min]`.
//!
//! SyncRust signale les exécutions manquées ; le rattrapage est confié au
//! Planificateur (`StartWhenAvailable`). Une planification désactivée
//! (`actif = false`) n'a aucune exécution manquée.

use crate::calendrier::occurrences_tz;
use chrono::{DateTime, Duration, Local, TimeZone};
use syncrust_core::historique::EntreeHistorique;
use syncrust_core::{Planification, Result};

/// Délai de grâce après une occurrence.
pub const GRACE: Duration = Duration::minutes(12);

/// Avance tolérée d'un début d'exécution sur l'occurrence.
pub const AVANCE: Duration = Duration::minutes(1);

/// Occurrences manquées de `p` entre `enregistree` et `maintenant`, d'après
/// l'historique `h`. Écart au plan §9 : `Result` (voir
/// [`crate::calendrier::occurrences`]).
pub fn manquees(
    p: &Planification,
    h: &[EntreeHistorique],
    enregistree: DateTime<Local>,
    maintenant: DateTime<Local>,
) -> Result<Vec<DateTime<Local>>> {
    manquees_tz(p, h, &enregistree, &maintenant)
}

/// Comme [`manquees`], dans un fuseau quelconque.
pub fn manquees_tz<Tz: TimeZone>(
    p: &Planification,
    h: &[EntreeHistorique],
    enregistree: &DateTime<Tz>,
    maintenant: &DateTime<Tz>,
) -> Result<Vec<DateTime<Tz>>> {
    if !p.actif {
        return Ok(Vec::new());
    }
    // Strictement plus de 12 min : la borne haute est exclue ci-dessous.
    let limite = maintenant.clone() - GRACE;
    if limite <= *enregistree {
        return Ok(Vec::new());
    }
    let debuts: Vec<i64> = h
        .iter()
        .filter(|e| !e.simulation)
        .map(|e| e.debut.timestamp_millis())
        .collect();
    Ok(occurrences_tz(p, enregistree, &limite)?
        .into_iter()
        .filter(|t| t > enregistree && *t < limite)
        .filter(|t| {
            let a = (t.clone() - AVANCE).timestamp_millis();
            let b = (t.clone() + GRACE).timestamp_millis();
            !debuts.iter().any(|d| *d >= a && *d <= b)
        })
        .collect())
}
