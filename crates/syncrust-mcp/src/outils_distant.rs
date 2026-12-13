//! Outils MCP des emplacements distants (lot F) : `syncrust_hotes_lister` et
//! `syncrust_hote_oublier` (fichier `data/hotes_connus` de la racine de test).
//!
//! Les clés d'hôte se mémorisent à la première exécution réelle d'un profil
//! SFTP (jamais en simulation ni en plan) ; ces deux outils servent à les
//! inspecter et à oublier celle du serveur SFTP de test démarré (recette) :
//! tout autre hôte est refusé, pour qu'un agent ne contourne pas la confiance
//! au premier contact.

use crate::outils::{resoudre, texte, Config};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use syncrust_core::distant::hotes_connus::HotesConnus;

/// Outils de ce module.
pub fn liste() -> Vec<Value> {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    vec![
        o(
            "syncrust_hotes_lister",
            "Liste les hôtes SFTP connus (fichier data/hotes_connus de la racine de test) : hote ([hote]:port), \
             algorithme, empreinte (SHA256:…) et date de mémorisation. Lecture seule.",
            json!({}),
            json!([]),
        ),
        o(
            "syncrust_hote_oublier",
            "Oublie la clé d'hôte du serveur SFTP de test démarré (forme [127.0.0.1]:port, telle que listée) : \
             la clé sera de nouveau mémorisée au prochain premier contact en exécution réelle. Tout autre \
             hôte est refusé (un agent ne doit pas contourner la vérification des clés d'hôte ; pour un vrai \
             serveur : syncrust hote oublier en ligne de commande). Renvoie oublie = false si l'hôte n'était \
             pas connu.",
            json!({"hote":{"type":"string","description":"Clé de l'hôte telle que listée : [hote]:port"}}),
            json!(["hote"]),
        ),
    ]
}

/// Dossier des données de la racine de test (celui qu'utilisent les profils).
fn donnees(racine: &Path) -> Result<PathBuf, String> {
    resoudre(racine, "data")
}

/// Appelle un outil de ce module ; `None` s'il n'en fait pas partie.
pub fn appeler(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Option<Result<Value, String>> {
    let _ = cfg;
    match nom {
        "syncrust_hotes_lister" => Some(lister(racine)),
        "syncrust_hote_oublier" => Some(oublier(a, racine)),
        _ => None,
    }
}

fn lister(racine: &Path) -> Result<Value, String> {
    let h = HotesConnus::charger(&donnees(racine)?).map_err(|e| e.to_string())?;
    let hotes: Vec<Value> = h
        .hotes()
        .map(|x| {
            json!({"hote":x.hote,"algorithme":x.algorithme,"empreinte":x.empreinte,"date":x.date})
        })
        .collect();
    Ok(json!({"hotes":hotes,"avertissements":h.avertissements}))
}

fn oublier(a: &Value, racine: &Path) -> Result<Value, String> {
    let hote = texte(a, "hote")?;
    // Seul l'hôte des serveurs de test actifs : oublier la clé d'un vrai
    // serveur contournerait la confiance au premier contact.
    match crate::outils_serveurs_test::hote_sftp_actif() {
        Some(actif) if actif == hote => {}
        Some(actif) => {
            return Err(format!(
                "syncrust_hote_oublier : seul l'hôte du serveur SFTP de test démarré ({actif}) peut \
                 être oublié ; pour un autre hôte, utilisez « syncrust hote oublier » en ligne de \
                 commande"
            ))
        }
        None => {
            return Err(
                "syncrust_hote_oublier : aucun serveur SFTP de test démarré (seul son hôte peut être \
                 oublié) ; pour un autre hôte, utilisez « syncrust hote oublier » en ligne de commande"
                    .to_string(),
            )
        }
    }
    let dossier = donnees(racine)?;
    let mut h = HotesConnus::charger(&dossier).map_err(|e| e.to_string())?;
    let oublie = h.oublier(hote);
    if oublie {
        h.enregistrer(&dossier).map_err(|e| e.to_string())?;
    }
    Ok(json!({"hote":hote,"oublie":oublie}))
}
