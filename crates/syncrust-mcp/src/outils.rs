//! Outils exposés par le serveur MCP.

use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use syncrust_core::{code_retour, lancer_avec, planifier, scanner, Action, Etat, Mode, Profil};

/// Résout `p` (relatif à la racine ou absolu) et refuse tout ce qui sort de la racine.
pub fn resoudre(racine: &Path, p: &str) -> Result<PathBuf, String> {
    let brut = Path::new(p);
    let base = if brut.is_absolute() {
        brut.to_path_buf()
    } else {
        racine.join(brut)
    };
    let mut norm = PathBuf::new();
    for c in base.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            autre => norm.push(autre.as_os_str()),
        }
    }
    // Résout les liens sur le plus long préfixe existant.
    let mut existant = norm.clone();
    let mut reste = Vec::new();
    while !existant.exists() {
        match existant.file_name() {
            Some(n) => reste.push(n.to_os_string()),
            None => break,
        }
        if !existant.pop() {
            break;
        }
    }
    let mut final_ = existant.canonicalize().map_err(|e| e.to_string())?;
    for n in reste.iter().rev() {
        final_.push(n);
    }
    if final_.starts_with(racine) {
        Ok(final_)
    } else {
        Err(format!("Chemin hors du dossier racine de test : {p}"))
    }
}

fn texte<'a>(a: &'a Value, cle: &str) -> Result<&'a str, String> {
    a.get(cle)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("paramètre « {cle} » manquant"))
}

fn mode_depuis(s: &str) -> Result<Mode, String> {
    match s {
        "sauvegarde" => Ok(Mode::Sauvegarde),
        "miroir" => Ok(Mode::Miroir),
        "synchro" => Ok(Mode::Synchro),
        _ => Err("mode attendu : sauvegarde, miroir ou synchro".into()),
    }
}

fn s(r: &Path) -> String {
    r.to_string_lossy().into_owned()
}

pub fn liste() -> Value {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    json!([
        o("syncrust_version", "Version du moteur et dossier racine de test.", json!({}), json!([])),
        o("syncrust_ecrire_fichier",
          "Crée ou remplace un fichier de test (avec dossiers parents), date de modification optionnelle (secondes Unix).",
          json!({"chemin":{"type":"string"},"contenu":{"type":"string"},"mtime":{"type":"integer"}}),
          json!(["chemin","contenu"])),
        o("syncrust_supprimer", "Supprime un fichier ou dossier (récursif) dans la racine de test.",
          json!({"chemin":{"type":"string"}}), json!(["chemin"])),
        o("syncrust_lister", "Liste récursivement un dossier (chemin, type, taille, mtime).",
          json!({"dossier":{"type":"string"}}), json!(["dossier"])),
        o("syncrust_creer_profil", "Crée un profil TOML.",
          json!({"profil":{"type":"string"},"gauche":{"type":"string"},"droite":{"type":"string"},
                 "mode":{"type":"string","enum":["sauvegarde","miroir","synchro"]},
                 "exclusions":{"type":"array","items":{"type":"string"}},
                 "garde_suppression_pct":{"type":"integer"},
                 "tolerance_s":{"type":"integer"},"tolerance_heure":{"type":"boolean"},
                 "options":{"type":"object","description":"Autres champs du profil TOML (ex. {\"decisions\":{\"deux_cotes\":\"plus_grand\"},\"versions\":{\"droite\":true}}), fusionnés récursivement."}}),
          json!(["profil","gauche","droite","mode"])),
        o("syncrust_plan", "Calcule le plan d'actions sans rien modifier.",
          json!({"profil":{"type":"string"}}), json!(["profil"])),
        o("syncrust_executer", "Exécute un profil (simulation par défaut). Renvoie rapport, code de retour et journal.",
          json!({"profil":{"type":"string"},"simulation":{"type":"boolean"},"verbeux":{"type":"boolean"}}),
          json!(["profil"])),
        o("syncrust_etat", "Affiche l'état de base (synchro) d'un profil.",
          json!({"profil":{"type":"string"}}), json!(["profil"])),
        o("syncrust_lire_journal", "Lit un journal texte (ou liste ceux du dossier si `chemin` est un dossier).",
          json!({"chemin":{"type":"string"}}), json!(["chemin"]))
    ])
}

fn entrees(dossier: &Path) -> Result<Vec<Value>, String> {
    let m = scanner(dossier, &[]).map_err(|e| e.to_string())?;
    Ok(m.values()
        .map(|e| json!({"chemin":e.chemin_relatif,"dossier":e.est_dossier,"taille":e.taille,"mtime":e.mtime}))
        .collect())
}

fn charger(racine: &Path, a: &Value) -> Result<(Profil, PathBuf), String> {
    let chemin = resoudre(racine, texte(a, "profil")?)?;
    let p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    // Les dossiers du profil doivent aussi rester dans la racine.
    resoudre(racine, &s(&p.gauche))?;
    resoudre(racine, &s(&p.droite))?;
    Ok((p, chemin))
}

pub fn appeler(nom: &str, a: &Value, racine: &Path) -> Result<Value, String> {
    match nom {
        "syncrust_version" => Ok(json!({"version":env!("CARGO_PKG_VERSION"),"racine":s(racine)})),
        "syncrust_ecrire_fichier" => {
            let c = resoudre(racine, texte(a, "chemin")?)?;
            if let Some(d) = c.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&c, texte(a, "contenu")?).map_err(|e| e.to_string())?;
            if let Some(t) = a.get("mtime").and_then(Value::as_i64) {
                let moment = if t >= 0 {
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64)
                } else {
                    std::time::UNIX_EPOCH - std::time::Duration::from_secs(t.unsigned_abs())
                };
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&c)
                    .and_then(|f| f.set_modified(moment))
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!({"ecrit":s(&c)}))
        }
        "syncrust_supprimer" => {
            let c = resoudre(racine, texte(a, "chemin")?)?;
            if c == racine {
                return Err("Refus de supprimer la racine de test".into());
            }
            if c.is_dir() {
                std::fs::remove_dir_all(&c)
            } else {
                std::fs::remove_file(&c)
            }
            .map_err(|e| e.to_string())?;
            Ok(json!({"supprime":s(&c)}))
        }
        "syncrust_lister" => {
            let d = resoudre(racine, texte(a, "dossier")?)?;
            Ok(json!(entrees(&d)?))
        }
        "syncrust_creer_profil" => {
            let c = resoudre(racine, texte(a, "profil")?)?;
            let g = resoudre(racine, texte(a, "gauche")?)?;
            let d = resoudre(racine, texte(a, "droite")?)?;
            let nom = c.file_stem().and_then(|x| x.to_str()).unwrap_or("profil");
            let mut p = Profil::nouveau(nom, g, d, mode_depuis(texte(a, "mode")?)?);
            if let Some(x) = a.get("exclusions").and_then(Value::as_array) {
                p.exclusions = x
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
            }
            if let Some(x) = a.get("garde_suppression_pct").and_then(Value::as_u64) {
                p.garde_suppression_pct = x as u32;
            }
            if let Some(x) = a.get("tolerance_s").and_then(Value::as_i64) {
                p.tolerance_s = x;
            }
            if let Some(x) = a.get("tolerance_heure").and_then(Value::as_bool) {
                p.tolerance_heure = x;
            }
            if let Some(opts) = a.get("options").filter(|o| o.is_object()) {
                let mut v = serde_json::to_value(&p).map_err(|e| e.to_string())?;
                fusionner(&mut v, opts);
                let chemin_fichier = p.chemin_fichier.take();
                p = serde_json::from_value(v).map_err(|e| format!("options invalides : {e}"))?;
                p.chemin_fichier = chemin_fichier;
            }
            if let Some(dir) = c.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            p.sauver(&c).map_err(|e| e.to_string())?;
            Ok(json!({"profil":s(&c)}))
        }
        "syncrust_plan" => {
            let (p, _) = charger(racine, a)?;
            let g = scanner(&p.gauche, &p.exclusions).map_err(|e| e.to_string())?;
            let d = scanner(&p.droite, &p.exclusions).map_err(|e| e.to_string())?;
            let base = Etat::charger(&p).map_err(|e| e.to_string())?;
            let plan = planifier(&p, &g, &d, base.as_ref());
            let actions: Vec<Value> = plan
                .actions
                .iter()
                .map(|x| match x {
                    Action::CopierGaucheVersDroite(c) => {
                        json!({"action":"copier_g_vers_d","chemin":c})
                    }
                    Action::CopierDroiteVersGauche(c) => {
                        json!({"action":"copier_d_vers_g","chemin":c})
                    }
                    Action::SupprimerGauche(c) => json!({"action":"supprimer_g","chemin":c}),
                    Action::SupprimerDroite(c) => json!({"action":"supprimer_d","chemin":c}),
                    Action::CreerDossierGauche(c) => json!({"action":"creer_dossier_g","chemin":c}),
                    Action::CreerDossierDroite(c) => json!({"action":"creer_dossier_d","chemin":c}),
                    Action::Conflit(c, r) => json!({"action":"conflit","chemin":c,"raison":r}),
                })
                .collect();
            Ok(
                json!({"mode":p.mode.nom(),"base_presente":base.is_some(),"actions":actions,"avertissements":plan.avertissements}),
            )
        }
        "syncrust_executer" => {
            let (p, chemin) = charger(racine, a)?;
            let sim = a.get("simulation").and_then(Value::as_bool).unwrap_or(true);
            let verbeux = a.get("verbeux").and_then(Value::as_bool).unwrap_or(false);
            let dossier = chemin.parent().unwrap_or(racine).join("journaux");
            std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
            let r = lancer_avec(&p, sim, &dossier, verbeux).map_err(|e| e.to_string())?;
            let journal = r
                .journal
                .as_ref()
                .and_then(|j| std::fs::read_to_string(j).ok());
            Ok(json!({"code_retour":code_retour(&r),"rapport":r,"journal":journal}))
        }
        "syncrust_etat" => {
            let (p, _) = charger(racine, a)?;
            let e = Etat::charger(&p).map_err(|e| e.to_string())?;
            Ok(json!(e))
        }
        "syncrust_lire_journal" => {
            let c = resoudre(racine, texte(a, "chemin")?)?;
            if c.is_dir() {
                let mut v: Vec<String> = std::fs::read_dir(&c)
                    .map_err(|e| e.to_string())?
                    .filter_map(|x| x.ok())
                    .map(|x| x.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.ends_with(".log"))
                    .collect();
                v.sort();
                Ok(json!(v))
            } else {
                Ok(json!(
                    std::fs::read_to_string(&c).map_err(|e| e.to_string())?
                ))
            }
        }
        autre => Err(format!("outil inconnu : {autre}")),
    }
}

/// Fusion récursive de deux objets JSON (`ajout` l'emporte).
fn fusionner(base: &mut Value, ajout: &Value) {
    match (base, ajout) {
        (Value::Object(b), Value::Object(a)) => {
            for (k, v) in a {
                fusionner(b.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (b, a) => *b = a.clone(),
    }
}
