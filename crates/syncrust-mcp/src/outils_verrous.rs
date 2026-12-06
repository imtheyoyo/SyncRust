//! Outils MCP du lot B : fichiers verrouillés.
//!
//! Lot 0 : liste vide, aucun outil. Le lot B y ajoute, avec les règles de
//! confinement du plan v0.3 §3.2 :
//!
//! - `syncrust_verrouiller {chemin, secondes, mode: exclusif|lecture_partagee}` :
//!   chemin dans la racine, au plus 300 s, au plus 16 verrous à la fois, tous
//!   libérés à l'arrêt du serveur (un thread garde `share_mode(0)`).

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
