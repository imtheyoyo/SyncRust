//! Outils MCP de la v0.5, lot B : exécution unique.
//!
//! - `syncrust_verrou_tenir {profil, secondes}` : un fil du serveur prend le
//!   verrou d'exécution unique du profil (le même que `lancer_avec_options`)
//!   et le garde `secondes` (au plus 120), puis le libère. Simule une
//!   exécution concurrente : `syncrust_executer` sur ce profil abandonne
//!   alors avec le code 3 « déjà en cours ». Profil de la racine seulement ;
//!   au plus 8 verrous tenus à la fois ; tous sont libérés à l'arrêt du
//!   serveur (le processus qui les tient disparaît).

use crate::outils::{charger, Config};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;
use syncrust_core::exclusion::{PriseVerrou, VerrouProfil};

/// Durée maximale pendant laquelle un verrou est tenu.
const SECONDES_MAX: u64 = 120;
/// Nombre maximal de verrous tenus à la fois.
const TENUS_MAX: usize = 8;

/// Verrous de profil actuellement tenus par des fils.
static TENUS: AtomicUsize = AtomicUsize::new(0);

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    vec![json!({
        "name": "syncrust_verrou_tenir",
        "description": "Tient le verrou d'exécution unique d'un profil de la racine pendant `secondes` (120 au plus, 8 verrous au plus à la fois), dans un fil du serveur, puis rend la main immédiatement. Simule une exécution concurrente : syncrust_executer sur ce profil renvoie alors le code 3 « une exécution de ce profil est déjà en cours ». Le verrou est libéré à l'échéance ou à l'arrêt du serveur.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "profil": {"type": "string", "description": "Fichier profil (.toml), dans la racine"},
                "secondes": {"type": "integer", "minimum": 1, "maximum": 120}
            },
            "required": ["profil", "secondes"]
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
    match nom {
        "syncrust_verrou_tenir" => Some(tenir(args, racine, cfg)),
        _ => None,
    }
}

/// Libère la place d'un verrou tenu à la destruction (fin du fil, panique).
struct Place;

impl Drop for Place {
    fn drop(&mut self) {
        TENUS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn tenir(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let secondes = a
        .get("secondes")
        .and_then(Value::as_u64)
        .ok_or("paramètre « secondes » manquant (entier de 1 à 120)")?;
    if !(1..=SECONDES_MAX).contains(&secondes) {
        return Err(format!(
            "« secondes » doit être compris entre 1 et {SECONDES_MAX}"
        ));
    }
    // Même chargement et même confinement que syncrust_executer : même clé.
    let (profil, _) = charger(racine, a, cfg)?;
    let cle = VerrouProfil::cle(&profil, None);
    if TENUS.fetch_add(1, Ordering::SeqCst) >= TENUS_MAX {
        TENUS.fetch_sub(1, Ordering::SeqCst);
        return Err(format!(
            "trop de verrous de profil tenus à la fois ({TENUS_MAX} au plus)"
        ));
    }
    let place = Place;
    // Le verrou est pris DANS le fil qui le tient (un mutex nommé appartient
    // au fil qui l'a acquis sous Windows), puis le résultat est renvoyé ici.
    let (envoi, reception) = channel();
    std::thread::spawn(move || {
        let _place = place;
        let verrou = match VerrouProfil::prendre(&cle) {
            Ok(PriseVerrou::Pris(v)) | Ok(PriseVerrou::PrisApresAbandon(v)) => {
                let _ = envoi.send(Ok(()));
                v
            }
            Ok(PriseVerrou::Occupe) => {
                let _ = envoi.send(Err(
                    "le profil est déjà verrouillé (exécution ou verrou en cours)".to_string(),
                ));
                return;
            }
            Err(e) => {
                let _ = envoi.send(Err(e.to_string()));
                return;
            }
        };
        std::thread::sleep(Duration::from_secs(secondes));
        drop(verrou);
    });
    reception
        .recv()
        .map_err(|_| "le fil du verrou s'est arrêté".to_string())??;
    Ok(json!({"tenu": true, "secondes": secondes}))
}
