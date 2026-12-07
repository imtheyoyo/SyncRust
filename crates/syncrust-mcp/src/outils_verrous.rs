//! Outils MCP du lot B : fichiers verrouillés.
//!
//! - `syncrust_verrouiller {chemin, secondes, mode: exclusif|lecture_partagee}` :
//!   un thread garde le fichier ouvert pendant `secondes` (au plus 300) pour
//!   tester les réessais et VSS. Le chemin reste dans la racine ; au plus 16
//!   verrous à la fois ; tous sont libérés à l'arrêt du serveur (les threads
//!   meurent avec le processus, qui ferme alors ses handles).
//!
//! Sous Windows : `exclusif` ouvre en lecture avec `share_mode(0)` (aucun autre
//! processus ne peut ouvrir le fichier) ; `lecture_partagee` ouvre en lecture et
//! écriture avec le partage en lecture seule (lecture permise, écriture refusée).
//! Hors Windows, le fichier est seulement ouvert : aucun verrou réel (le champ
//! `verrou_reel` du résultat vaut alors `false`).

use crate::outils::{resoudre, texte, Config};
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

/// Durée maximale d'un verrou.
const SECONDES_MAX: u64 = 300;
/// Nombre maximal de verrous simultanés.
const VERROUS_MAX: usize = 16;

/// Verrous actuellement tenus par des threads.
static ACTIFS: AtomicUsize = AtomicUsize::new(0);

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    vec![json!({
        "name": "syncrust_verrouiller",
        "description": "Verrouille un fichier de la racine de test pendant `secondes` (300 au plus, 16 verrous au plus à la fois ; libérés à l'arrêt du serveur) puis rend la main immédiatement. `exclusif` : aucun autre processus ne peut ouvrir le fichier. `lecture_partagee` : lecture permise, écriture refusée. Sert à tester les réessais et les instantanés VSS. Sous Windows seulement : ailleurs le fichier est ouvert sans verrou (verrou_reel = false).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "chemin": {"type": "string", "description": "Fichier existant, dans la racine"},
                "secondes": {"type": "integer", "minimum": 1, "maximum": 300},
                "mode": {"type": "string", "enum": ["exclusif", "lecture_partagee"], "description": "Défaut : exclusif"}
            },
            "required": ["chemin", "secondes"]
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
        "syncrust_verrouiller" => Some(verrouiller(args, racine)),
        _ => None,
    }
}

/// Libère un emplacement de verrou à la destruction (même en cas de panique).
struct Emplacement;

impl Drop for Emplacement {
    fn drop(&mut self) {
        ACTIFS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn ouvrir_verrou(chemin: &Path, exclusif: bool) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut o = OpenOptions::new();
        if exclusif {
            o.read(true).share_mode(0);
        } else {
            // FILE_SHARE_READ : les autres peuvent lire, pas écrire.
            o.read(true).write(true).share_mode(1);
        }
        o.open(chemin)
    }
    #[cfg(not(windows))]
    {
        let _ = exclusif;
        OpenOptions::new().read(true).open(chemin)
    }
}

fn verrouiller(a: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = texte(a, "chemin")?;
    let secondes = a
        .get("secondes")
        .and_then(Value::as_u64)
        .ok_or("paramètre « secondes » manquant (entier de 1 à 300)")?;
    if secondes == 0 || secondes > SECONDES_MAX {
        return Err(format!(
            "« secondes » doit être compris entre 1 et {SECONDES_MAX}"
        ));
    }
    let mode = a.get("mode").and_then(Value::as_str).unwrap_or("exclusif");
    let exclusif = match mode {
        "exclusif" => true,
        "lecture_partagee" => false,
        autre => {
            return Err(format!(
                "mode inconnu « {autre} » (exclusif ou lecture_partagee)"
            ))
        }
    };
    let fichier = resoudre(racine, chemin)?;
    if !fichier.is_file() {
        return Err("le chemin doit désigner un fichier existant".to_string());
    }
    // Réservation d'un emplacement, sans course entre deux appels.
    if ACTIFS.fetch_add(1, Ordering::SeqCst) >= VERROUS_MAX {
        ACTIFS.fetch_sub(1, Ordering::SeqCst);
        return Err(format!(
            "trop de verrous actifs ({VERROUS_MAX} au plus) : attendez qu'un verrou expire"
        ));
    }
    let emplacement = Emplacement;
    let (pret_tx, pret_rx) = channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("syncrust-verrou".to_string())
        .spawn(move || {
            let _emplacement = emplacement;
            match ouvrir_verrou(&fichier, exclusif) {
                Ok(f) => {
                    let _ = pret_tx.send(Ok(()));
                    std::thread::sleep(Duration::from_secs(secondes));
                    drop(f);
                }
                Err(e) => {
                    let _ = pret_tx.send(Err(format!("verrouillage impossible : {e}")));
                }
            }
        })
        .map_err(|e| format!("thread de verrouillage impossible à démarrer : {e}"))?;
    pret_rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "le verrou n'a pas été posé à temps".to_string())??;
    Ok(json!({
        "chemin": chemin,
        "mode": if exclusif { "exclusif" } else { "lecture_partagee" },
        "secondes": secondes,
        "verrou_reel": cfg!(windows),
        "verrous_actifs": ACTIFS.load(Ordering::SeqCst),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametres_invalides_refuses() {
        let t = tempfile::tempdir().unwrap();
        let racine = t.path().canonicalize().unwrap();
        std::fs::write(racine.join("f.txt"), "x").unwrap();
        std::fs::create_dir(racine.join("d")).unwrap();
        let essai = |a: Value| verrouiller(&a, &racine).unwrap_err();
        assert!(essai(json!({"secondes": 5})).contains("chemin"));
        assert!(essai(json!({"chemin": "f.txt"})).contains("secondes"));
        assert!(essai(json!({"chemin": "f.txt", "secondes": 0})).contains("entre 1 et 300"));
        assert!(essai(json!({"chemin": "f.txt", "secondes": 301})).contains("entre 1 et 300"));
        assert!(essai(json!({"chemin": "f.txt", "secondes": 5, "mode": "x"})).contains("mode"));
        assert!(essai(json!({"chemin": "absent.txt", "secondes": 5})).contains("fichier"));
        assert!(essai(json!({"chemin": "d", "secondes": 5})).contains("fichier"));
        assert!(essai(json!({"chemin": "../dehors.txt", "secondes": 5})).contains("racine"));
        assert!(appeler("autre", &json!({}), &racine, &Config::default()).is_none());
        assert_eq!(liste().len(), 1);
    }

    /// Un seul test pose de vrais verrous (le compteur est global au processus).
    /// Un fichier distinct par verrou : sous Windows, un second verrou
    /// exclusif sur un fichier déjà ouvert sans partage échoue (erreur 32).
    #[test]
    fn verrous_limites_a_seize_puis_liberes() {
        let t = tempfile::tempdir().unwrap();
        let racine = t.path().canonicalize().unwrap();
        let suivant = std::cell::Cell::new(0usize);
        let poser = |s: u64| {
            let n = suivant.get();
            suivant.set(n + 1);
            let nom = format!("f{n}.txt");
            std::fs::write(racine.join(&nom), "x").unwrap();
            verrouiller(&json!({"chemin": nom, "secondes": s}), &racine)
        };
        let r = poser(1).unwrap();
        assert_eq!(r["mode"], "exclusif");
        assert_eq!(r["verrou_reel"], json!(cfg!(windows)));
        // Comptage borné.
        let mut poses = vec![r];
        loop {
            match poser(2) {
                Ok(v) => poses.push(v),
                Err(e) => {
                    assert!(e.contains("trop de verrous"), "{e}");
                    break;
                }
            }
            assert!(poses.len() <= VERROUS_MAX);
        }
        assert_eq!(poses.len(), VERROUS_MAX);
        // Tout expire : un nouvel emplacement redevient disponible.
        std::thread::sleep(Duration::from_millis(2600));
        assert!(poser(1).is_ok());
    }
}
