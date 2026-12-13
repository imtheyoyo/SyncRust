//! Outils MCP de la v0.5, lot D (notifications : essai, destinations limitées aux récepteurs de test).
//!
//! Le lot 0 branche ce module dans `outils.rs` sans outil.

use crate::outils::Config;
use serde_json::Value;
use std::path::Path;

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    Vec::new()
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    let _ = (nom, args, racine, cfg);
    None
}
