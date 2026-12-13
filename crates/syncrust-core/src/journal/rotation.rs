//! Rotation des journaux d'un profil (`docs/PLAN_v0.5.md` §4.4) : N journaux,
//! D jours distincts, motif de nom exact, jamais le journal en cours, jamais à
//! travers un lien.
//!
//! Lot A : le lot 0 ne fige que la signature.

use crate::erreur::{Erreur, Result};
use std::path::{Path, PathBuf};

/// Applique la rotation dans `dossier` aux journaux de base `base`
/// (`<base>_AAAAMMJJ-HHMMSS[_n].{jsonl,html,log}`), en gardant au plus
/// `garder_nombre` exécutions (0 = illimité) et celles des `garder_jours`
/// derniers jours distincts (0 = illimité). Le groupe `en_cours` (nom de base
/// sans extension) n'est jamais supprimé. Renvoie les fichiers supprimés et
/// les avertissements (suppressions impossibles).
pub fn appliquer(
    dossier: &Path,
    base: &str,
    garder_nombre: u32,
    garder_jours: u32,
    en_cours: Option<&str>,
) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let _ = (dossier, base, garder_nombre, garder_jours, en_cours);
    Err(Erreur::NonImplemente(
        "rotation des journaux (lot A)".into(),
    ))
}
