//! Relecture et diagnostic d'une tâche, purs (`PLAN_v0.5.md` §5.2).
//!
//! Le Planificateur reformate le XML qu'on lui donne (ordre, espaces, valeurs
//! par défaut explicites, secondes, durées `PT0H45M0S`…). La comparaison porte
//! donc sur des champs **normalisés** ([`ChampsTache`]) : le XML relu et le XML
//! recalculé depuis le profil passent par le même analyseur.

use super::xml::{generer_xml, generer_xml_veille};
use super::{
    CibleAction, Diagnostic, DonneesSyncRust, EtatDiagnostic, FormeAction, GenreTache, TacheLue,
};
use chrono::NaiveDateTime;
use roxmltree::{Document, Node};
use std::path::Path;
use syncrust_core::{Erreur, Profil, Result};

/// Champs normalisés d'une tâche, comparés par [`diagnostiquer`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChampsTache {
    /// Un texte canonique par déclencheur (type, bornes, répétition,
    /// calendrier, délai, utilisateur).
    pub declencheurs: Vec<String>,
    /// `UserId` du principal.
    pub utilisateur: String,
    /// `LogonType` du principal.
    pub connexion: String,
    /// `RunLevel` du principal.
    pub niveau: String,
    /// Réglages comparés (`nom=valeur`), valeurs par défaut du schéma
    /// appliquées.
    pub reglages: Vec<String>,
    /// `Enabled` de la tâche.
    pub actif: bool,
    /// Exécutable, arguments et dossier de travail de chaque action `Exec`.
    pub actions: Vec<(String, String, String)>,
    /// Date d'enregistrement (`RegistrationInfo/Date`), si présente.
    pub enregistree: Option<NaiveDateTime>,
}

fn enfant<'a, 'i>(n: Node<'a, 'i>, nom: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == nom)
}

fn texte_enfant(n: Node<'_, '_>, nom: &str) -> Option<String> {
    enfant(n, nom).map(|c| c.text().unwrap_or("").trim().to_string())
}

fn booleen(v: Option<String>, defaut: bool) -> bool {
    match v.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("true") | Some("1") => true,
        Some("false") | Some("0") => false,
        _ => defaut,
    }
}

/// Durée ISO 8601 (`P1DT2H3M4S`, `PT45M`, `PT0S`) en secondes ; `None` si
/// illisible.
pub fn duree_secondes(texte: &str) -> Option<u64> {
    let t = texte.trim().strip_prefix('P')?;
    let mut total: u64 = 0;
    let mut nombre = String::new();
    let mut temps = false;
    for c in t.chars() {
        match c {
            'T' => temps = true,
            '0'..='9' | '.' => nombre.push(c),
            u => {
                let v: f64 = nombre.parse().ok()?;
                nombre.clear();
                let facteur = match (u, temps) {
                    ('Y', false) => 365 * 86_400,
                    ('M', false) => 30 * 86_400,
                    ('W', false) => 7 * 86_400,
                    ('D', false) => 86_400,
                    ('H', true) => 3_600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
                total = total.checked_add((v * facteur as f64).round() as u64)?;
            }
        }
    }
    nombre.is_empty().then_some(total)
}

fn duree_norm(v: Option<String>, defaut: &str) -> String {
    let v = v.filter(|x| !x.is_empty()).unwrap_or_else(|| defaut.into());
    duree_secondes(&v).map_or(v, |s| format!("{s}s"))
}

/// Date d'un `StartBoundary` normalisée à la minute ; un éventuel fuseau
/// (`Z`, `+01:00`) est gardé (une tâche « synchronisée entre fuseaux » est
/// différente).
fn date_norm(v: &str) -> String {
    let v = v.trim();
    if v.len() < 16 || !v.is_char_boundary(16) {
        return v.to_string();
    }
    let (tete, reste) = v.split_at(16);
    let reste = reste.trim_start_matches(|c: char| c == ':' || c == '.' || c.is_ascii_digit());
    format!("{tete}{reste}")
}

/// Date d'enregistrement d'un XML de tâche (`RegistrationInfo/Date`), sans
/// fuseau.
pub fn date_enregistrement(xml: &str) -> Option<NaiveDateTime> {
    analyser(xml).ok()?.enregistree
}

fn liste_enfants(n: Option<Node<'_, '_>>) -> String {
    let mut v: Vec<String> = n
        .map(|n| {
            n.children()
                .filter(|c| c.is_element())
                .map(
                    |c| match c.text().map(str::trim).filter(|t| !t.is_empty()) {
                        Some(t) => t.to_string(),
                        None => c.tag_name().name().to_string(),
                    },
                )
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v.join(",")
}

fn declencheur(n: Node<'_, '_>) -> String {
    let nom = n.tag_name().name();
    let mut p = vec![nom.to_string()];
    if let Some(d) = texte_enfant(n, "StartBoundary") {
        p.push(format!("debut={}", date_norm(&d)));
    }
    if let Some(d) = texte_enfant(n, "EndBoundary") {
        p.push(format!("fin={}", date_norm(&d)));
    }
    p.push(format!(
        "actif={}",
        booleen(texte_enfant(n, "Enabled"), true)
    ));
    if let Some(r) = enfant(n, "Repetition") {
        let intervalle = duree_norm(texte_enfant(r, "Interval"), "PT0S");
        if intervalle != "0s" {
            p.push(format!(
                "repetition={intervalle}/{}/{}",
                duree_norm(texte_enfant(r, "Duration"), "PT0S"),
                booleen(texte_enfant(r, "StopAtDurationEnd"), false)
            ));
        }
    }
    let delai = duree_norm(texte_enfant(n, "Delay"), "PT0S");
    if delai != "0s" {
        p.push(format!("delai={delai}"));
    }
    if let Some(u) = texte_enfant(n, "UserId") {
        p.push(format!("utilisateur={}", u.to_ascii_uppercase()));
    }
    if let Some(s) = enfant(n, "ScheduleByDay") {
        p.push(format!(
            "jours/{}",
            texte_enfant(s, "DaysInterval").unwrap_or_else(|| "1".into())
        ));
    }
    if let Some(s) = enfant(n, "ScheduleByWeek") {
        p.push(format!(
            "semaines/{}/{}",
            texte_enfant(s, "WeeksInterval").unwrap_or_else(|| "1".into()),
            liste_enfants(enfant(s, "DaysOfWeek"))
        ));
    }
    if let Some(s) = enfant(n, "ScheduleByMonth") {
        p.push(format!(
            "mois/{}/{}",
            liste_enfants(enfant(s, "DaysOfMonth")),
            liste_enfants(enfant(s, "Months"))
        ));
    }
    if let Some(s) = enfant(n, "ScheduleByMonthDayOfWeek") {
        p.push(format!(
            "mois-semaine/{}/{}/{}",
            liste_enfants(enfant(s, "Weeks")),
            liste_enfants(enfant(s, "DaysOfWeek")),
            liste_enfants(enfant(s, "Months"))
        ));
    }
    p.join(";")
}

/// Analyse un XML de tâche en champs normalisés.
pub fn analyser(xml: &str) -> Result<ChampsTache> {
    let doc = Document::parse(xml)
        .map_err(|e| Erreur::Planification(format!("XML de tâche illisible : {e}")))?;
    let tache = doc.root_element();
    let mut c = ChampsTache::default();
    if let Some(r) = enfant(tache, "RegistrationInfo") {
        c.enregistree = texte_enfant(r, "Date").and_then(|d| {
            let d = d.get(..19).unwrap_or(&d).to_string();
            NaiveDateTime::parse_from_str(&d, "%Y-%m-%dT%H:%M:%S").ok()
        });
    }
    if let Some(t) = enfant(tache, "Triggers") {
        c.declencheurs = t
            .children()
            .filter(|n| n.is_element())
            .map(declencheur)
            .collect();
    }
    if let Some(p) = enfant(tache, "Principals").and_then(|p| enfant(p, "Principal")) {
        c.utilisateur = texte_enfant(p, "UserId")
            .unwrap_or_default()
            .to_ascii_uppercase();
        c.connexion = texte_enfant(p, "LogonType").unwrap_or_default();
        c.niveau = texte_enfant(p, "RunLevel").unwrap_or_else(|| "LeastPrivilege".into());
    }
    let s = enfant(tache, "Settings");
    let lire = |nom: &str| s.and_then(|s| texte_enfant(s, nom));
    c.actif = booleen(lire("Enabled"), true);
    c.reglages = vec![
        format!(
            "MultipleInstancesPolicy={}",
            lire("MultipleInstancesPolicy").unwrap_or_else(|| "IgnoreNew".into())
        ),
        format!(
            "DisallowStartIfOnBatteries={}",
            booleen(lire("DisallowStartIfOnBatteries"), true)
        ),
        format!(
            "StopIfGoingOnBatteries={}",
            booleen(lire("StopIfGoingOnBatteries"), true)
        ),
        format!(
            "AllowHardTerminate={}",
            booleen(lire("AllowHardTerminate"), true)
        ),
        format!(
            "StartWhenAvailable={}",
            booleen(lire("StartWhenAvailable"), false)
        ),
        format!("WakeToRun={}", booleen(lire("WakeToRun"), false)),
        format!(
            "ExecutionTimeLimit={}",
            duree_norm(lire("ExecutionTimeLimit"), "PT72H")
        ),
    ];
    if let Some(a) = enfant(tache, "Actions") {
        c.actions = a
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "Exec")
            .map(|e| {
                (
                    texte_enfant(e, "Command")
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_lowercase(),
                    texte_enfant(e, "Arguments").unwrap_or_default(),
                    texte_enfant(e, "WorkingDirectory")
                        .unwrap_or_default()
                        .trim_end_matches('\\')
                        .to_lowercase(),
                )
            })
            .collect();
    }
    Ok(c)
}

/// Deux chemins Windows désignent-ils le même fichier (casse et séparateurs
/// ignorés) ?
pub fn memes_chemins(a: &str, b: &str) -> bool {
    let n = |s: &str| {
        let s = s.replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        s.trim_end_matches('\\').to_lowercase()
    };
    n(a) == n(b)
}

fn diag(etat: EtatDiagnostic, champs: Vec<String>, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        etat,
        champs,
        message: message.into(),
    }
}

/// La tâche appartient-elle à une autre installation de SyncRust ? Vrai si son
/// exécutable, dans un autre dossier que `exe`, existe encore : la tâche
/// fonctionne et ne doit pas être détournée. Un exécutable disparu (clé USB
/// qui a changé de lettre, dossier déplacé) ou remplacé dans le même dossier
/// (`syncrust.exe` par `syncrustw.exe`) n'est qu'un chemin obsolète.
pub fn autre_installation(donnees: &DonneesSyncRust, exe: &Path) -> bool {
    let dossier = |c: &str| {
        c.rfind(['\\', '/'])
            .map(|i| c[..i].to_string())
            .unwrap_or_default()
    };
    let exe = exe.to_string_lossy();
    !memes_chemins(&dossier(&donnees.exe), &dossier(&exe)) && Path::new(&donnees.exe).is_file()
}

fn diag_autre_installation(donnees: &DonneesSyncRust) -> Diagnostic {
    diag(
        EtatDiagnostic::AutreInstallation,
        vec!["exe".into()],
        format!(
            "tâche d'une autre installation de SyncRust ({}), laissée telle quelle ; pour la \
             reprendre ici, supprimez-la depuis cette installation puis replanifiez",
            donnees.exe
        ),
    )
}

/// Date OLE (jours depuis le 30/12/1899, heure locale) lue dans le
/// Planificateur. `None` pour « jamais » : 0, ou le 30/11/1999 que Windows rend
/// comme dernière exécution d'une tâche qui n'a jamais tourné.
#[cfg(any(windows, test))]
pub(super) fn date_ole(d: f64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::{Datelike, TimeZone};
    if !d.is_finite() || !(1.0..2_958_466.0).contains(&d) {
        return None;
    }
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let n = base + chrono::Duration::milliseconds((d * 86_400_000.0).round() as i64);
    (n.year() >= 2000)
        .then(|| chrono::Local.from_local_datetime(&n).earliest())
        .flatten()
}

/// Diagnostic d'une tâche relue : `profil` est le profil désigné par son
/// `<Data>` (absent : `None`), chargé depuis son chemin actuel
/// (`chemin_fichier`), `cible` l'action attendue. La comparaison porte sur des
/// champs normalisés, jamais sur le texte XML brut.
///
/// Ordre des contrôles : `etrangere`, `orpheline`, `autre_installation`,
/// `chemin_obsolete`, `a_mettre_a_jour`, `modifiee`, `desactivee`, `ok`.
///
/// Écart au plan §9 (qui rendait `Diagnostic`) : `Result`, pour un XML
/// illisible.
pub fn diagnostiquer(
    t: &TacheLue,
    profil: Option<&Profil>,
    cible: &CibleAction,
) -> Result<Diagnostic> {
    let Some(donnees) = t
        .donnees
        .clone()
        .or_else(|| DonneesSyncRust::depuis_xml(&t.xml))
    else {
        return Ok(diag(
            EtatDiagnostic::Etrangere,
            vec![],
            "tâche sans données SyncRust : jamais modifiée ni supprimée",
        ));
    };
    if donnees.genre == GenreTache::Veille {
        return diagnostiquer_veille(t, &donnees, cible);
    }
    let Some(profil) = profil else {
        return Ok(diag(
            EtatDiagnostic::Orpheline,
            vec![],
            "profil introuvable",
        ));
    };
    if profil.id.is_none() || profil.id != donnees.id {
        return Ok(diag(
            EtatDiagnostic::Orpheline,
            vec![],
            "le profil trouvé n'a pas le même identifiant",
        ));
    }
    let Some(pl) = profil.planification.as_ref() else {
        return Ok(diag(
            EtatDiagnostic::Orpheline,
            vec![],
            "le profil n'a plus de section [planification]",
        ));
    };
    let exe = cible.exe.to_string_lossy();
    let chemin_profil = profil.chemin_fichier.as_deref().unwrap_or(Path::new(""));
    let profil_ok = donnees
        .profil
        .as_deref()
        .is_some_and(|d| memes_chemins(d, &chemin_profil.to_string_lossy()));
    let exe_ok = memes_chemins(&donnees.exe, &exe);
    if autre_installation(&donnees, &cible.exe) {
        return Ok(diag_autre_installation(&donnees));
    }
    if !exe_ok || !profil_ok {
        let mut champs = Vec::new();
        if !exe_ok {
            champs.push("exe".to_string());
        }
        if !profil_ok {
            champs.push("profil".to_string());
        }
        return Ok(diag(
            EtatDiagnostic::CheminObsolete,
            champs,
            "chemin de l'exécutable ou du profil changé (clé USB déplacée ?) : \
             `syncrust taches reparer`",
        ));
    }
    let empreinte = super::xml::empreinte_planification(profil)?;
    if donnees.empreinte.as_deref() != Some(empreinte.as_str()) {
        return Ok(diag(
            EtatDiagnostic::AMettreAJour,
            vec![],
            "la section [planification] du profil a changé depuis l'enregistrement : \
             `syncrust planifier` ou `syncrust taches reparer`",
        ));
    }
    let lue = analyser(&t.xml)?;
    let attendue = analyser(&generer_xml(
        profil,
        chemin_profil,
        cible,
        if lue.utilisateur.is_empty() {
            "?"
        } else {
            &lue.utilisateur
        },
    )?)?;
    let mut champs = champs_differents(&lue, &attendue);
    if !champs.is_empty() {
        if lue.actif != attendue.actif {
            champs.push("actif".to_string());
        }
        let m = format!(
            "tâche modifiée hors de SyncRust ({}) : `syncrust planifier` la remet à l'identique",
            champs.join(", ")
        );
        return Ok(diag(EtatDiagnostic::Modifiee, champs, m));
    }
    if lue.actif != pl.actif {
        let m = if pl.actif {
            "tâche désactivée hors de SyncRust alors que le profil a actif = true"
        } else {
            "tâche active alors que le profil a actif = false"
        };
        return Ok(diag(EtatDiagnostic::Desactivee, vec!["actif".into()], m));
    }
    Ok(diag(EtatDiagnostic::Ok, vec![], "ok"))
}

/// Déclencheurs égaux ? Windows peut rendre l'utilisateur d'un `LogonTrigger`
/// sous forme de nom (`MACHINE\nom`) au lieu du SID enregistré : il n'est
/// comparé que si les deux côtés donnent un SID.
fn memes_declencheurs(a: &[String], b: &[String]) -> bool {
    const CHAMP: &str = "utilisateur=";
    let nom = |d: &str| {
        d.split(';')
            .find_map(|c| c.strip_prefix(CHAMP))
            .is_some_and(|u| !u.starts_with("S-1-"))
    };
    let sans = |d: &str| {
        d.split(';')
            .filter(|c| !c.starts_with(CHAMP))
            .collect::<Vec<_>>()
            .join(";")
    };
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            if nom(x) || nom(y) {
                sans(x) == sans(y)
            } else {
                x == y
            }
        })
}

/// Champs qui diffèrent entre la tâche relue et la tâche attendue.
fn champs_differents(lue: &ChampsTache, attendue: &ChampsTache) -> Vec<String> {
    [
        (
            "declencheur",
            !memes_declencheurs(&lue.declencheurs, &attendue.declencheurs),
        ),
        ("compte", lue.connexion != attendue.connexion),
        ("niveau", lue.niveau != attendue.niveau),
        ("reglages", lue.reglages != attendue.reglages),
        ("action", lue.actions != attendue.actions),
    ]
    .into_iter()
    .filter(|(_, d)| *d)
    .map(|(n, _)| n.to_string())
    .collect()
}

/// Diagnostic de la tâche de la veille (§5.6) : exécutable déplacé, tâche
/// modifiée ou désactivée. `--donnees` (choix de l'installation) n'est pas
/// comparé.
fn diagnostiquer_veille(
    t: &TacheLue,
    donnees: &DonneesSyncRust,
    cible: &CibleAction,
) -> Result<Diagnostic> {
    if autre_installation(donnees, &cible.exe) {
        return Ok(diag_autre_installation(donnees));
    }
    if !memes_chemins(&donnees.exe, &cible.exe.to_string_lossy()) {
        return Ok(diag(
            EtatDiagnostic::CheminObsolete,
            vec!["exe".into()],
            "tâche de la veille : chemin de l'exécutable changé (clé USB déplacée ?) : \
             `syncrust veille installer`",
        ));
    }
    let lue = analyser(&t.xml)?;
    let mut attendue = analyser(&generer_xml_veille(
        &CibleAction {
            forme: FormeAction::Veille { donnees: None },
            ..cible.clone()
        },
        if lue.utilisateur.is_empty() {
            "?"
        } else {
            &lue.utilisateur
        },
    )?)?;
    if let ([(_, a, _)], [(_, b, _)]) = (lue.actions.as_slice(), attendue.actions.as_mut_slice()) {
        if a.starts_with("veille --donnees ") {
            *b = a.clone();
        }
    }
    let champs = champs_differents(&lue, &attendue);
    if !champs.is_empty() {
        let m = format!(
            "tâche de la veille modifiée hors de SyncRust ({}) : `syncrust veille installer` la \
             remet à l'identique",
            champs.join(", ")
        );
        return Ok(diag(EtatDiagnostic::Modifiee, champs, m));
    }
    if !lue.actif {
        return Ok(diag(
            EtatDiagnostic::Desactivee,
            vec!["actif".into()],
            "tâche de la veille désactivée hors de SyncRust",
        ));
    }
    Ok(diag(EtatDiagnostic::Ok, vec![], "tâche de la veille"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durees_iso() {
        assert_eq!(duree_secondes("PT45M"), Some(2700));
        assert_eq!(duree_secondes("PT0H45M0S"), Some(2700));
        assert_eq!(duree_secondes("P1DT1S"), Some(86_401));
        assert_eq!(duree_secondes("PT0S"), Some(0));
        assert_eq!(duree_secondes("45M"), None);
        assert_eq!(duree_secondes("PT4"), None);
    }

    #[test]
    fn date_ole_jamais_executee() {
        // 30/11/1999 : « jamais » pour Windows.
        assert_eq!(date_ole(36_494.0), None);
        assert_eq!(date_ole(0.0), None);
        assert_eq!(date_ole(f64::NAN), None);
        assert_eq!(date_ole(1e300), None);
        let d = date_ole(46_370.5).unwrap();
        assert_eq!(d.format("%Y-%m-%d %H:%M").to_string(), "2026-12-14 12:00");
    }

    #[test]
    fn dates_normalisees() {
        assert_eq!(date_norm("2027-01-04T21:30:00"), "2027-01-04T21:30");
        assert_eq!(date_norm("2027-01-04T21:30"), "2027-01-04T21:30");
        assert_eq!(
            date_norm("2027-01-04T21:30:00.000+01:00"),
            "2027-01-04T21:30+01:00"
        );
        assert_eq!(date_norm("2027-01-04T21:30:00Z"), "2027-01-04T21:30Z");
    }

    #[test]
    fn utilisateur_du_declencheur_sid_ou_nom() {
        let d = |u: &str| vec![format!("LogonTrigger;actif=true;utilisateur={u};delai=60s")];
        assert!(memes_declencheurs(&d("S-1-5-21-1"), &d("S-1-5-21-1")));
        assert!(!memes_declencheurs(&d("S-1-5-21-1"), &d("S-1-5-21-2")));
        assert!(memes_declencheurs(&d("PC\\NOM"), &d("S-1-5-21-1")));
        assert!(!memes_declencheurs(
            &d("PC\\NOM"),
            &["LogonTrigger;actif=true".to_string()]
        ));
    }

    #[test]
    fn chemins_comparables() {
        assert!(memes_chemins(r"C:\A\b.toml", r"c:/a/B.TOML"));
        assert!(memes_chemins(r"\\?\C:\A", r"C:\a\"));
        assert!(!memes_chemins(r"E:\p.toml", r"F:\p.toml"));
    }
}
