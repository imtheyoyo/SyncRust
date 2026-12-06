//! Programmes externes lancés avant et après une exécution.
//!
//! La commande et ses arguments sont déjà développés (variables) par l'appelant.
//! Les sorties standard du programme sont ignorées (elles ne doivent jamais
//! polluer celles de l'application, par exemple le flux d'un serveur MCP).

use crate::executer::Rapport;
use crate::journal::Journal;
use crate::profil::{Programme, QuandApres};
use std::collections::BTreeMap;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Pas de l'attente bornée.
const PAS_ATTENTE: Duration = Duration::from_millis(20);

/// Issue du lancement d'un programme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultatProgramme {
    /// Démarré sans attendre sa fin (`attendre` faux).
    Lance,
    /// Terminé avec ce code de retour.
    Termine(i32),
    /// Terminé sans code de retour (arrêté par un signal).
    Interrompu,
    /// Délai maximal dépassé : le processus a été tué.
    DelaiDepasse,
    /// Impossible de démarrer (message de l'erreur).
    NonDemarre(String),
}

/// Lance un programme sans variable d'environnement supplémentaire.
pub fn lancer_programme(p: &Programme, journal: &mut Journal) -> ResultatProgramme {
    lancer_programme_avec_env(p, &BTreeMap::new(), journal)
}

/// Lance un programme en ajoutant `env` à son environnement.
///
/// `attendre` faux : le programme est lancé puis laissé libre (succès s'il a
/// démarré). `delai_max_s` > 0 : attente bornée, le processus est tué au-delà.
pub fn lancer_programme_avec_env(
    p: &Programme,
    env: &BTreeMap<String, String>,
    journal: &mut Journal,
) -> ResultatProgramme {
    if p.commande.trim().is_empty() {
        return ResultatProgramme::NonDemarre("commande vide".to_string());
    }
    journal.info(&format!("Lancement du programme : {}", p.commande));
    let mut cmd = Command::new(&p.commande);
    cmd.args(&p.arguments)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW : pas de fenêtre de console intempestive.
        cmd.creation_flags(0x0800_0000);
    }
    let mut enfant = match cmd.spawn() {
        Ok(e) => e,
        Err(e) => return ResultatProgramme::NonDemarre(e.to_string()),
    };
    if !p.attendre {
        // Récupère le processus en arrière-plan pour ne pas laisser de zombie.
        std::thread::spawn(move || {
            let _ = enfant.wait();
        });
        return ResultatProgramme::Lance;
    }
    attendre_fin(&mut enfant, p.delai_max_s, journal)
}

fn attendre_fin(enfant: &mut Child, delai_max_s: u32, journal: &mut Journal) -> ResultatProgramme {
    let debut = Instant::now();
    let limite = Duration::from_secs(u64::from(delai_max_s));
    loop {
        match enfant.try_wait() {
            Ok(Some(statut)) => {
                return match statut.code() {
                    Some(code) => ResultatProgramme::Termine(code),
                    None => ResultatProgramme::Interrompu,
                }
            }
            Ok(None) => {}
            Err(e) => return ResultatProgramme::NonDemarre(format!("attente impossible : {e}")),
        }
        if delai_max_s > 0 && debut.elapsed() >= limite {
            if let Err(e) = enfant.kill() {
                journal.avertissement(&format!("Arrêt du programme impossible : {e}"));
            }
            let _ = enfant.wait();
            return ResultatProgramme::DelaiDepasse;
        }
        std::thread::sleep(PAS_ATTENTE);
    }
}

/// Teste un code de retour contre une liste du type « 0, 1, 10-50 »
/// (virgules, espaces ignorés, plages inclusives, codes négatifs permis).
/// Liste vide : tout est accepté. Une entrée illisible n'accepte rien.
pub fn codes_acceptes(spec: &str, code: i32) -> bool {
    if spec.trim().is_empty() {
        return true;
    }
    spec.split(',').map(str::trim).any(|entree| {
        if let Ok(n) = entree.parse::<i32>() {
            return n == code;
        }
        // Plage « a-b » : le tiret de séparation n'est pas un signe moins initial.
        let Some(i) = entree.get(1..).and_then(|r| r.find('-')).map(|i| i + 1) else {
            return false;
        };
        match (
            entree[..i].trim().parse::<i32>(),
            entree[i + 1..].trim().parse::<i32>(),
        ) {
            (Ok(a), Ok(b)) => (a.min(b)..=a.max(b)).contains(&code),
            _ => false,
        }
    })
}

/// Décision prise après le programme « avant ».
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionAvant {
    /// Continuer ; message d'avertissement éventuel (échec non bloquant).
    Continuer(Option<String>),
    /// Abandonner l'exécution (code de retour 3) avec ce message.
    Abandonner(String),
}

/// Indique si un programme doit s'exécuter selon la simulation.
fn doit_s_executer(p: &Programme, simulation: bool) -> bool {
    !simulation || p.executer_en_simulation
}

/// Exécute le programme « avant » et décide de la suite. À appeler avant le scan.
pub fn executer_avant(p: &Programme, simulation: bool, journal: &mut Journal) -> DecisionAvant {
    if !doit_s_executer(p, simulation) {
        journal.info("Programme « avant » non exécuté (simulation)");
        return DecisionAvant::Continuer(None);
    }
    let resultat = lancer_programme(p, journal);
    let abandon = |msg: String, journal: &mut Journal| {
        journal.erreur(&msg);
        DecisionAvant::Abandonner(msg)
    };
    match resultat {
        ResultatProgramme::Lance => {
            journal.info("Programme « avant » lancé");
            DecisionAvant::Continuer(None)
        }
        ResultatProgramme::Termine(code) => {
            journal.info(&format!("Programme « avant » terminé, code {code}"));
            if codes_acceptes(&p.codes_acceptes, code) {
                DecisionAvant::Continuer(None)
            } else {
                abandon(
                    format!(
                        "Programme « avant » : code de retour {code} non accepté ({})",
                        p.codes_acceptes.trim()
                    ),
                    journal,
                )
            }
        }
        ResultatProgramme::Interrompu => {
            let msg = "Programme « avant » interrompu sans code de retour".to_string();
            if p.abandonner_si_echec || !p.codes_acceptes.trim().is_empty() {
                abandon(msg, journal)
            } else {
                journal.avertissement(&msg);
                DecisionAvant::Continuer(Some(msg))
            }
        }
        ResultatProgramme::DelaiDepasse => abandon(
            format!("Programme « avant » : délai de {} s dépassé", p.delai_max_s),
            journal,
        ),
        ResultatProgramme::NonDemarre(raison) => {
            let msg = format!("Programme « avant » impossible à démarrer : {raison}");
            if p.abandonner_si_echec {
                abandon(msg, journal)
            } else {
                journal.avertissement(&msg);
                DecisionAvant::Continuer(Some(msg))
            }
        }
    }
}

/// Résultat global d'une exécution, tel que transmis au programme « après »
/// (`SYNCRUST_RUNRESULT`) : `Succès`, `Échec` (erreurs) ou `Abandon`.
pub fn resultat_execution(rapport: &Rapport) -> &'static str {
    if rapport.abandon.is_some() {
        "Abandon"
    } else if !rapport.erreurs.is_empty() {
        "Échec"
    } else {
        "Succès"
    }
}

/// Exécute le programme « après » s'il doit l'être (`quand`, simulation).
/// Renvoie un message d'avertissement si le programme a échoué ; l'appelant
/// l'ajoute au rapport. Variables d'environnement transmises :
/// `SYNCRUST_PROFILEFAILED` (0 ou 1) et `SYNCRUST_RUNRESULT`.
pub fn executer_apres(
    p: &Programme,
    simulation: bool,
    rapport: &Rapport,
    journal: &mut Journal,
) -> Option<String> {
    if !doit_s_executer(p, simulation) {
        journal.info("Programme « après » non exécuté (simulation)");
        return None;
    }
    let resultat_run = resultat_execution(rapport);
    let echec = resultat_run != "Succès";
    let a_lancer = match p.quand {
        QuandApres::Succes => !echec,
        QuandApres::Echec => echec,
        QuandApres::Toujours => true,
    };
    if !a_lancer {
        journal.info("Programme « après » non lancé (condition « quand » non remplie)");
        return None;
    }
    let env = BTreeMap::from([
        (
            "SYNCRUST_PROFILEFAILED".to_string(),
            if echec { "1" } else { "0" }.to_string(),
        ),
        ("SYNCRUST_RUNRESULT".to_string(), resultat_run.to_string()),
    ]);
    let probleme = match lancer_programme_avec_env(p, &env, journal) {
        ResultatProgramme::Lance => None,
        ResultatProgramme::Termine(code) => {
            journal.info(&format!("Programme « après » terminé, code {code}"));
            let accepte = if p.codes_acceptes.trim().is_empty() {
                code == 0
            } else {
                codes_acceptes(&p.codes_acceptes, code)
            };
            (!accepte).then(|| format!("Programme « après » : code de retour {code}"))
        }
        ResultatProgramme::Interrompu => {
            Some("Programme « après » interrompu sans code de retour".to_string())
        }
        ResultatProgramme::DelaiDepasse => Some(format!(
            "Programme « après » : délai de {} s dépassé",
            p.delai_max_s
        )),
        ResultatProgramme::NonDemarre(raison) => Some(format!(
            "Programme « après » impossible à démarrer : {raison}"
        )),
    };
    if let Some(msg) = &probleme {
        journal.avertissement(msg);
    }
    probleme
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Programme qui se termine avec le code donné, portable.
    fn sortir_avec(code: i32) -> Programme {
        #[cfg(windows)]
        let (commande, arguments) = ("cmd", vec!["/C".to_string(), format!("exit {code}")]);
        #[cfg(not(windows))]
        let (commande, arguments) = ("sh", vec!["-c".to_string(), format!("exit {code}")]);
        Programme {
            commande: commande.to_string(),
            arguments,
            ..Programme::default()
        }
    }

    #[test]
    fn liste_de_codes() {
        assert!(codes_acceptes("", 42));
        assert!(codes_acceptes("   ", 42));
        assert!(codes_acceptes("0", 0));
        assert!(!codes_acceptes("0", 1));
        assert!(codes_acceptes("0, 1, 10-50", 1));
        assert!(codes_acceptes("0, 1, 10-50", 10));
        assert!(codes_acceptes("0, 1, 10-50", 50));
        assert!(codes_acceptes("0,1,10 - 50", 33));
        assert!(!codes_acceptes("0, 1, 10-50", 51));
        assert!(!codes_acceptes("0, 1, 10-50", 5));
        assert!(codes_acceptes("50-10", 20));
        assert!(codes_acceptes("-1", -1));
        assert!(codes_acceptes("-5-5", -3));
        assert!(!codes_acceptes("abc", 0));
        assert!(!codes_acceptes("1-", 1));
    }

    #[test]
    fn code_de_retour_lu() {
        let mut j = Journal::new();
        assert_eq!(
            lancer_programme(&sortir_avec(3), &mut j),
            ResultatProgramme::Termine(3)
        );
        assert_eq!(
            lancer_programme(&sortir_avec(0), &mut j),
            ResultatProgramme::Termine(0)
        );
    }

    #[test]
    fn programme_inexistant_ou_vide() {
        let mut j = Journal::new();
        let p = Programme {
            commande: "syncrust-programme-inexistant-xyz".into(),
            ..Programme::default()
        };
        assert!(matches!(
            lancer_programme(&p, &mut j),
            ResultatProgramme::NonDemarre(_)
        ));
        assert!(matches!(
            lancer_programme(&Programme::default(), &mut j),
            ResultatProgramme::NonDemarre(_)
        ));
    }

    #[test]
    fn sans_attente() {
        let mut p = sortir_avec(7);
        p.attendre = false;
        assert_eq!(
            lancer_programme(&p, &mut Journal::new()),
            ResultatProgramme::Lance
        );
    }

    #[test]
    fn delai_depasse() {
        #[cfg(windows)]
        let (commande, arguments) = (
            "ping",
            vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
        );
        #[cfg(not(windows))]
        let (commande, arguments) = ("sleep", vec!["30".to_string()]);
        let p = Programme {
            commande: commande.into(),
            arguments,
            delai_max_s: 1,
            ..Programme::default()
        };
        let debut = Instant::now();
        assert_eq!(
            lancer_programme(&p, &mut Journal::new()),
            ResultatProgramme::DelaiDepasse
        );
        assert!(debut.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn decision_avant() {
        let mut j = Journal::new();
        let mut p = sortir_avec(3);
        // Sans liste de codes : tout est accepté.
        assert_eq!(
            executer_avant(&p, false, &mut j),
            DecisionAvant::Continuer(None)
        );
        p.codes_acceptes = "0, 1".into();
        assert!(matches!(
            executer_avant(&p, false, &mut j),
            DecisionAvant::Abandonner(_)
        ));
        // Simulation : pas exécuté par défaut.
        assert_eq!(
            executer_avant(&p, true, &mut j),
            DecisionAvant::Continuer(None)
        );
        p.executer_en_simulation = true;
        assert!(matches!(
            executer_avant(&p, true, &mut j),
            DecisionAvant::Abandonner(_)
        ));
        // Ne démarre pas : avertissement, ou abandon si demandé.
        let mut absent = Programme {
            commande: "syncrust-programme-inexistant-xyz".into(),
            ..Programme::default()
        };
        assert!(matches!(
            executer_avant(&absent, false, &mut j),
            DecisionAvant::Continuer(Some(_))
        ));
        absent.abandonner_si_echec = true;
        assert!(matches!(
            executer_avant(&absent, false, &mut j),
            DecisionAvant::Abandonner(_)
        ));
    }

    #[test]
    fn resultat_de_l_execution() {
        let mut r = Rapport::default();
        assert_eq!(resultat_execution(&r), "Succès");
        r.erreurs.push("e".into());
        assert_eq!(resultat_execution(&r), "Échec");
        r.abandon = Some("a".into());
        assert_eq!(resultat_execution(&r), "Abandon");
    }
}
