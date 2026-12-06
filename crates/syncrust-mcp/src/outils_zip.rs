//! Outils MCP du lot D : archives ZIP.
//!
//! `syncrust_lister_zip {chemin, mot_de_passe_secret?, verifier?}` liste le
//! répertoire central d'une archive du dossier racine (noms, tailles, dates,
//! chiffrement) et son marqueur SyncRust. Avec `verifier`, chaque entrée est
//! relue : décompressée, déchiffrée (CRC et authentification contrôlés).
//!
//! Le mot de passe est désigné par le NOM d'un secret du coffre du serveur
//! (`mot_de_passe_secret`), jamais fourni en clair ni renvoyé ; sans nom, les
//! secrets du coffre sont essayés. Un mot de passe faux donne une erreur claire.

use crate::outils::{resoudre, texte, Config};
use crate::outils_secrets::coffre_mcp;
use serde_json::{json, Value};
use std::path::Path;
use syncrust_core::compression::{lire_marqueur, lister_archive};

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    vec![json!({
        "name": "syncrust_lister_zip",
        "description": "Liste les entrées d'une archive ZIP du dossier racine (nom, dossier, taille, taille compressée, date, chiffrée) et son marqueur SyncRust. Avec `verifier`, relit et déchiffre chaque entrée (mot de passe : nom d'un secret du coffre, `mot_de_passe_secret`).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "chemin": {"type": "string", "description": "Archive .zip dans la racine."},
                "mot_de_passe_secret": {"type": "string", "description": "Nom d'un secret du coffre qui contient le mot de passe de l'archive."},
                "verifier": {"type": "boolean", "description": "Relit et déchiffre chaque entrée (faux par défaut)."}
            },
            "required": ["chemin"]
        }
    })]
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    let _ = cfg;
    match nom {
        "syncrust_lister_zip" => Some(lister_zip(args, racine)),
        _ => None,
    }
}

fn lister_zip(args: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = resoudre(racine, texte(args, "chemin")?)?;
    let verifier = args
        .get("verifier")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let coffre = coffre_mcp(racine);
    let mdp = match args.get("mot_de_passe_secret").and_then(Value::as_str) {
        Some(nom) => {
            let coffre = coffre
                .as_ref()
                .ok_or_else(|| "aucun coffre de secrets disponible sur ce serveur".to_string())?;
            // L'erreur de `lire` ne contient jamais de valeur.
            let secret = coffre.lire(nom).map_err(|e| e.to_string())?;
            Some(secret.mot_de_passe().to_string())
        }
        None => None,
    };
    let marqueur = lire_marqueur(&chemin).map_err(|e| e.to_string())?;
    let entrees = lister_archive(&chemin, coffre.as_deref(), mdp.as_deref(), verifier)
        .map_err(|e| e.to_string())?;
    let liste: Vec<Value> = entrees
        .iter()
        .map(|e| {
            json!({
                "nom": e.nom,
                "dossier": e.est_dossier,
                "taille": e.taille,
                "taille_compressee": e.taille_compressee,
                "mtime": e.mtime,
                "chiffree": e.chiffree,
            })
        })
        .collect();
    Ok(json!({
        "chemin": chemin.to_string_lossy(),
        "marqueur": marqueur,
        "nb_entrees": liste.len(),
        "verifie": verifier,
        "entrees": liste,
    }))
}
