//! Génération du XML de tâche (schéma 1.3), pure (`PLAN_v0.5.md` §5.2).
//!
//! - Déclencheurs : `CalendarTrigger` (quotidien, hebdomadaire, mensuel),
//!   `TimeTrigger` (une fois) ou `LogonTrigger` (ouverture de session), avec
//!   `Repetition` si demandée. `StartBoundary` est en heure locale **sans**
//!   fuseau : l'heure suit les changements d'heure.
//! - Principal : SID de l'utilisateur, `InteractiveToken`, `Password` ou `S4U`,
//!   `HighestAvailable` seulement si le profil exige l'élévation.
//! - Réglages : `IgnoreNew` toujours ; rattrapage, réveil, secteur, filet de
//!   durée (`duree_max_min` + 15 min).
//! - Action : exécutable absolu, arguments construits sans interpolation de
//!   texte libre (guillemets selon `CommandLineToArgvW`, refus de `"` et des
//!   sauts de ligne).
//! - `<Data>` : JSON [`DonneesSyncRust`] (identifiant, profil, exécutable,
//!   empreinte de la planification).
//!
//! Toutes les valeurs sont échappées.

use super::{CibleAction, DonneesSyncRust, FormeAction, GenreTache};
use chrono::{NaiveDateTime, Timelike};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::Path;
use syncrust_core::profil_v05::{JourDuMois, JourSemaine, Mois, SemaineDuMois};
use syncrust_core::{
    CompteProfil, Elevation, Erreur, Planification, Profil, Result, TypePlanification,
};

/// Préfixe des tâches rangées à la racine de la bibliothèque (P3,
/// `[planificateur] dossier = '\'`).
pub const PREFIXE_RACINE: &str = "SyncRust - ";

/// Longueur maximale du nom assaini d'un profil dans le nom de tâche.
const NOM_MAX: usize = 200;

/// Nom de la tâche d'ouverture de session de la veille (§5.6). Sans
/// identifiant entre parenthèses : jamais le nom d'une tâche de profil.
const NOM_VEILLE: &str = "Veille";

fn refus(m: impl Into<String>) -> Erreur {
    Erreur::Planification(m.into())
}

/// Échappe un texte pour un nœud ou un attribut XML. Les caractères de
/// contrôle interdits par XML 1.0 sont remplacés par une espace.
pub fn echapper(texte: &str) -> String {
    let mut s = String::with_capacity(texte.len());
    for c in texte.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            '\'' => s.push_str("&apos;"),
            '\t' | '\n' | '\r' => s.push(c),
            c if (c as u32) < 0x20 => s.push(' '),
            c => s.push(c),
        }
    }
    s
}

/// Nom du profil utilisable dans un nom de tâche : `\ / : * ? " < > |` et
/// caractères de contrôle remplacés par `_`, au plus 200 caractères, jamais
/// vide.
pub fn assainir_nom(nom: &str) -> String {
    let s: String = nom
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(NOM_MAX)
        .collect();
    let s = s.trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        "profil".to_string()
    } else {
        s
    }
}

/// Identifiant du profil, exigé pour planifier (inséré par `planifier`, P7).
pub fn id_du_profil(p: &Profil) -> Result<&str> {
    match p.id.as_deref() {
        Some(id) if syncrust_core::profil_v05::id_valide(id) => Ok(id),
        Some(_) => Err(refus("identifiant de profil invalide")),
        None => Err(refus(
            "le profil n'a pas d'identifiant (clé « id ») : `syncrust planifier` l'ajoute \
             après confirmation",
        )),
    }
}

/// Nom de la tâche d'un profil : `<nom assaini> (<8 premiers caractères de
/// l'id>)`.
pub fn nom_tache(p: &Profil) -> Result<String> {
    let id = id_du_profil(p)?;
    let court: String = id.chars().take(8).collect();
    Ok(format!("{} ({court})", assainir_nom(&p.nom)))
}

/// Chemin complet de la tâche d'un profil dans `dossier` (`\SyncRust` par
/// défaut). À la racine (`\`), le nom reçoit le préfixe `SyncRust - ` (P3).
pub fn chemin_tache(dossier: &str, p: &Profil) -> Result<String> {
    let dossier = normaliser_dossier(dossier)?;
    let nom = nom_tache(p)?;
    Ok(if dossier == "\\" {
        format!("\\{PREFIXE_RACINE}{nom}")
    } else {
        format!("{dossier}\\{nom}")
    })
}

/// Chemin complet de la tâche de la veille dans `dossier` (`\SyncRust\Veille`
/// par défaut, `\SyncRust - Veille` à la racine).
pub fn chemin_tache_veille(dossier: &str) -> Result<String> {
    let dossier = normaliser_dossier(dossier)?;
    Ok(if dossier == "\\" {
        format!("\\{PREFIXE_RACINE}{NOM_VEILLE}")
    } else {
        format!("{dossier}\\{NOM_VEILLE}")
    })
}

/// Dossier de la bibliothèque des tâches, normalisé : commence par `\`, sans
/// `\` final (sauf la racine), sans composant vide, `.` ni `..`.
pub fn normaliser_dossier(dossier: &str) -> Result<String> {
    let d = dossier.trim();
    if !d.starts_with('\\') {
        return Err(refus(format!(
            "dossier du Planificateur invalide : « {d} » (attendu : \\SyncRust)"
        )));
    }
    let composants: Vec<&str> = d.split('\\').skip(1).filter(|c| !c.is_empty()).collect();
    for c in &composants {
        if *c == "." || *c == ".." || c.chars().any(|x| x.is_control() || "/:*?\"<>|".contains(x)) {
            return Err(refus(format!(
                "dossier du Planificateur invalide : « {d} »"
            )));
        }
    }
    Ok(if composants.is_empty() {
        "\\".to_string()
    } else {
        format!("\\{}", composants.join("\\"))
    })
}

/// Empreinte SHA-256 (hexadécimal) de la planification normalisée et du
/// niveau d'exécution : change dès que `[planification]` ou `elevation`
/// change (diagnostic `a_mettre_a_jour`).
pub fn empreinte_planification(p: &Profil) -> Result<String> {
    let pl = p
        .planification
        .as_ref()
        .ok_or_else(|| refus("le profil n'a pas de section [planification]"))?;
    let json = serde_json::to_string(&(pl, niveau(p)))
        .map_err(|e| refus(format!("empreinte de la planification impossible : {e}")))?;
    let h = Sha256::digest(json.as_bytes());
    Ok(h.iter().fold(String::new(), |mut s, o| {
        let _ = write!(s, "{o:02x}");
        s
    }))
}

/// Niveau d'exécution de la tâche.
fn niveau(p: &Profil) -> &'static str {
    if p.elevation == Elevation::Toujours {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    }
}

/// Type d'ouverture de session du principal.
pub fn type_connexion(c: CompteProfil) -> &'static str {
    match c {
        CompteProfil::Connecte => "InteractiveToken",
        CompteProfil::MotDePasse => "Password",
        CompteProfil::SansMotDePasse => "S4U",
    }
}

/// Un argument entre guillemets selon les règles de `CommandLineToArgvW` :
/// les `\` qui précèdent le guillemet fermant sont doublés. Refuse `"`, les
/// sauts de ligne et le caractère nul (jamais d'interpolation de texte libre).
pub fn guillemets(arg: &str) -> Result<String> {
    if arg.contains(['"', '\n', '\r', '\0']) {
        return Err(refus(format!(
            "argument refusé dans l'action de la tâche (guillemet ou saut de ligne) : « {} »",
            arg.replace(['\n', '\r', '\0'], " ")
        )));
    }
    let fin = arg.len() - arg.trim_end_matches('\\').len();
    Ok(format!("\"{arg}{}\"", "\\".repeat(fin)))
}

/// Option de ligne de commande sans guillemets si elle est simple (`--x`,
/// `valeur`), entre guillemets sinon.
fn argument_simple(arg: &str) -> Result<String> {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.=:/".contains(c))
    {
        Ok(arg.to_string())
    } else {
        guillemets(arg)
    }
}

fn texte_chemin(p: &Path) -> Result<String> {
    p.to_str()
        .map(str::to_string)
        .ok_or_else(|| refus("chemin non représentable en Unicode"))
}

/// Arguments de l'action de la tâche (`PLAN_v0.5.md` §5.2 et P15).
pub fn arguments_action(cible: &CibleAction, chemin_profil: &Path) -> Result<String> {
    let mut a = Vec::new();
    match &cible.forme {
        FormeAction::Cli { journaux, donnees } => {
            a.push("run".to_string());
            a.push(guillemets(&texte_chemin(chemin_profil)?)?);
            a.push("--declencheur".into());
            a.push("planificateur".into());
            if let Some(j) = journaux {
                a.push("--journaux".into());
                a.push(guillemets(&texte_chemin(j)?)?);
            }
            if let Some(d) = donnees {
                a.push("--donnees".into());
                a.push(guillemets(&texte_chemin(d)?)?);
            }
        }
        FormeAction::Mcp {
            racine,
            options,
            profil_relatif,
        } => {
            a.push("--racine".into());
            a.push(guillemets(&texte_chemin(racine)?)?);
            for o in options {
                a.push(argument_simple(o)?);
            }
            a.push("--executer".into());
            a.push(guillemets(profil_relatif)?);
            a.push("--declencheur".into());
            a.push("planificateur".into());
        }
        FormeAction::Veille { donnees } => {
            a.push("veille".into());
            if let Some(d) = donnees {
                a.push("--donnees".into());
                a.push(guillemets(&texte_chemin(d)?)?);
            }
        }
    }
    Ok(a.join(" "))
}

fn date_xml(d: &NaiveDateTime) -> String {
    d.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Durée ISO 8601 en minutes (`PT0S` pour zéro).
pub fn duree_minutes(min: u32) -> String {
    if min == 0 {
        "PT0S".into()
    } else {
        format!("PT{min}M")
    }
}

fn nom_jour(j: JourSemaine) -> &'static str {
    match j {
        JourSemaine::Lun => "Monday",
        JourSemaine::Mar => "Tuesday",
        JourSemaine::Mer => "Wednesday",
        JourSemaine::Jeu => "Thursday",
        JourSemaine::Ven => "Friday",
        JourSemaine::Sam => "Saturday",
        JourSemaine::Dim => "Sunday",
    }
}

const MOIS: [(Mois, &str); 12] = [
    (Mois::Jan, "January"),
    (Mois::Fev, "February"),
    (Mois::Mar, "March"),
    (Mois::Avr, "April"),
    (Mois::Mai, "May"),
    (Mois::Juin, "June"),
    (Mois::Juil, "July"),
    (Mois::Aou, "August"),
    (Mois::Sep, "September"),
    (Mois::Oct, "October"),
    (Mois::Nov, "November"),
    (Mois::Dec, "December"),
];

fn jours_xml(jours: &[JourSemaine]) -> String {
    let mut j = jours.to_vec();
    j.sort();
    j.dedup();
    let mut s = String::from("<DaysOfWeek>");
    for x in j {
        let _ = write!(s, "<{} />", nom_jour(x));
    }
    s.push_str("</DaysOfWeek>");
    s
}

fn mois_xml(mois: &[Mois]) -> String {
    let mut s = String::from("<Months>");
    for (m, nom) in MOIS {
        if mois.is_empty() || mois.contains(&m) {
            let _ = write!(s, "<{nom} />");
        }
    }
    s.push_str("</Months>");
    s
}

/// Durée de la répétition en minutes : `repeter_pendant_min`, sinon jusqu'à
/// la fin de la journée de l'occurrence. Jamais inférieure à l'intervalle
/// (exigence du Planificateur).
pub fn duree_repetition(pl: &Planification, debut: Option<NaiveDateTime>) -> u32 {
    let d = if pl.repeter_pendant_min > 0 {
        pl.repeter_pendant_min
    } else {
        let minutes = debut.map_or(0, |d| d.hour() * 60 + d.minute());
        24 * 60 - minutes
    };
    d.max(pl.repeter_toutes_min)
}

fn repetition_xml(pl: &Planification) -> String {
    if pl.repeter_toutes_min == 0 {
        return String::new();
    }
    format!(
        "<Repetition><Interval>{}</Interval><Duration>{}</Duration>\
         <StopAtDurationEnd>false</StopAtDurationEnd></Repetition>",
        duree_minutes(pl.repeter_toutes_min),
        duree_minutes(duree_repetition(pl, pl.debut))
    )
}

fn declencheur_xml(pl: &Planification, sid: &str) -> Result<String> {
    let bornes = |debut: &NaiveDateTime| {
        let mut s = format!("<StartBoundary>{}</StartBoundary>", date_xml(debut));
        if let Some(f) = &pl.fin {
            let _ = write!(s, "<EndBoundary>{}</EndBoundary>", date_xml(f));
        }
        s
    };
    let debut = || {
        pl.debut
            .ok_or_else(|| refus("planification : debut est exigé (AAAA-MM-JJTHH:MM)"))
    };
    let rep = repetition_xml(pl);
    Ok(match pl.type_ {
        TypePlanification::OuvertureSession => {
            let mut s = format!("<LogonTrigger>{rep}");
            if let Some(f) = &pl.fin {
                let _ = write!(s, "<EndBoundary>{}</EndBoundary>", date_xml(f));
            }
            let _ = write!(
                s,
                "<Enabled>true</Enabled><UserId>{}</UserId>",
                echapper(sid)
            );
            if pl.delai_ouverture_min > 0 {
                let _ = write!(
                    s,
                    "<Delay>{}</Delay>",
                    duree_minutes(pl.delai_ouverture_min)
                );
            }
            s.push_str("</LogonTrigger>");
            s
        }
        TypePlanification::UneFois => {
            format!(
                "<TimeTrigger>{rep}{}<Enabled>true</Enabled></TimeTrigger>",
                bornes(&debut()?)
            )
        }
        TypePlanification::Quotidien => format!(
            "<CalendarTrigger>{rep}{}<Enabled>true</Enabled>\
             <ScheduleByDay><DaysInterval>{}</DaysInterval></ScheduleByDay></CalendarTrigger>",
            bornes(&debut()?),
            pl.tous_les
        ),
        TypePlanification::Hebdomadaire => {
            if pl.jours.is_empty() {
                return Err(refus("planification : hebdomadaire exige jours"));
            }
            format!(
                "<CalendarTrigger>{rep}{}<Enabled>true</Enabled>\
                 <ScheduleByWeek>{}<WeeksInterval>{}</WeeksInterval></ScheduleByWeek>\
                 </CalendarTrigger>",
                bornes(&debut()?),
                jours_xml(&pl.jours),
                pl.tous_les
            )
        }
        TypePlanification::Mensuel => {
            let calendrier = match pl.semaine_du_mois {
                Some(sem) => {
                    if pl.jours.is_empty() {
                        return Err(refus("planification : semaine_du_mois exige jours"));
                    }
                    let w = match sem {
                        SemaineDuMois::Premiere => "1",
                        SemaineDuMois::Deuxieme => "2",
                        SemaineDuMois::Troisieme => "3",
                        SemaineDuMois::Quatrieme => "4",
                        SemaineDuMois::Derniere => "Last",
                    };
                    format!(
                        "<ScheduleByMonthDayOfWeek><Weeks><Week>{w}</Week></Weeks>{}{}\
                         </ScheduleByMonthDayOfWeek>",
                        jours_xml(&pl.jours),
                        mois_xml(&pl.mois)
                    )
                }
                None => {
                    if pl.jours_du_mois.is_empty() {
                        return Err(refus(
                            "planification : mensuel exige jours_du_mois ou semaine_du_mois",
                        ));
                    }
                    let mut j = pl.jours_du_mois.clone();
                    j.sort();
                    j.dedup();
                    let mut s = String::from("<ScheduleByMonth><DaysOfMonth>");
                    for x in j {
                        match x {
                            JourDuMois::Numero(n) => {
                                let _ = write!(s, "<Day>{n}</Day>");
                            }
                            JourDuMois::Dernier => s.push_str("<Day>Last</Day>"),
                        }
                    }
                    let _ = write!(s, "</DaysOfMonth>{}</ScheduleByMonth>", mois_xml(&pl.mois));
                    s
                }
            };
            format!(
                "<CalendarTrigger>{rep}{}<Enabled>true</Enabled>{calendrier}</CalendarTrigger>",
                bornes(&debut()?)
            )
        }
    })
}

/// Résumé lisible du calendrier (description de la tâche, sorties).
pub fn resume_calendrier(pl: &Planification) -> String {
    let heure = pl
        .debut
        .map(|d| d.format("%H:%M").to_string())
        .unwrap_or_default();
    let jours = |j: &[JourSemaine]| {
        j.iter()
            .map(|x| match x {
                JourSemaine::Lun => "lun",
                JourSemaine::Mar => "mar",
                JourSemaine::Mer => "mer",
                JourSemaine::Jeu => "jeu",
                JourSemaine::Ven => "ven",
                JourSemaine::Sam => "sam",
                JourSemaine::Dim => "dim",
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut s = match pl.type_ {
        TypePlanification::Quotidien if pl.tous_les == 1 => format!("tous les jours à {heure}"),
        TypePlanification::Quotidien => format!("tous les {} jours à {heure}", pl.tous_les),
        TypePlanification::Hebdomadaire if pl.tous_les == 1 => {
            format!("chaque semaine ({}) à {heure}", jours(&pl.jours))
        }
        TypePlanification::Hebdomadaire => format!(
            "toutes les {} semaines ({}) à {heure}",
            pl.tous_les,
            jours(&pl.jours)
        ),
        TypePlanification::Mensuel => format!("chaque mois à {heure}"),
        TypePlanification::UneFois => format!(
            "une fois, le {}",
            pl.debut
                .map(|d| d.format("%d/%m/%Y à %H:%M").to_string())
                .unwrap_or_default()
        ),
        TypePlanification::OuvertureSession => "à l'ouverture de session".to_string(),
    };
    if pl.repeter_toutes_min > 0 {
        let _ = write!(s, ", répété toutes les {} min", pl.repeter_toutes_min);
    }
    s
}

/// Champs variables d'un XML de tâche ; toutes les valeurs de texte sont
/// échappées par [`assembler`], sauf `declencheurs` (XML déjà construit).
struct Gabarit<'a> {
    description: String,
    declencheurs: String,
    utilisateur: &'a str,
    connexion: &'a str,
    niveau: &'a str,
    secteur_seulement: bool,
    rattrapage: bool,
    actif: bool,
    reveiller: bool,
    /// Durée ISO 8601 (`PT0S` : illimitée).
    limite: String,
    donnees: &'a DonneesSyncRust,
    arguments: String,
    dossier_travail: String,
}

/// Exécutable et dossier de travail de l'action, vérifiés.
fn chemins_action(cible: &CibleAction) -> Result<(String, String)> {
    let exe = texte_chemin(&cible.exe)?;
    let dossier_travail = texte_chemin(&cible.dossier_travail)?;
    for (quoi, v) in [
        ("exécutable", &exe),
        ("dossier de travail", &dossier_travail),
    ] {
        if v.contains(['"', '\n', '\r', '\0']) {
            return Err(refus(format!(
                "{quoi} de la tâche refusé (guillemet ou saut de ligne)"
            )));
        }
    }
    Ok((exe, dossier_travail))
}

fn assembler(g: &Gabarit<'_>) -> Result<String> {
    if g.utilisateur.trim().is_empty() {
        return Err(refus("utilisateur de la tâche inconnu"));
    }
    let data = serde_json::to_string(g.donnees)
        .map_err(|e| refus(format!("élément Data impossible : {e}")))?;
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n");
    x.push_str(
        "<Task version=\"1.3\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n",
    );
    let _ = writeln!(
        x,
        "  <RegistrationInfo><Author>SyncRust</Author><Description>{}</Description></RegistrationInfo>",
        echapper(&g.description)
    );
    let _ = writeln!(x, "  <Triggers>{}</Triggers>", g.declencheurs);
    let _ = writeln!(
        x,
        "  <Principals><Principal id=\"Author\"><UserId>{}</UserId><LogonType>{}</LogonType>\
         <RunLevel>{}</RunLevel></Principal></Principals>",
        echapper(g.utilisateur),
        g.connexion,
        g.niveau
    );
    let _ = writeln!(
        x,
        "  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\
         <DisallowStartIfOnBatteries>{s}</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>{s}</StopIfGoingOnBatteries>\
         <AllowHardTerminate>true</AllowHardTerminate>\
         <StartWhenAvailable>{}</StartWhenAvailable>\
         <AllowStartOnDemand>true</AllowStartOnDemand>\
         <Enabled>{}</Enabled><Hidden>false</Hidden>\
         <WakeToRun>{}</WakeToRun>\
         <ExecutionTimeLimit>{}</ExecutionTimeLimit></Settings>",
        g.rattrapage,
        g.actif,
        g.reveiller,
        g.limite,
        s = g.secteur_seulement,
    );
    let _ = writeln!(x, "  <Data>{}</Data>", echapper(&data));
    let _ = writeln!(
        x,
        "  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments>\
         <WorkingDirectory>{}</WorkingDirectory></Exec></Actions>",
        echapper(&g.donnees.exe),
        echapper(&g.arguments),
        echapper(&g.dossier_travail)
    );
    x.push_str("</Task>\n");
    Ok(x)
}

/// XML de la tâche du profil `p` (`[planification]` et `id` exigés) :
/// déclencheurs, principal (`utilisateur_sid`), réglages, action (`cible`)
/// et `<Data>`. Toutes les valeurs sont échappées.
pub fn generer_xml(
    p: &Profil,
    chemin_profil: &Path,
    cible: &CibleAction,
    utilisateur_sid: &str,
) -> Result<String> {
    let pl = p
        .planification
        .as_ref()
        .ok_or_else(|| refus("le profil n'a pas de section [planification]"))?;
    let id = id_du_profil(p)?;
    let (exe, dossier_travail) = chemins_action(cible)?;
    let donnees = DonneesSyncRust {
        syncrust: 1,
        genre: GenreTache::Profil,
        id: Some(id.to_string()),
        profil: Some(texte_chemin(chemin_profil)?),
        exe,
        empreinte: Some(empreinte_planification(p)?),
    };
    assembler(&Gabarit {
        description: format!(
            "SyncRust : profil « {} » ({}), {}",
            p.nom,
            p.mode.nom(),
            resume_calendrier(pl)
        ),
        declencheurs: declencheur_xml(pl, utilisateur_sid)?,
        utilisateur: utilisateur_sid,
        connexion: type_connexion(pl.compte),
        niveau: niveau(p),
        secteur_seulement: pl.secteur_seulement,
        rattrapage: pl.rattrapage,
        actif: pl.actif,
        reveiller: pl.reveiller,
        limite: if pl.duree_max_min == 0 {
            "PT0S".to_string()
        } else {
            duree_minutes(pl.duree_max_min.saturating_add(15))
        },
        donnees: &donnees,
        arguments: arguments_action(cible, chemin_profil)?,
        dossier_travail,
    })
}

/// XML de la tâche de la veille (§5.6) : ouverture de session de
/// `utilisateur_sid`, `InteractiveToken`, sans élévation, sans limite de
/// durée, une seule instance, sans arrêt sur batterie. `cible.forme` doit être
/// [`FormeAction::Veille`].
pub fn generer_xml_veille(cible: &CibleAction, utilisateur_sid: &str) -> Result<String> {
    if !matches!(cible.forme, FormeAction::Veille { .. }) {
        return Err(refus("action de la tâche de la veille invalide"));
    }
    let (exe, dossier_travail) = chemins_action(cible)?;
    let donnees = DonneesSyncRust {
        syncrust: 1,
        genre: GenreTache::Veille,
        id: None,
        profil: None,
        exe,
        empreinte: None,
    };
    assembler(&Gabarit {
        description: "SyncRust : veille, à l'ouverture de session".into(),
        declencheurs: format!(
            "<LogonTrigger><Enabled>true</Enabled><UserId>{}</UserId></LogonTrigger>",
            echapper(utilisateur_sid)
        ),
        utilisateur: utilisateur_sid,
        connexion: type_connexion(CompteProfil::Connecte),
        niveau: "LeastPrivilege",
        secteur_seulement: false,
        rattrapage: false,
        actif: true,
        reveiller: false,
        limite: "PT0S".into(),
        donnees: &donnees,
        arguments: arguments_action(cible, Path::new(""))?,
        dossier_travail,
    })
}

/// Ajoute la date d'enregistrement (`RegistrationInfo/Date`, heure locale)
/// au XML produit par [`generer_xml`] : sert de borne aux exécutions
/// manquées (rien avant l'enregistrement). Sans effet si absente du gabarit.
pub fn avec_date_enregistrement(xml: &str, quand: NaiveDateTime) -> String {
    let date = format!(
        "<Date>{}</Date>",
        date_xml(&quand.with_nanosecond(0).unwrap_or(quand))
    );
    match xml.find("<RegistrationInfo>") {
        Some(i) if !xml.contains("<Date>") => {
            let j = i + "<RegistrationInfo>".len();
            format!("{}{date}{}", &xml[..j], &xml[j..])
        }
        _ => xml.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guillemets_selon_commandlinetoargvw() {
        assert_eq!(guillemets(r"C:\a b\p.toml").unwrap(), r#""C:\a b\p.toml""#);
        assert_eq!(guillemets(r"C:\dossier\").unwrap(), r#""C:\dossier\\""#);
        assert_eq!(guillemets("").unwrap(), r#""""#);
        assert!(guillemets("a\"b").is_err());
        assert!(guillemets("a\nb").is_err());
        assert_eq!(
            argument_simple("--autoriser-vss").unwrap(),
            "--autoriser-vss"
        );
        assert_eq!(
            argument_simple(r"\\h\p").unwrap(),
            r#""\\h\p""#,
            "barre inverse : entre guillemets"
        );
    }

    #[test]
    fn noms_et_dossiers() {
        assert_eq!(assainir_nom(r#"A/B:C*?"<>|\"#), "A_B_C_______");
        assert_eq!(assainir_nom("  "), "profil");
        assert_eq!(assainir_nom(&"x".repeat(300)).len(), 200);
        assert_eq!(normaliser_dossier(r"\SyncRust\").unwrap(), r"\SyncRust");
        assert_eq!(normaliser_dossier(r"\").unwrap(), r"\");
        assert!(normaliser_dossier("SyncRust").is_err());
        assert!(normaliser_dossier(r"\a\..\b").is_err());
        assert_eq!(
            echapper("A & <B> \"c\" 'd'\u{1}"),
            "A &amp; &lt;B&gt; &quot;c&quot; &apos;d&apos; "
        );
    }

    #[test]
    fn date_enregistrement_inseree_une_fois() {
        let x = "<Task><RegistrationInfo><Author>SyncRust</Author></RegistrationInfo></Task>";
        let d = NaiveDateTime::parse_from_str("2026-12-13T10:00:05", "%Y-%m-%dT%H:%M:%S").unwrap();
        let y = avec_date_enregistrement(x, d);
        assert!(y.contains("<RegistrationInfo><Date>2026-12-13T10:00:05</Date><Author>"));
        assert_eq!(avec_date_enregistrement(&y, d), y);
    }
}
