//! Outils MCP des emplacements distants (lot F) : `syncrust_hotes_lister`,
//! `syncrust_hote_oublier`. Lot 0 : aucun outil (réservé).

use crate::outils::Config;
use serde_json::Value;
use std::path::Path;

/// Outils de ce module (lot 0 : aucun).
pub fn liste() -> Vec<Value> {
    Vec::new()
}

/// Appelle un outil de ce module ; `None` s'il n'en fait pas partie.
pub fn appeler(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Option<Result<Value, String>> {
    let _ = (nom, a, racine, cfg);
    None
}
