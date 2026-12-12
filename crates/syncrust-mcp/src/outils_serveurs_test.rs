//! Outils MCP des serveurs de test (lot E) : `syncrust_serveurs_test_demarrer`,
//! `_etat`, `_arreter`, `_configurer`, `_regenerer` (option `--serveurs-test`).
//! Les serveurs démarrés inscrivent leurs URL exactes dans
//! `Config::serveurs_actifs` : ce sont les seules URL locales autorisées.
//!
//! Lot 0 : aucun outil (réservé).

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
