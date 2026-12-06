//! Outils MCP du lot C : coffre de secrets.
//!
//! Lot 0 : liste vide, aucun outil. Le lot C y ajoute `syncrust_secret_definir`,
//! `syncrust_secret_lister` et `syncrust_secret_supprimer`, avec les règles de
//! confinement du plan v0.3 §3.2 : le coffre du serveur est TOUJOURS dans
//! `<racine>\data\secrets\` (mode fichier-clé), jamais à côté de l'exécutable ;
//! les outils sont en écriture seule : aucune valeur n'est jamais renvoyée, et
//! aucun mot de passe n'apparaît dans une sortie.

use crate::outils::Config;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use syncrust_core::Coffre;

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

/// Coffre transmis au moteur pour les exécutions et plans du serveur. Lot 0 :
/// aucun coffre. Le lot C ouvre `<racine>\data\secrets\` en mode fichier-clé.
pub fn coffre_mcp(racine: &Path) -> Option<Arc<Coffre>> {
    let _ = racine;
    None
}
