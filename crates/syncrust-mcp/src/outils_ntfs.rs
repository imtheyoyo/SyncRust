//! Outils MCP du lot A : liens et sécurité NTFS.
//!
//! Lot 0 : liste vide, aucun outil. Le lot A y ajoute, avec les règles de
//! confinement du plan v0.3 §3.2 :
//!
//! - `syncrust_creer_lien` : le chemin du lien ET sa cible (relative, résolue
//!   depuis le parent) restent dans la racine ; pour un lien physique, le
//!   fichier existant aussi ;
//! - `syncrust_lire_securite` : chemin dans la racine ; les SID sont remplacés
//!   par des alias (`UTILISATEUR_COURANT`, noms des SID connus) pour qu'aucun
//!   rapport n'expose un SID ni un nom d'utilisateur ;
//! - `syncrust_definir_securite` : DACL seule, dans la racine ; ajoute TOUJOURS
//!   un contrôle total explicite pour l'utilisateur courant (impossible de
//!   s'enfermer dehors) ;
//! - `syncrust_definir_attributs` ; `syncrust_lister` enrichi de `lien` et `attributs`.
//!
//! Les chemins se résolvent avec `outils::resoudre` (ou `resoudre_sans_suivre`
//! pour désigner un lien lui-même).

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
