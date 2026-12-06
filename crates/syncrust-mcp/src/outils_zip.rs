//! Outils MCP du lot D : archives ZIP.
//!
//! Lot 0 : liste vide, aucun outil. Le lot D y ajoute
//! `syncrust_lister_zip {chemin, mot_de_passe_secret?, verifier?}` : chemin dans
//! la racine ; le mot de passe est désigné par le NOM d'un secret du coffre du
//! serveur, jamais fourni en clair ni renvoyé.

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
