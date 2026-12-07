//! Outils MCP du lot A : liens et sécurité NTFS.
//!
//! Règles de confinement du plan v0.3 §3.2 :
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
//! - `syncrust_definir_attributs` : attributs de l'élément lui-même (jamais de
//!   sa cible s'il s'agit d'un lien).
//!
//! Les chemins se résolvent avec `outils::resoudre` (ou `resoudre_sans_suivre`
//! pour désigner un lien lui-même).

use crate::outils::{relatif, resoudre, resoudre_sans_suivre, texte, Config};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use syncrust_core::liens;
use syncrust_core::scan::NatureLien;
use syncrust_core::securite::{self, AceDemandee};

/// Noms et bits des attributs Windows exposés.
const ATTRIBUTS: [(&str, u32); 5] = [
    ("lecture_seule", 0x1),
    ("cache", 0x2),
    ("systeme", 0x4),
    ("archive", 0x20),
    ("temporaire", 0x100),
];

/// Noms des attributs présents dans `bits`.
pub fn noms_attributs(bits: u32) -> Vec<&'static str> {
    ATTRIBUTS
        .iter()
        .filter(|(_, b)| bits & b != 0)
        .map(|(n, _)| *n)
        .collect()
}

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    vec![
        o(
            "syncrust_creer_lien",
            "Crée un lien dans la racine de test : symbolique_fichier, symbolique_dossier, jonction \
             (Windows, cible locale absolue) ou physique (cible = fichier existant). Le chemin du \
             lien et sa cible (relative : résolue depuis le dossier du lien) doivent rester dans la racine.",
            json!({"chemin":{"type":"string","description":"Chemin du lien à créer"},
                   "cible":{"type":"string","description":"Cible du lien (ou fichier existant pour un lien physique)"},
                   "type":{"type":"string","enum":["symbolique_fichier","symbolique_dossier","jonction","physique"]}}),
            json!(["chemin", "cible", "type"]),
        ),
        o(
            "syncrust_lire_securite",
            "Lit la sécurité NTFS (propriétaire, groupe, DACL) d'un élément de la racine. Les SID sont \
             remplacés par des alias (UTILISATEUR_COURANT, UTILISATEURS, SYSTEM…). Windows seulement.",
            json!({"chemin":{"type":"string"}}),
            json!(["chemin"]),
        ),
        o(
            "syncrust_definir_securite",
            "Remplace la DACL d'un élément de la racine par les ACE données. Un contrôle total explicite \
             pour l'utilisateur courant est TOUJOURS ajouté en tête (impossible de s'enfermer dehors). \
             Windows seulement.",
            json!({"chemin":{"type":"string"},
                   "aces":{"type":"array","items":{"type":"object","properties":{
                       "autoriser":{"type":"boolean","description":"true (défaut) : autoriser ; false : refuser"},
                       "sid":{"type":"string","description":"SID (ex. *S-1-5-32-545) ou abréviation SDDL (ex. BU)"},
                       "droits":{"type":"string","description":"controle_total, modification, lecture, lecture_execution, ecriture, execution, ou jeton SDDL (FA, 0x1200a9…)"},
                       "heritage":{"type":"boolean","description":"l'ACE se transmet aux enfants (OICI)"}},
                       "required":["sid","droits"]}},
                   "proteger":{"type":"boolean","description":"coupe l'héritage depuis le dossier parent"}}),
            json!(["chemin"]),
        ),
        o(
            "syncrust_definir_attributs",
            "Ajoute ou retire des attributs d'un élément de la racine (lecture_seule, cache, systeme, \
             archive, temporaire). Hors Windows, seule la lecture seule est gérée. Un lien se modifie \
             lui-même, jamais sa cible.",
            json!({"chemin":{"type":"string"},
                   "lecture_seule":{"type":"boolean"},"cache":{"type":"boolean"},"systeme":{"type":"boolean"},
                   "archive":{"type":"boolean"},"temporaire":{"type":"boolean"}}),
            json!(["chemin"]),
        ),
    ]
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    let _ = cfg;
    Some(match nom {
        "syncrust_creer_lien" => creer_lien(args, racine),
        "syncrust_lire_securite" => lire_securite(args, racine),
        "syncrust_definir_securite" => definir_securite(args, racine),
        "syncrust_definir_attributs" => definir_attributs(args, racine),
        _ => return None,
    })
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Normalisation lexicale (`.` et `..`).
fn normaliser(p: &Path) -> PathBuf {
    let mut n = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                n.pop();
            }
            Component::CurDir => {}
            autre => n.push(autre.as_os_str()),
        }
    }
    n
}

fn creer_lien(a: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = resoudre_sans_suivre(racine, texte(a, "chemin")?)?;
    let cible = texte(a, "cible")?;
    let genre = texte(a, "type")?;
    if std::fs::symlink_metadata(&chemin).is_ok() {
        return Err(format!("{} existe déjà", relatif(racine, &chemin)));
    }
    let parent = chemin
        .parent()
        .ok_or_else(|| "chemin de lien invalide".to_string())?;
    // La cible, relative ou absolue, doit rester dans la racine une fois résolue
    // depuis le dossier du lien (`..` et liens existants compris).
    let brute = Path::new(cible);
    let complete = if brute.is_absolute() {
        brute.to_path_buf()
    } else {
        parent.join(brute)
    };
    let resolue = resoudre(racine, &s(&normaliser(&complete)))
        .map_err(|_| format!("la cible du lien sort du dossier racine de test : {cible}"))?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    match genre {
        "physique" => {
            // Le fichier existant doit être un fichier ordinaire : jamais un
            // lien (un lien physique vers un lien suivrait la cible) ni un dossier.
            let meta = std::fs::symlink_metadata(&resolue).map_err(|e| e.to_string())?;
            if !meta.is_file() {
                return Err("un lien physique exige un fichier ordinaire existant".into());
            }
            std::fs::hard_link(&resolue, &chemin).map_err(|e| e.to_string())?;
        }
        "symbolique_fichier" | "symbolique_dossier" | "jonction" => {
            let nature = match genre {
                "symbolique_fichier" => NatureLien::SymboliqueFichier,
                "symbolique_dossier" => NatureLien::SymboliqueDossier,
                _ => NatureLien::Jonction,
            };
            // Une jonction exige une cible absolue ; sinon la cible est stockée
            // telle que donnée (un lien relatif reste relatif).
            let texte_cible = if nature == NatureLien::Jonction {
                s(&resolue)
            } else {
                cible.to_string()
            };
            liens::creer_lien(&texte_cible, &chemin, nature).map_err(|e| e.to_string())?;
        }
        _ => {
            return Err(
                "type attendu : symbolique_fichier, symbolique_dossier, jonction ou physique"
                    .into(),
            )
        }
    }
    Ok(json!({"lien":relatif(racine, &chemin),"cible":cible,"type":genre}))
}

/// Description lisible d'une ACE, SID remplacé par un alias.
fn ace_json(a: &securite::Ace, courant: Option<&str>) -> Value {
    json!({
        "type": a.type_ace,
        "droits": a.droits,
        "drapeaux": a.drapeaux,
        "sid": securite::aliaser_sid(&a.sid, courant),
        "heritee": a.heritee,
    })
}

fn lire_securite(a: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = resoudre(racine, texte(a, "chemin")?)?;
    let sddl = securite::lire_sddl(&chemin).map_err(|e| e.to_string())?;
    let courant = securite::sid_utilisateur_courant();
    let c = courant.as_deref();
    let analyse = securite::analyser_sddl(&sddl);
    let alias = |o: &Option<String>| o.as_deref().map(|x| securite::aliaser_sid(x, c));
    let empreinte = securite::empreinte_sddl(
        &sddl,
        securite::Composants {
            proprietaire: true,
            groupe: true,
            dacl: true,
            sacl: false,
        },
    );
    let dacl: Vec<Value> = analyse.dacl.iter().map(|x| ace_json(x, c)).collect();
    Ok(json!({
        "chemin": relatif(racine, &chemin),
        "proprietaire": alias(&analyse.proprietaire),
        "groupe": alias(&analyse.groupe),
        "dacl_protegee": analyse.dacl_protegee,
        "dacl": dacl,
        "empreinte": format!("{empreinte:016x}"),
    }))
}

fn definir_securite(a: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = resoudre(racine, texte(a, "chemin")?)?;
    let proteger = a.get("proteger").and_then(Value::as_bool).unwrap_or(false);
    let mut aces = Vec::new();
    for x in a
        .get("aces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        aces.push(AceDemandee {
            autoriser: x.get("autoriser").and_then(Value::as_bool).unwrap_or(true),
            sid: texte(x, "sid")?.to_string(),
            droits: texte(x, "droits")?.to_string(),
            heritage: x.get("heritage").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    let courant = securite::sid_utilisateur_courant()
        .ok_or_else(|| "la définition de sécurité n'existe que sous Windows".to_string())?;
    let sddl = securite::construire_dacl(&aces, proteger, &courant)?;
    securite::definir_dacl(&chemin, &sddl).map_err(|e| e.to_string())?;
    Ok(json!({"defini":relatif(racine, &chemin),"aces":aces.len() + 1,"protegee":proteger}))
}

fn definir_attributs(a: &Value, racine: &Path) -> Result<Value, String> {
    let chemin = resoudre_sans_suivre(racine, texte(a, "chemin")?)?;
    let (mut ajout, mut retrait) = (0u32, 0u32);
    for (nom, bit) in ATTRIBUTS {
        match a.get(nom).and_then(Value::as_bool) {
            Some(true) => ajout |= bit,
            Some(false) => retrait |= bit,
            None => {}
        }
    }
    let bits = securite::modifier_attributs(&chemin, ajout, retrait).map_err(|e| e.to_string())?;
    Ok(json!({"chemin":relatif(racine, &chemin),"attributs":bits,"noms":noms_attributs(bits)}))
}
