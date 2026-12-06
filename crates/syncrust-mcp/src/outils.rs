//! Outils exposés par le serveur MCP.

use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use syncrust_core::{
    code_retour, developper, developper_profil_verifie, developper_verifie, lancer_avec, planifier,
    scanner, scanner_profil, Action, Attributs, Contexte, Etat, Filtre, Mode, Profil, TypeFiltre,
};

/// Réglages du serveur (options de la ligne de commande).
#[derive(Debug, Clone, Copy, Default)]
pub struct Config {
    /// `--autoriser-programmes` : accepte les profils qui définissent
    /// `programme_avant` ou `programme_apres` (exécution de commandes sur la
    /// machine). Refusé par défaut.
    pub autoriser_programmes: bool,
}

/// Message de refus d'un profil qui lance des programmes.
const REFUS_PROGRAMMES: &str = "Profil refusé : il définit programme_avant ou programme_apres, \
     ce qui exécuterait des commandes sur la machine. Relancez le serveur avec l'option \
     --autoriser-programmes pour l'accepter (à n'activer qu'en connaissance de cause).";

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
        o("syncrust_tester_filtre",
          "Teste un filtre (inclusions, exclusions) sur une liste de chemins relatifs, sans toucher au disque. Renvoie {chemin, retenu} pour chacun.",
          json!({"type_filtre":{"type":"string","enum":["dos","regex"]},
                 "inclusions":{"type":"array","items":{"type":"string"}},
                 "exclusions":{"type":"array","items":{"type":"string"}},
                 "chemins":{"type":"array","items":{"type":"object","properties":{"chemin":{"type":"string","description":"Chemin relatif avec / (ex. Sous/f.txt)"},"dossier":{"type":"boolean"}},"required":["chemin"]}}}),
          json!(["chemins"])),
        o("syncrust_developper",
          "Développe les variables %NOM% d'un texte (variables du profil si `profil` est fourni, puis internes : date, heure, AUTOINC...). Les variables d'environnement du serveur, THISPATH et THISDRIVE ne sont pas développées.",
          json!({"texte":{"type":"string"},"profil":{"type":"string"}}), json!(["texte"])),
        o("syncrust_etat", "Affiche l'état de base (synchro) d'un profil.",
          json!({"profil":{"type":"string"}}), json!(["profil"])),
        o("syncrust_lire_journal", "Lit un journal texte (ou liste ceux du dossier si `chemin` est un dossier).",
          json!({"chemin":{"type":"string"}}), json!(["chemin"]))
    ])
}

fn entrees(dossier: &Path) -> Result<Vec<Value>, String> {
    // Aucun filtre ni règle d'attributs : tout ce qui est présent est listé.
    let regles = Attributs {
        ignorer_temporaires: false,
        ..Attributs::default()
    };
    let m = scanner(dossier, &Filtre::aucun(), &regles).map_err(|e| e.to_string())?;
    Ok(m.values()
        .map(|e| json!({"chemin":e.chemin_relatif,"dossier":e.est_dossier,"taille":e.taille,"mtime":e.mtime}))
        .collect())
}

/// Message de refus d'un profil qui dépend de l'environnement du serveur.
const REFUS_ENVIRONNEMENT: &str = "variables d'environnement interdites dans un profil MCP";

/// Résout un dossier d'un profil (variables déjà développées) et refuse tout
/// ce qui sort de la racine ou contient encore un `%` (le chemin est ensuite
/// figé : le moteur ne doit rien pouvoir développer de plus). Le message ne
/// reprend pas la valeur développée, qui pourrait révéler une variable
/// d'environnement du serveur.
fn resoudre_champ(racine: &Path, champ: &str, valeur_developpee: &Path) -> Result<PathBuf, String> {
    let r = resoudre(racine, &s(valeur_developpee))
        .map_err(|_| format!("« {champ} » du profil sort du dossier racine de test"))?;
    if s(&r).contains('%') {
        return Err(format!(
            "« {champ} » du profil contient une variable non développée (%)"
        ));
    }
    Ok(r)
}

/// Développe `texte` (développement vérifié : profondeur et taille bornées) et
/// refuse un texte qui se développe différemment avec et sans l'environnement
/// de la machine (variables d'environnement, THISPATH, THISDRIVE).
fn developper_sans_fuite(texte: &str, avec: &Contexte, sans: &Contexte) -> Result<String, String> {
    // Sans environnement d'abord : son erreur ne dépend pas de l'environnement.
    // Toute erreur avec environnement devient un refus générique, sinon le seuil
    // « trop long » révélerait la longueur d'une variable du serveur.
    let b = developper_verifie(texte, sans).map_err(|e| e.to_string())?;
    let a = developper_verifie(texte, avec).map_err(|_| REFUS_ENVIRONNEMENT.to_string())?;
    if a != b {
        return Err(REFUS_ENVIRONNEMENT.to_string());
    }
    Ok(a)
}

/// Confine un profil à la racine : refuse les programmes (sans
/// `--autoriser-programmes`), refuse toute dépendance à l'environnement du
/// serveur (chemins, programmes, inclusions, exclusions et exclusions de
/// versions), et remplace `gauche`, `droite` et `dossier_etat` par leur chemin
/// développé, absolu et résolu, qui doit rester dans la racine. Ces chemins sont
/// FIGÉS (aucun `%` restant) : le moteur ne peut plus les développer autrement.
/// Les filtres sont figés eux aussi (valeurs développées, sans environnement).
/// Les dossiers de versions (sous gauche et droite) et le dossier des journaux
/// (à côté du profil) en dépendent : ils restent donc dans la racine.
fn confiner(racine: &Path, p: &mut Profil, cfg: &Config) -> Result<(), String> {
    if !cfg.autoriser_programmes && (p.programme_avant.is_some() || p.programme_apres.is_some()) {
        return Err(REFUS_PROGRAMMES.to_string());
    }
    // `%PROFILENAME%` vaut le nom : un `%` dans le nom reconstruirait des références.
    if p.nom.contains('%') {
        return Err("le nom du profil ne doit pas contenir « % »".to_string());
    }
    // Le dossier d'état est confiné AVANT toute lecture du compteur : un
    // `dossier_etat` hostile ne doit pas être lu avant d'être vérifié.
    let mut sans_compteur = p.clone();
    sans_compteur.autoinc.actif = false;
    let ctx0 = Contexte::depuis_profil(&sans_compteur);
    let ctx0_sans = ctx0.clone().sans_environnement();
    if let Some(d) = &p.dossier_etat {
        let developpe = developper_sans_fuite(&s(d), &ctx0, &ctx0_sans)?;
        p.dossier_etat = Some(resoudre_champ(
            racine,
            "dossier_etat",
            Path::new(&developpe),
        )?);
    }
    // Même instant pour les deux contextes : seule l'environnement diffère.
    let ctx = Contexte::depuis_profil(p);
    let ctx_sans = ctx.clone().sans_environnement();
    let gauche = developper_sans_fuite(&s(&p.gauche), &ctx, &ctx_sans)?;
    let droite = developper_sans_fuite(&s(&p.droite), &ctx, &ctx_sans)?;
    for prog in [&p.programme_avant, &p.programme_apres]
        .into_iter()
        .flatten()
    {
        developper_sans_fuite(&prog.commande, &ctx, &ctx_sans)?;
        for arg in &prog.arguments {
            developper_sans_fuite(arg, &ctx, &ctx_sans)?;
        }
    }
    // Filtres : développés ici (même vérification) puis figés, comme les chemins.
    // Le moteur les développerait sinon avec l'environnement complet, et un
    // motif invalide en citerait la valeur.
    let figer = |liste: &[String]| -> Result<Vec<String>, String> {
        liste
            .iter()
            .map(|t| {
                let v = developper_sans_fuite(t, &ctx, &ctx_sans)?;
                // Figé : aucun `%` restant, sinon le moteur le redévelopperait
                // avec l'environnement complet (ex. `%P%NOM%P%` avec P = "%").
                if v.contains('%') {
                    return Err(
                        "un filtre du profil contient une variable non développée (%)".to_string(),
                    );
                }
                Ok(v)
            })
            .collect()
    };
    let inclusions = figer(&p.inclusions)?;
    let exclusions = figer(&p.exclusions)?;
    let exclusions_versions = figer(&p.versions.exclusions)?;
    p.gauche = resoudre_champ(racine, "gauche", Path::new(&gauche))?;
    p.droite = resoudre_champ(racine, "droite", Path::new(&droite))?;
    p.inclusions = inclusions;
    p.exclusions = exclusions;
    p.versions.exclusions = exclusions_versions;
    Ok(())
}

fn charger(racine: &Path, a: &Value, cfg: &Config) -> Result<(Profil, PathBuf), String> {
    let chemin = resoudre(racine, texte(a, "profil")?)?;
    let mut p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    confiner(racine, &mut p, cfg)?;
    Ok((p, chemin))
}

pub fn appeler(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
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
            // Les options ne doivent ni lancer de programmes ni sortir de la racine
            // (`gauche`, `droite` et `dossier_etat` peuvent y être redéfinis).
            // Seule la vérification compte ici : le profil garde ses variables.
            confiner(racine, &mut p.clone(), cfg)?;
            if let Some(dir) = c.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            p.sauver(&c).map_err(|e| e.to_string())?;
            Ok(json!({"profil":s(&c)}))
        }
        "syncrust_plan" => {
            let (p, _) = charger(racine, a, cfg)?;
            let p = developper_profil_verifie(&p, &Contexte::depuis_profil(&p))
                .map_err(|e| e.to_string())?;
            let (g, d) = scanner_profil(&p).map_err(|e| e.to_string())?;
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
            let (p, chemin) = charger(racine, a, cfg)?;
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
        "syncrust_tester_filtre" => {
            let type_filtre = match a.get("type_filtre").and_then(Value::as_str) {
                None | Some("dos") => TypeFiltre::Dos,
                Some("regex") => TypeFiltre::Regex,
                Some(_) => return Err("type_filtre attendu : dos ou regex".into()),
            };
            let liste = |cle: &str| -> Vec<String> {
                a.get(cle)
                    .and_then(Value::as_array)
                    .map(|v| {
                        v.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let filtre = Filtre::nouveau(type_filtre, &liste("inclusions"), &liste("exclusions"))
                .map_err(|e| e.to_string())?;
            let chemins = a
                .get("chemins")
                .and_then(Value::as_array)
                .ok_or("paramètre « chemins » manquant")?;
            let mut resultat = Vec::new();
            for c in chemins {
                let chemin = c
                    .get("chemin")
                    .and_then(Value::as_str)
                    .ok_or("chaque élément de « chemins » doit avoir un « chemin »")?;
                let dossier = c.get("dossier").and_then(Value::as_bool).unwrap_or(false);
                resultat.push(
                    json!({"chemin":chemin,"dossier":dossier,"retenu":filtre.retenir(chemin, dossier)}),
                );
            }
            Ok(json!(resultat))
        }
        "syncrust_developper" => {
            let t = texte(a, "texte")?;
            // Le texte est développé sans l'environnement du serveur ni les
            // chemins de l'exécutable (THISPATH, THISDRIVE) : rien n'est révélé.
            let ctx = match a.get("profil").and_then(Value::as_str) {
                Some(_) => {
                    let (p, _) = charger(racine, a, cfg)?;
                    Contexte::depuis_profil(&p)
                }
                None => Contexte::depuis_profil(&Profil::nouveau(
                    "",
                    PathBuf::new(),
                    PathBuf::new(),
                    Mode::Sauvegarde,
                )),
            }
            .sans_environnement();
            Ok(json!({"texte":developper(t, &ctx)}))
        }
        "syncrust_etat" => {
            let (p, _) = charger(racine, a, cfg)?;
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
