//! Outils MCP du lot C : Planificateur de tâches de Windows
//! (`docs/PLAN_v0.5.md` §8.2 et §8.3).
//!
//! Confinement :
//! - tout outil qui touche le Planificateur exige l'option
//!   `--autoriser-planificateur` ; `syncrust_tache_xml` et
//!   `syncrust_executions_manquees` (purs) restent permis ;
//! - dossier imposé [`DOSSIER_TESTS_MCP`] (`\SyncRust\Tests`), constante du
//!   code et jamais un paramètre ; au plus 10 tâches ;
//! - comptes `connecte` et `sans_mot_de_passe` seulement : `mot_de_passe` est
//!   refusé (P9) ; niveau d'exécution toujours `LeastPrivilege` (un profil
//!   `elevation = "toujours"` est refusé) ;
//! - action des tâches (P15) : `syncrust-mcp.exe --racine <racine> <options
//!   de confinement du serveur> --executer "<profil relatif>" --declencheur
//!   planificateur` : l'exécution planifiée applique exactement le confinement
//!   du serveur. Récepteurs de test démarrés : leurs ports sont ajoutés
//!   (`--recepteurs-test`), pour que les notifications de la tâche les joignent
//!   (127.0.0.1 seulement) ; si les récepteurs changent de ports, replanifier ;
//! - sorties : chemins relatifs à la racine, SID remplacé par `<utilisateur>`.
//!
//! Hors Windows (ou avec la variable `SYNCRUST_MCP_PLANIFICATEUR=memoire`),
//! le Planificateur est simulé en mémoire : une exécution demandée est alors
//! faite dans le processus, par le même chemin que `--executer`.

use crate::outils::{charger, options_lancement, relatif, resoudre, texte, Config};
use crate::outils_serveurs_test::{recepteurs_actifs, RecepteursActifs};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use syncrust_core::journal::{formater_compact, Entete, Fin, Journal};
use syncrust_core::{
    code_retour, lancer_avec_options, CompteProfil, Declenchement, Elevation, Profil,
};
use syncrust_planif::tache::gestion;
use syncrust_planif::tache::DOSSIER_TESTS_MCP;
use syncrust_planif::{
    diagnostiquer, CibleAction, CompteTache, EtatDiagnostic, FormeAction, Planificateur,
    PlanificateurMemoire, TacheLue,
};

/// Nombre maximal de tâches de recette.
pub const TACHES_MAX: usize = 10;

/// Attente maximale de `syncrust_tache_executer`, en secondes.
const ATTENTE_MAX_S: u64 = 120;

/// Message de refus sans `--autoriser-planificateur`.
pub const REFUS: &str = "Planificateur non autorisé (option --autoriser-planificateur)";

/// Options de confinement du serveur, telles que reçues sur sa ligne de
/// commande (`--autoriser-programmes`, `--autoriser-vss`, `--racine-reseau X`,
/// `--hote-distant X`) : recopiées dans l'action des tâches (P15).
static OPTIONS_SERVEUR: OnceLock<Vec<String>> = OnceLock::new();

/// Mémorise les options de confinement du serveur (appelé une fois par
/// `main`).
pub fn memoriser_options(options: Vec<String>) {
    let _ = OPTIONS_SERVEUR.set(options);
}

static MEMOIRE: OnceLock<PlanificateurMemoire> = OnceLock::new();

/// Planificateur utilisé par le serveur.
enum Plan {
    Memoire(&'static PlanificateurMemoire),
    #[cfg(windows)]
    Windows(syncrust_planif::tache::PlanificateurWindows),
}

impl Plan {
    fn p(&self) -> &dyn Planificateur {
        match self {
            Plan::Memoire(m) => *m,
            #[cfg(windows)]
            Plan::Windows(w) => w,
        }
    }
}

fn en_memoire() -> bool {
    !cfg!(windows)
        || std::env::var("SYNCRUST_MCP_PLANIFICATEUR")
            .is_ok_and(|v| v.eq_ignore_ascii_case("memoire"))
}

fn planificateur() -> Result<Plan, String> {
    if en_memoire() {
        return Ok(Plan::Memoire(
            MEMOIRE.get_or_init(PlanificateurMemoire::nouveau),
        ));
    }
    #[cfg(windows)]
    {
        syncrust_planif::tache::PlanificateurWindows::connecter()
            .map(Plan::Windows)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("Planificateur de tâches indisponible".into())
    }
}

fn exiger(cfg: &Config) -> Result<(), String> {
    if cfg.autoriser_planificateur {
        Ok(())
    } else {
        Err(REFUS.into())
    }
}

fn schema(proprietes: Value, requis: &[&str]) -> Value {
    json!({"type":"object","properties":proprietes,"required":requis})
}

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    let profil = json!({"type":"string","description":"Profil TOML (relatif à la racine) avec une section [planification]."});
    let compte = json!({"type":"string","enum":["connecte","sans_mot_de_passe"],"description":"Compte de la tâche (défaut : [planification] compte du profil). mot_de_passe est refusé par MCP."});
    vec![
        json!({"name":"syncrust_tache_xml",
               "description":"XML de la tâche planifiée d'un profil (pur, sans Windows) : déclencheurs, principal, réglages, action de recette (syncrust-mcp --executer), élément Data. Un profil sans id reçoit un id fictif (le fichier n'est pas modifié).",
               "inputSchema":schema(json!({"profil":profil,"compte":compte}),&["profil"])}),
        json!({"name":"syncrust_planifier",
               "description":"Enregistre la tâche du profil dans \\SyncRust\\Tests (option --autoriser-planificateur ; au plus 10 tâches). Ajoute l'id en tête du profil s'il manque. Renvoie le chemin, le diagnostic et la prochaine exécution.",
               "inputSchema":schema(json!({"profil":profil,"compte":compte}),&["profil"])}),
        json!({"name":"syncrust_deplanifier",
               "description":"Supprime la tâche du profil dans \\SyncRust\\Tests (option --autoriser-planificateur).",
               "inputSchema":schema(json!({"profil":profil}),&["profil"])}),
        json!({"name":"syncrust_taches",
               "description":"Liste et diagnostique les tâches de \\SyncRust\\Tests (ok, orpheline, a_mettre_a_jour, modifiee, chemin_obsolete, autre_installation, illisible, desactivee, etrangere), avec dernière et prochaine exécution, dernier résultat et exécutions manquées (option --autoriser-planificateur).",
               "inputSchema":schema(json!({}),&[])}),
        json!({"name":"syncrust_tache_executer",
               "description":"Lance la tâche du profil (IRegisteredTask::Run), attend sa fin (au plus 120 s) et renvoie le dernier résultat (option --autoriser-planificateur).",
               "inputSchema":schema(json!({"profil":profil,"attendre_s":{"type":"integer","description":"Attente maximale en secondes (défaut 60, au plus 120)."}}),&["profil"])}),
        json!({"name":"syncrust_tache_modifier_externe",
               "description":"Modifie la tâche du profil comme le ferait l'utilisateur dans le Planificateur : heure (+1 h), desactiver, action (exécutable changé). Sert à tester le diagnostic (option --autoriser-planificateur).",
               "inputSchema":schema(json!({"profil":profil,"modification":{"type":"string","enum":["heure","desactiver","action"]}}),&["profil","modification"])}),
        json!({"name":"syncrust_taches_nettoyer",
               "description":"Supprime toutes les tâches SyncRust de \\SyncRust\\Tests puis le dossier (fin de recette ; option --autoriser-planificateur). Une tâche sans données SyncRust n'est jamais supprimée.",
               "inputSchema":schema(json!({}),&[])}),
        json!({"name":"syncrust_executions_manquees",
               "description":"Exécutions planifiées manquées d'un profil (calcul pur sur data/planif/historique/<id>.jsonl de la racine ; grâce de 12 min ; les simulations ne comptent pas). Borne de départ : `depuis`, sinon la date d'enregistrement de la tâche, sinon le premier début de l'historique.",
               "inputSchema":schema(json!({"profil":profil,
                    "maintenant":{"type":"string","description":"Heure locale AAAA-MM-JJTHH:MM[:SS] (défaut : maintenant)."},
                    "depuis":{"type":"string","description":"Heure locale AAAA-MM-JJTHH:MM[:SS] de l'enregistrement (facultatif)."}}),&["profil"])}),
    ]
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    let r = match nom {
        "syncrust_tache_xml" => tache_xml(args, racine, cfg),
        "syncrust_planifier" => exiger(cfg).and_then(|_| planifier(args, racine, cfg)),
        "syncrust_deplanifier" => exiger(cfg).and_then(|_| deplanifier(args, racine, cfg)),
        "syncrust_taches" => exiger(cfg).and_then(|_| taches(racine, cfg)),
        "syncrust_tache_executer" => exiger(cfg).and_then(|_| tache_executer(args, racine, cfg)),
        "syncrust_tache_modifier_externe" => {
            exiger(cfg).and_then(|_| modifier_externe(args, racine, cfg))
        }
        "syncrust_taches_nettoyer" => exiger(cfg).and_then(|_| nettoyer()),
        "syncrust_executions_manquees" => manquees(args, racine, cfg),
        _ => return None,
    };
    Some(r)
}

// ---------------------------------------------------------------------------
// Aides
// ---------------------------------------------------------------------------

/// Chemin sans préfixe `\\?\` (arguments de l'action).
fn sans_prefixe(p: &Path) -> PathBuf {
    let t = p.to_string_lossy();
    match t.strip_prefix(r"\\?\") {
        Some(r) if !r.starts_with("UNC\\") => PathBuf::from(r),
        _ => p.to_path_buf(),
    }
}

/// Option des tâches : ports des récepteurs de test.
const OPTION_RECEPTEURS: &str = "--recepteurs-test";

/// Récepteurs cités par l'action d'une tâche enregistrée.
fn recepteurs_de_tache(xml: &str) -> Option<RecepteursActifs> {
    let suite = xml.split_once(OPTION_RECEPTEURS)?.1;
    // Valeur seule ou entre guillemets (échappés ou non dans le XML).
    let suite = suite.trim_start().trim_start_matches("&quot;");
    let valeur: String = suite
        .trim_start_matches('"')
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .collect();
    RecepteursActifs::depuis_argument(&valeur)
}

/// Action des tâches de recette (P15). `recepteurs` : ceux du serveur pour
/// enregistrer une tâche, ceux de la tâche pour la diagnostiquer (l'arrêt des
/// récepteurs ne rend pas une tâche « modifiee »).
fn cible(
    racine: &Path,
    chemin_profil: &Path,
    recepteurs: Option<RecepteursActifs>,
) -> Result<CibleAction, String> {
    let mut options = OPTIONS_SERVEUR.get().cloned().unwrap_or_default();
    if let Some(r) = recepteurs {
        options.push(OPTION_RECEPTEURS.into());
        options.push(r.vers_argument());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dossier = exe
        .parent()
        .ok_or("dossier de syncrust-mcp introuvable")?
        .to_path_buf();
    Ok(CibleAction {
        exe,
        dossier_travail: dossier,
        forme: FormeAction::Mcp {
            racine: sans_prefixe(racine),
            options,
            profil_relatif: relatif(racine, chemin_profil),
        },
    })
}

/// Compte demandé (`compte`, sinon celui du profil) ; `mot_de_passe` refusé.
fn compte(a: &Value, p: &Profil) -> Result<CompteTache, String> {
    let c = match a.get("compte").and_then(Value::as_str) {
        Some("connecte") => CompteProfil::Connecte,
        Some("sans_mot_de_passe") => CompteProfil::SansMotDePasse,
        Some("mot_de_passe") => CompteProfil::MotDePasse,
        Some(_) => return Err("compte attendu : connecte ou sans_mot_de_passe".into()),
        None => p
            .planification
            .as_ref()
            .map(|x| x.compte)
            .unwrap_or_default(),
    };
    match c {
        CompteProfil::Connecte => Ok(CompteTache::Connecte),
        CompteProfil::SansMotDePasse => Ok(CompteTache::SansMotDePasse),
        CompteProfil::MotDePasse => Err(
            "compte mot_de_passe non disponible par MCP (le mot de passe Windows n'est jamais \
             transmis au serveur) : utiliser connecte ou sans_mot_de_passe"
                .into(),
        ),
    }
}

fn sid() -> Result<String, String> {
    syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())
}

/// Remplace le SID de l'utilisateur par `<utilisateur>`.
fn masquer_sid(t: &str, sid: &str) -> String {
    if sid.is_empty() {
        t.to_string()
    } else {
        t.replace(sid, "<utilisateur>")
    }
}

/// XML de tâche montré par MCP : SID, racine et dossier de l'exécutable
/// remplacés (ils révéleraient le nom de l'utilisateur).
fn assainir_xml(xml: &str, racine: &Path, sid: &str) -> String {
    let mut x = xml.to_string();
    if !sid.is_empty() {
        x = x.replace(sid, "&lt;utilisateur&gt;");
    }
    for r in [racine.to_path_buf(), sans_prefixe(racine)] {
        let t = r.to_string_lossy().to_string();
        if t.len() > 1 {
            x = x.replace(&t, ".");
        }
    }
    if let Some(d) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        let t = d.to_string_lossy().to_string();
        if t.len() > 1 {
            x = x.replace(&t, "&lt;dossier de syncrust-mcp&gt;");
        }
    }
    x
}

fn date(d: Option<DateTime<Local>>) -> Value {
    d.map_or(Value::Null, |d| {
        json!(d.format("%Y-%m-%dT%H:%M:%S").to_string())
    })
}

/// Profil confiné (outils.rs) et chemin résolu, avec contrôles propres au
/// MCP.
fn profil_planifiable(a: &Value, racine: &Path, cfg: &Config) -> Result<(Profil, PathBuf), String> {
    let (p, chemin) = charger(racine, a, cfg)?;
    if p.planification.is_none() {
        return Err("le profil n'a pas de section [planification]".into());
    }
    if p.elevation == Elevation::Toujours {
        return Err(
            "profil refusé : elevation = \"toujours\" demanderait une tâche élevée, non \
             disponible par MCP"
                .into(),
        );
    }
    Ok((p, chemin))
}

fn config_globale(racine: &Path) -> Result<syncrust_core::ConfigGlobale, String> {
    syncrust_core::ConfigGlobale::charger(&racine.join("data")).map_err(|e| e.to_string())
}

/// Tâche SyncRust du profil `id` dans le dossier de recette.
fn tache_du_profil(pl: &dyn Planificateur, id: &str) -> Result<Option<TacheLue>, String> {
    Ok(gestion::taches_du_profil(pl, DOSSIER_TESTS_MCP, id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .next())
}

/// Profil de la racine lu sans le confinement d'exécution (seul son `id`
/// sert : une tâche se retrouve même si le profil a été rendu inexécutable).
fn profil_brut(a: &Value, racine: &Path) -> Result<(Profil, PathBuf), String> {
    let chemin = resoudre(racine, texte(a, "profil")?)?;
    let p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    Ok((p, chemin))
}

fn id_requis(p: &Profil) -> Result<&str, String> {
    p.id.as_deref()
        .ok_or_else(|| "le profil n'a pas d'identifiant : il n'est pas planifié".to_string())
}

/// Prochaine exécution annoncée, sinon calculée (planificateur en mémoire).
fn prochaine(t: &TacheLue, p: Option<&Profil>) -> Value {
    if t.prochaine_execution.is_some() {
        return date(t.prochaine_execution);
    }
    let Some(pl) = p.and_then(|p| p.planification.as_ref()) else {
        return Value::Null;
    };
    let maintenant = Local::now();
    let fin = maintenant + chrono::Duration::days(3700);
    date(
        syncrust_planif::occurrences(pl, maintenant, fin)
            .ok()
            .and_then(|v| v.into_iter().next()),
    )
}

fn nom_etat(e: EtatDiagnostic) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

/// Profil désigné par le `<Data>` d'une tâche, s'il est dans la racine.
fn profil_de_tache(t: &TacheLue, racine: &Path) -> Option<(Profil, PathBuf)> {
    let d = t.donnees.as_ref()?;
    let chemin = resoudre(racine, d.profil.as_deref()?).ok()?;
    chemin
        .is_file()
        .then(|| Profil::charger(&chemin).ok().map(|p| (p, chemin)))
        .flatten()
}

fn heure_locale(t: &str) -> Result<DateTime<Local>, String> {
    let n = NaiveDateTime::parse_from_str(t.trim(), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(t.trim(), "%Y-%m-%dT%H:%M"))
        .map_err(|_| format!("heure locale illisible : « {t} » (AAAA-MM-JJTHH:MM)"))?;
    Local
        .from_local_datetime(&n)
        .earliest()
        .ok_or_else(|| format!("heure locale inexistante : « {t} »"))
}

// ---------------------------------------------------------------------------
// Outils
// ---------------------------------------------------------------------------

fn tache_xml(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let (mut p, chemin) = charger(racine, a, cfg)?;
    if p.id.is_none() {
        p.id = Some("00000000-0000-4000-8000-000000000000".into());
    }
    let c = compte(a, &p)?;
    if let Some(pl) = p.planification.as_mut() {
        pl.compte = gestion::compte_profil(&c);
    }
    let sid = sid()?;
    let xml = syncrust_planif::generer_xml(
        &p,
        &chemin,
        &cible(racine, &chemin, recepteurs_actifs())?,
        &sid,
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({"xml": assainir_xml(&xml, racine, &sid)}))
}

fn planifier(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let (p0, chemin) = profil_planifiable(a, racine, cfg)?;
    let compte = compte(a, &p0)?;
    let config = config_globale(racine)?;
    let sid = sid()?;
    let cible = cible(racine, &chemin, recepteurs_actifs())?;
    let maintenant = Local::now().naive_local();
    // Contrôles complets avant de toucher au profil (id fictif au besoin).
    let mut essai = p0.clone();
    if essai.id.is_none() {
        essai.id = Some("00000000-0000-4000-8000-000000000000".into());
    }
    let demande = |p: &'_ Profil| -> Result<(), String> {
        gestion::preparer(&gestion::Demande {
            profil: p,
            chemin_profil: &chemin,
            config: Some(&config),
            dossier: DOSSIER_TESTS_MCP,
            cible: &cible,
            sid: &sid,
            compte: &compte,
            maintenant,
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
    };
    demande(&essai)?;
    let plan = planificateur()?;
    let pl = plan.p();
    // Au plus 10 tâches (la tâche remplacée ne compte pas).
    let existantes = pl.lister(DOSSIER_TESTS_MCP).map_err(|e| e.to_string())?;
    let autres = existantes
        .iter()
        .filter(|t| {
            !(p0.id.is_some()
                && t.donnees.as_ref().and_then(|d| d.id.as_deref()) == p0.id.as_deref())
        })
        .count();
    if autres >= TACHES_MAX {
        return Err(format!(
            "au plus {TACHES_MAX} tâches de recette dans {DOSSIER_TESTS_MCP} \
             (syncrust_taches_nettoyer)"
        ));
    }
    // P7 : identifiant inséré en tête du profil (commentaires conservés).
    let mut id_ajoute = false;
    if p0.id.is_none() {
        let texte_profil = std::fs::read_to_string(&chemin).map_err(|e| e.to_string())?;
        let (nouveau, _) = syncrust_core::inserer_id(&texte_profil).map_err(|e| e.to_string())?;
        let tmp = chemin.with_extension("toml.syncrust.tmp");
        std::fs::write(&tmp, nouveau)
            .and_then(|_| std::fs::rename(&tmp, &chemin))
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                e.to_string()
            })?;
        id_ajoute = true;
    }
    let (p, chemin) = charger(racine, a, cfg)?;
    let t = gestion::planifier(
        pl,
        &gestion::Demande {
            profil: &p,
            chemin_profil: &chemin,
            config: Some(&config),
            dossier: DOSSIER_TESTS_MCP,
            cible: &cible,
            sid: &sid,
            compte: &compte,
            maintenant,
        },
    )
    .map_err(|e| e.to_string())?;
    let d = diagnostiquer(&t, Some(&p), &cible).map_err(|e| e.to_string())?;
    Ok(json!({
        "tache": t.chemin,
        "id": p.id,
        "id_ajoute": id_ajoute,
        "etat": nom_etat(d.etat),
        "prochaine_execution": prochaine(&t, Some(&p)),
        "calendrier": p.planification.as_ref().map(syncrust_planif::tache::resume_calendrier),
        "avertissements": p.avertissements_v05(),
    }))
}

fn deplanifier(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let _ = cfg;
    let (p, chemin) = profil_brut(a, racine)?;
    let id = id_requis(&p)?;
    let plan = planificateur()?;
    let v = gestion::deplanifier(plan.p(), DOSSIER_TESTS_MCP, id, &chemin)
        .map_err(|e| e.to_string())?;
    Ok(json!({"supprimees": v}))
}

fn taches(racine: &Path, cfg: &Config) -> Result<Value, String> {
    let _ = cfg;
    let plan = planificateur()?;
    let sid = sid()?;
    let mut v = Vec::new();
    for t in plan
        .p()
        .lister(DOSSIER_TESTS_MCP)
        .map_err(|e| e.to_string())?
    {
        let trouve = profil_de_tache(&t, racine);
        let (diag, manquees) = match &trouve {
            Some((p, chemin)) => {
                let c = cible(racine, chemin, recepteurs_de_tache(&t.xml))?;
                let d = diagnostiquer(&t, Some(p), &c).map_err(|e| e.to_string())?;
                let h = p
                    .id
                    .as_deref()
                    .and_then(|id| syncrust_core::historique::lire(&racine.join("data"), id).ok())
                    .unwrap_or_default();
                let m = gestion::manquees_du_profil(
                    p,
                    syncrust_planif::tache::date_enregistrement(&t.xml),
                    &h,
                    Local::now(),
                )
                .unwrap_or_default();
                (d, m)
            }
            None => {
                // Profil absent (orpheline), illisible, ou tâche étrangère. Un
                // chemin hors de la racine n'est pas lu.
                let profil = t
                    .donnees
                    .as_ref()
                    .and_then(|d| d.profil.as_deref())
                    .filter(|c| resoudre(racine, c).is_ok())
                    .map(gestion::lire_profil_tache);
                let c = CibleAction {
                    exe: PathBuf::new(),
                    dossier_travail: PathBuf::new(),
                    forme: FormeAction::Cli {
                        journaux: None,
                        donnees: None,
                    },
                };
                (
                    gestion::diagnostiquer_profil(&t, profil.as_ref(), &c)
                        .map_err(|e| e.to_string())?,
                    Vec::new(),
                )
            }
        };
        v.push(json!({
            "tache": t.chemin,
            "etat": nom_etat(diag.etat),
            "champs": diag.champs,
            "message": masquer_sid(&diag.message, &sid),
            "profil": trouve.as_ref().map(|(_, c)| relatif(racine, c)),
            "derniere_execution": date(t.derniere_execution),
            "prochaine_execution": prochaine(&t, trouve.as_ref().map(|(p, _)| p)),
            "dernier_resultat": t.dernier_resultat,
            "executions_manquees": manquees.iter().map(|d| d.format("%Y-%m-%dT%H:%M").to_string()).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({"dossier": DOSSIER_TESTS_MCP, "taches": v}))
}

fn tache_executer(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let (p, chemin) = profil_brut(a, racine)?;
    let id = id_requis(&p)?.to_string();
    let attendre = a
        .get("attendre_s")
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .min(ATTENTE_MAX_S);
    let plan = planificateur()?;
    let pl = plan.p();
    let t = tache_du_profil(pl, &id)?.ok_or("aucune tâche pour ce profil (syncrust_planifier)")?;
    let avant = t.derniere_execution;
    pl.executer(&t.chemin).map_err(|e| e.to_string())?;
    // Irréfutable hors Windows (seul le planificateur en mémoire existe).
    #[allow(irrefutable_let_patterns)]
    if let Plan::Memoire(m) = &plan {
        // Planificateur simulé : l'action est faite ici, par le même chemin
        // que `syncrust-mcp --executer`.
        let code = executer_unique(racine, cfg, &relatif(racine, &chemin), "planificateur");
        m.definir_resultat(&t.chemin, code, Local::now())
            .map_err(|e| e.to_string())?;
    }
    let debut = std::time::Instant::now();
    let mut lue = t;
    let mut termine = false;
    loop {
        if let Some(x) = tache_du_profil(pl, &id)? {
            let a_tourne = x.derniere_execution.is_some() && x.derniere_execution != avant;
            let en_cours = matches!(
                x.etat,
                syncrust_planif::EtatTache::EnCours | syncrust_planif::EtatTache::EnFile
            );
            lue = x;
            if a_tourne && !en_cours {
                termine = true;
                break;
            }
        }
        if debut.elapsed().as_secs() >= attendre {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(json!({
        "tache": lue.chemin,
        "termine": termine,
        "dernier_resultat": lue.dernier_resultat,
        "derniere_execution": date(lue.derniere_execution),
        "message": if termine { "exécution terminée" } else { "la tâche n'a pas fini (ou pas démarré) dans le délai" },
    }))
}

fn modifier_externe(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let _ = cfg;
    let (p, _) = profil_brut(a, racine)?;
    let id = id_requis(&p)?.to_string();
    let modification = texte(a, "modification")?;
    let plan = planificateur()?;
    let pl = plan.p();
    let t = tache_du_profil(pl, &id)?.ok_or("aucune tâche pour ce profil")?;
    let compte = if t.xml.contains("<LogonType>S4U</LogonType>") {
        CompteTache::SansMotDePasse
    } else if t.xml.contains("<LogonType>Password</LogonType>") {
        return Err("tâche à mot de passe : modification non disponible par MCP".into());
    } else {
        CompteTache::Connecte
    };
    let remplacer = |xml: &str| -> Result<String, String> {
        match modification {
            "heure" => {
                let i = xml
                    .find("<StartBoundary>")
                    .ok_or("la tâche n'a pas d'heure de début")?
                    + "<StartBoundary>".len();
                let h: u32 = xml
                    .get(i + 11..i + 13)
                    .and_then(|x| x.parse().ok())
                    .ok_or("heure de début illisible")?;
                Ok(format!(
                    "{}{:02}{}",
                    &xml[..i + 11],
                    (h + 1) % 24,
                    &xml[i + 13..]
                ))
            }
            "action" => {
                let i = xml.find("<Command>").ok_or("action absente")? + "<Command>".len();
                let j = xml[i..].find("</Command>").ok_or("action absente")? + i;
                Ok(format!(
                    "{}{}{}",
                    &xml[..i],
                    r"C:\SyncRust-introuvable\syncrust-mcp.exe",
                    &xml[j..]
                ))
            }
            _ => Err("modification attendue : heure, desactiver ou action".into()),
        }
    };
    if modification == "desactiver" {
        pl.activer(&t.chemin, false).map_err(|e| e.to_string())?;
    } else {
        let xml = remplacer(&t.xml)?;
        match &plan {
            Plan::Memoire(m) => m.modifier_xml(&t.chemin, &xml).map_err(|e| e.to_string())?,
            #[cfg(windows)]
            Plan::Windows(w) => {
                w.enregistrer(&t.chemin, &xml, &compte)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    let _ = compte;
    Ok(json!({"tache": t.chemin, "modification": modification}))
}

fn nettoyer() -> Result<Value, String> {
    let plan = planificateur()?;
    let pl = plan.p();
    let mut supprimees = Vec::new();
    let mut gardees = Vec::new();
    for t in pl.lister(DOSSIER_TESTS_MCP).map_err(|e| e.to_string())? {
        if t.donnees.is_some() {
            pl.supprimer(&t.chemin).map_err(|e| e.to_string())?;
            supprimees.push(t.chemin);
        } else {
            gardees.push(t.chemin);
        }
    }
    pl.supprimer_dossier_si_vide(DOSSIER_TESTS_MCP)
        .map_err(|e| e.to_string())?;
    pl.supprimer_dossier_si_vide(r"\SyncRust")
        .map_err(|e| e.to_string())?;
    Ok(json!({"supprimees": supprimees, "etrangeres_gardees": gardees}))
}

fn manquees(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let (p, _) = charger(racine, a, cfg)?;
    let id = id_requis(&p)?.to_string();
    let pl = p
        .planification
        .as_ref()
        .ok_or("le profil n'a pas de section [planification]")?;
    let maintenant = match a.get("maintenant").and_then(Value::as_str) {
        Some(t) => heure_locale(t)?,
        None => Local::now(),
    };
    let h =
        syncrust_core::historique::lire(&racine.join("data"), &id).map_err(|e| e.to_string())?;
    let (depuis, base) = match a.get("depuis").and_then(Value::as_str) {
        Some(t) => (Some(heure_locale(t)?), "depuis"),
        None => {
            let enregistree = if cfg.autoriser_planificateur {
                planificateur()
                    .ok()
                    .and_then(|plan| tache_du_profil(plan.p(), &id).ok().flatten())
                    .and_then(|t| syncrust_planif::tache::date_enregistrement(&t.xml))
                    .and_then(|d| Local.from_local_datetime(&d).earliest())
            } else {
                None
            };
            match enregistree {
                Some(d) => (Some(d), "enregistrement"),
                None => (h.iter().map(|e| e.debut).min(), "historique"),
            }
        }
    };
    let v = match depuis {
        Some(d) => syncrust_planif::manquees(pl, &h, d, maintenant).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    Ok(json!({
        "manquees": v.iter().map(|d| d.format("%Y-%m-%dT%H:%M").to_string()).collect::<Vec<_>>(),
        "depuis": date(depuis),
        "base": base,
        "maintenant": date(Some(maintenant)),
    }))
}

// ---------------------------------------------------------------------------
// Mode exécution unique (`syncrust-mcp --executer`)
// ---------------------------------------------------------------------------

/// Écrit un journal d'échec à côté du profil (erreur survenue avant le
/// journal du moteur : profil refusé par le confinement, illisible…).
fn journal_echec(racine: &Path, profil_relatif: &str, message: &str, d: &Declenchement) {
    let (dossier, base) = match resoudre(racine, profil_relatif) {
        Ok(c) => (
            c.parent().unwrap_or(racine).join("journaux"),
            c.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "profil".into()),
        ),
        Err(_) => (racine.join("data").join("journaux"), "lancement".into()),
    };
    let entete = Entete::nouveau(&base, None, "", false, d.clone());
    let options = syncrust_core::OptionsJournal {
        html: false,
        ..Default::default()
    };
    if let Ok(mut j) = Journal::ouvrir(
        &dossier,
        &base,
        &formater_compact(&Local::now()),
        entete,
        &options,
    ) {
        j.erreur(message.trim_end());
        let _ = j.terminer(Fin::nouveau(2, 0, Value::Null));
    }
}

/// Exécution unique d'un profil de la racine, avec le confinement du
/// serveur (P15) : rend le code de sortie (0 à 3).
pub fn executer_unique(
    racine: &Path,
    cfg: &Config,
    profil_relatif: &str,
    declencheur: &str,
) -> i32 {
    let d = Declenchement::depuis_argument(declencheur).unwrap_or(Declenchement::Planificateur);
    let formes = crate::outils::formes_racine(racine);
    let echec = |m: &str| {
        let m = crate::outils::assainir_texte(&formes, m);
        journal_echec(racine, profil_relatif, &m, &d);
        eprintln!("Erreur : {m}");
        2
    };
    let a = json!({"profil": profil_relatif});
    let (p, chemin) = match charger(racine, &a, cfg) {
        Ok(x) => x,
        Err(e) => return echec(&e),
    };
    let dossier = chemin.parent().unwrap_or(racine).join("journaux");
    if let Err(e) = std::fs::create_dir_all(&dossier) {
        return echec(&e.to_string());
    }
    let mut options = match options_lancement(racine, cfg, false) {
        Ok(o) => o,
        Err(e) => return echec(&e),
    };
    options.declencheur = d.clone();
    let minutes = p
        .planification
        .as_ref()
        .map(|x| x.duree_max_min)
        .unwrap_or(0);
    if minutes > 0 {
        options.echeance = Some(
            std::time::Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60),
        );
    }
    match lancer_avec_options(&p, false, &dossier, &options) {
        Ok(r) => code_retour(&r),
        Err(e) => echec(&e.to_string()),
    }
}
