//! Outils MCP du lot C : coffre de secrets.
//!
//! Règles de confinement du plan v0.3 §3.2 : le coffre du serveur est TOUJOURS
//! dans `<racine>\data\secrets\` (protection par fichier-clé), jamais à côté de
//! l'exécutable : la recette ne touche jamais au coffre réel de l'utilisateur.
//! Le dossier est résolu avec `outils::resoudre` (un lien qui ferait sortir de la
//! racine est refusé). Les outils sont en écriture seule : aucune valeur n'est
//! jamais renvoyée (ni mot de passe, ni identifiant), seulement des noms.
//!
//! - `syncrust_secret_definir {nom, utilisateur?, mot_de_passe}` ;
//! - `syncrust_secret_lister {}` : les noms ;
//! - `syncrust_secret_supprimer {nom}`.

use crate::outils::{resoudre, texte, Config};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::{Coffre, Protection, Secret};

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    vec![
        o(
            "syncrust_secret_definir",
            "Crée ou remplace un secret (identifiant et mot de passe) dans le coffre de la racine de test \
             (<racine>/data/secrets, jamais le coffre réel de l'utilisateur). Ne renvoie jamais de valeur.",
            json!({"nom":{"type":"string","description":"Nom du secret, tel que cité dans le profil (reseau.*.identifiant, compression.mot_de_passe)."},
                   "utilisateur":{"type":"string","description":"Identifiant (vide pour un mot de passe d'archive)."},
                   "mot_de_passe":{"type":"string"}}),
            json!(["nom", "mot_de_passe"]),
        ),
        o(
            "syncrust_secret_lister",
            "Liste les NOMS des secrets du coffre de la racine de test (jamais leurs valeurs).",
            json!({}),
            json!([]),
        ),
        o(
            "syncrust_secret_supprimer",
            "Supprime un secret du coffre de la racine de test.",
            json!({"nom":{"type":"string"}}),
            json!(["nom"]),
        ),
    ]
}

/// Dossier du coffre du serveur : `<racine>/data/secrets`, confiné à la racine.
fn dossier_coffre(racine: &Path) -> Result<PathBuf, String> {
    resoudre(racine, "data/secrets")
}

/// Ouvre le coffre de la racine (fichier-clé). N'écrit rien à l'ouverture.
fn ouvrir(racine: &Path) -> Result<Coffre, String> {
    let dossier = dossier_coffre(racine)?;
    Coffre::ouvrir(&dossier, Protection::FichierCle).map_err(|e| e.to_string())
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    _cfg: &Config,
) -> Option<Result<Value, String>> {
    match nom {
        "syncrust_secret_definir" => Some(definir(args, racine)),
        "syncrust_secret_lister" => Some(lister(racine)),
        "syncrust_secret_supprimer" => Some(supprimer(args, racine)),
        _ => None,
    }
}

fn definir(a: &Value, racine: &Path) -> Result<Value, String> {
    let nom = texte(a, "nom")?;
    let mot_de_passe = texte(a, "mot_de_passe")?;
    if mot_de_passe.is_empty() {
        return Err("« mot_de_passe » ne peut pas être vide".into());
    }
    let utilisateur = a.get("utilisateur").and_then(Value::as_str).unwrap_or("");
    let mut coffre = ouvrir(racine)?;
    let remplace = coffre.lire(nom).is_ok();
    coffre
        .definir(nom, Secret::nouveau(utilisateur, mot_de_passe))
        .map_err(|e| e.to_string())?;
    Ok(json!({"nom": nom, "enregistre": true, "remplace": remplace}))
}

fn lister(racine: &Path) -> Result<Value, String> {
    let coffre = ouvrir(racine)?;
    Ok(json!({"noms": coffre.noms()}))
}

fn supprimer(a: &Value, racine: &Path) -> Result<Value, String> {
    let nom = texte(a, "nom")?;
    let mut coffre = ouvrir(racine)?;
    let supprime = coffre.supprimer(nom).map_err(|e| e.to_string())?;
    Ok(json!({"nom": nom, "supprime": supprime}))
}

/// Coffre transmis au moteur pour les exécutions et plans du serveur : celui de
/// `<racine>\data\secrets\` (fichier-clé), relu à chaque appel pour voir les
/// secrets définis entre-temps. Une erreur d'ouverture (coffre altéré, clé
/// absente, dossier qui sort de la racine) est renvoyée telle quelle : elle ne
/// se confond jamais avec « aucun coffre ». Le message ne reprend ni chemin
/// absolu ni détail du fichier, donc aucune valeur secrète.
pub fn coffre_mcp(racine: &Path) -> Result<Arc<Coffre>, String> {
    let dossier = dossier_coffre(racine)?;
    Coffre::ouvrir(&dossier, Protection::FichierCle)
        .map(Arc::new)
        .map_err(|_| {
            "le coffre de secrets de la racine de test (data/secrets) est illisible ou altéré ; \
             restaurez-le ou supprimez ce dossier pour repartir d'un coffre vide"
                .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn racine() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().canonicalize().unwrap();
        (t, r)
    }

    #[test]
    fn definir_lister_supprimer_sans_jamais_renvoyer_de_valeur() {
        let (_t, r) = racine();
        let cfg = Config::default();
        let v = appeler(
            "syncrust_secret_definir",
            &json!({"nom":"nas","utilisateur":"alice-test","mot_de_passe":"Pw-Unique-91"}),
            &r,
            &cfg,
        )
        .unwrap()
        .unwrap();
        assert_eq!(v["enregistre"], true);
        let l = appeler("syncrust_secret_lister", &json!({}), &r, &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(l["noms"], json!(["nas"]));
        for sortie in [v.to_string(), l.to_string()] {
            assert!(!sortie.contains("Pw-Unique-91") && !sortie.contains("alice-test"));
        }
        // Le coffre est dans <racine>/data/secrets.
        assert!(r.join("data/secrets/coffre.toml").exists());
        assert!(r.join("data/secrets/coffre.cle").exists());
        let c = coffre_mcp(&r).unwrap();
        assert_eq!(c.lire("nas").unwrap().mot_de_passe(), "Pw-Unique-91");
        let s = appeler("syncrust_secret_supprimer", &json!({"nom":"nas"}), &r, &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(s["supprime"], true);
        assert!(coffre_mcp(&r).unwrap().noms().is_empty());
    }

    #[test]
    fn coffre_altere_est_une_erreur_et_non_aucun_coffre() {
        let (_t, r) = racine();
        let cfg = Config::default();
        appeler(
            "syncrust_secret_definir",
            &json!({"nom":"nas","mot_de_passe":"Pw-Unique-91"}),
            &r,
            &cfg,
        )
        .unwrap()
        .unwrap();
        std::fs::write(r.join("data/secrets/coffre.toml"), "pas un coffre = [").unwrap();
        let e = coffre_mcp(&r).map(|_| ()).unwrap_err();
        assert!(e.contains("illisible ou altéré"), "{e}");
        let chemin = r.to_string_lossy();
        assert!(
            !e.contains(chemin.as_ref()) && !e.contains("Pw-Unique-91"),
            "{e}"
        );
        // Un coffre absent reste un coffre vide, pas une erreur.
        let (_t2, r2) = racine();
        assert!(coffre_mcp(&r2).unwrap().noms().is_empty());
    }

    #[test]
    fn parametres_refuses_sans_echo_des_valeurs() {
        let (_t, r) = racine();
        let cfg = Config::default();
        for args in [
            json!({"nom":"x"}),
            json!({"mot_de_passe":"y"}),
            json!({"nom":"x","mot_de_passe":""}),
            json!({"nom":" ","mot_de_passe":"Valeur-secrete"}),
        ] {
            let e = appeler("syncrust_secret_definir", &args, &r, &cfg)
                .unwrap()
                .unwrap_err();
            assert!(!e.contains("Valeur-secrete"), "{e}");
        }
        assert!(appeler("autre_outil", &json!({}), &r, &cfg).is_none());
        assert!(!r.join("data").exists(), "aucune écriture sur un refus");
    }

    #[cfg(unix)]
    #[test]
    fn un_lien_qui_sort_de_la_racine_est_refuse() {
        let (_t, r) = racine();
        let dehors = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(dehors.path(), r.join("data")).unwrap();
        let cfg = Config::default();
        let e = appeler(
            "syncrust_secret_definir",
            &json!({"nom":"x","mot_de_passe":"y"}),
            &r,
            &cfg,
        )
        .unwrap()
        .unwrap_err();
        assert!(e.contains("hors du dossier racine"), "{e}");
        assert!(std::fs::read_dir(dehors.path()).unwrap().next().is_none());
        assert!(coffre_mcp(&r).is_err());
    }
}
