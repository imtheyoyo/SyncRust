//! Planificateur de tâches RÉEL (Windows, CI ; lot C, `PLAN_v0.5.md` §12.3).
//!
//! Tests ignorés par défaut : `cargo test -p syncrust-planif --test
//! v05_planificateur_windows -- --include-ignored --test-threads=1`.
//!
//! Règles :
//! - seul le dossier `\SyncRust\Tests` est touché, et seulement des tâches
//!   nommées `CI-<pid>-…`, et la tâche `Veille` de ce même dossier de tests ;
//! - une garde supprime ces tâches (puis les dossiers devenus vides) à la fin
//!   de chaque test, même en cas d'échec (destruction pendant la panique) ;
//! - comptes : utilisateur courant (`InteractiveToken` : enregistrement et
//!   relecture seulement, R16 ; S4U : exécution réelle) ; compte local de test
//!   `SYNCRUST_CI_PLANIF_UTILISATEUR` / `SYNCRUST_CI_PLANIF_MOT_DE_PASSE`
//!   (créé par la CI) pour `mot_de_passe`.

#![cfg(windows)]

use chrono::Local;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use syncrust_core::Profil;
use syncrust_planif::tache::{gestion, PlanificateurWindows, DOSSIER_TESTS_MCP};
use syncrust_planif::{
    diagnostiquer, generer_xml, occurrences, utilisateur_sid, CibleAction, CompteTache,
    EtatDiagnostic, FormeAction, Planificateur,
};
use zeroize::Zeroizing;

const DOSSIER: &str = DOSSIER_TESTS_MCP;

fn prefixe() -> String {
    format!("CI-{}-", std::process::id())
}

/// Supprime les tâches `CI-<pid>-*` et `Veille` de `\SyncRust\Tests`, puis les dossiers
/// vides, même pendant une panique.
struct Garde;

impl Drop for Garde {
    fn drop(&mut self) {
        let Ok(p) = PlanificateurWindows::connecter() else {
            return;
        };
        if let Ok(v) = p.lister(DOSSIER) {
            for t in v {
                let nom = t.chemin.rsplit('\\').next().unwrap_or_default().to_string();
                if nom.starts_with(&prefixe()) || nom == "Veille" {
                    let _ = p.supprimer(&t.chemin);
                }
            }
        }
        let _ = p.supprimer_dossier_si_vide(DOSSIER);
        let _ = p.supprimer_dossier_si_vide(r"\SyncRust");
    }
}

fn chemin(nom: &str) -> String {
    format!("{DOSSIER}\\{}{nom}", prefixe())
}

fn profil(suite: &str) -> Profil {
    let t = format!(
        "id = \"ci-{}\"\nnom = \"ci\"\ngauche = 'C:\\g'\ndroite = 'C:\\d'\nmode = \"miroir\"\n\
         [planification]\n{suite}",
        std::process::id()
    );
    let mut p = Profil::depuis_texte(&t).unwrap();
    p.verifier_coherence().unwrap();
    p.chemin_fichier = Some(PathBuf::from(r"C:\SyncRust-CI\profil.toml"));
    p
}

fn cmd() -> CibleAction {
    let systeme = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    CibleAction {
        exe: PathBuf::from(format!(r"{systeme}\System32\cmd.exe")),
        dossier_travail: PathBuf::from(format!(r"{systeme}\System32")),
        forme: FormeAction::Cli {
            journaux: None,
            donnees: None,
        },
    }
}

fn xml(p: &Profil, utilisateur: &str) -> String {
    generer_xml(p, p.chemin_fichier.as_deref().unwrap(), &cmd(), utilisateur).unwrap()
}

/// Remplace les arguments de l'action (exécution réelle : `cmd /c exit N`).
fn avec_arguments(x: &str, args: &str) -> String {
    let i = x.find("<Arguments>").unwrap() + "<Arguments>".len();
    let j = x.find("</Arguments>").unwrap();
    format!("{}{args}{}", &x[..i], &x[j..])
}

const HEBDO: &str = "type = \"hebdomadaire\"\ndebut = \"2030-01-07T21:30\"\njours = [\"lun\", \"jeu\"]\nduree_max_min = 30\n";

#[test]
#[ignore = "Planificateur réel : CI Windows seulement"]
fn enregistrement_relecture_diagnostic_suppression() {
    let _g = Garde;
    let p = PlanificateurWindows::connecter().unwrap();
    let sid = utilisateur_sid().unwrap();
    assert!(sid.starts_with("S-1-"), "{sid}");
    let pr = profil(HEBDO);
    let c = chemin("hebdo");
    let t = p
        .enregistrer(&c, &xml(&pr, &sid), &CompteTache::Connecte)
        .unwrap();
    assert!(t.chemin.eq_ignore_ascii_case(&c), "{}", t.chemin);
    // Relecture : le XML reformaté par Windows est diagnostiqué « ok ».
    let lue = p
        .lister(DOSSIER)
        .unwrap()
        .into_iter()
        .find(|x| x.chemin.eq_ignore_ascii_case(&c))
        .unwrap();
    assert!(lue.donnees.is_some(), "Data relu");
    let d = diagnostiquer(&lue, Some(&pr), &cmd()).unwrap();
    assert_eq!(d.etat, EtatDiagnostic::Ok, "{d:?}\n{}", lue.xml);
    assert!(lue.prochaine_execution.is_some());
    // Modification « par l'utilisateur » (COM) : détectée.
    let modifie = lue.xml.replacen("T21:30:00", "T22:30:00", 1);
    assert_ne!(modifie, lue.xml);
    p.enregistrer(&c, &modifie, &CompteTache::Connecte).unwrap();
    let lue = p
        .lister(DOSSIER)
        .unwrap()
        .into_iter()
        .find(|x| x.chemin.eq_ignore_ascii_case(&c))
        .unwrap();
    let d = diagnostiquer(&lue, Some(&pr), &cmd()).unwrap();
    assert_eq!(d.etat, EtatDiagnostic::Modifiee);
    assert_eq!(d.champs, vec!["declencheur".to_string()]);
    // Désactivation.
    p.enregistrer(&c, &xml(&pr, &sid), &CompteTache::Connecte)
        .unwrap();
    p.activer(&c, false).unwrap();
    let lue = p
        .lister(DOSSIER)
        .unwrap()
        .into_iter()
        .find(|x| x.chemin.eq_ignore_ascii_case(&c))
        .unwrap();
    assert_eq!(
        diagnostiquer(&lue, Some(&pr), &cmd()).unwrap().etat,
        EtatDiagnostic::Desactivee
    );
    // Suppression.
    p.supprimer(&c).unwrap();
    assert!(p
        .lister(DOSSIER)
        .unwrap()
        .iter()
        .all(|x| !x.chemin.eq_ignore_ascii_case(&c)));
}

/// `syncrust veille installer|desinstaller` (lot G, §5.6), dans le dossier de
/// tests : la tâche relue par Windows est diagnostiquée « ok ».
#[test]
#[ignore = "Planificateur réel : CI Windows seulement"]
fn veille_installee_relue_puis_supprimee() {
    let _g = Garde;
    let p = PlanificateurWindows::connecter().unwrap();
    let sid = utilisateur_sid().unwrap();
    let cible = CibleAction {
        forme: FormeAction::Veille { donnees: None },
        ..cmd()
    };
    let maintenant = Local::now().naive_local();
    // Deux fois : la seconde remplace la première.
    for _ in 0..2 {
        let t = gestion::installer_veille(&p, DOSSIER, &cible, &sid, maintenant).unwrap();
        assert!(t.chemin.ends_with(r"\Veille"), "{}", t.chemin);
    }
    let lue = p
        .lister(DOSSIER)
        .unwrap()
        .into_iter()
        .find(|t| t.chemin.ends_with(r"\Veille"))
        .unwrap();
    for morceau in ["<LogonTrigger>", "InteractiveToken", "PT0S"] {
        assert!(lue.xml.contains(morceau), "{morceau}\n{}", lue.xml);
    }
    let d = diagnostiquer(&lue, None, &cmd()).unwrap();
    assert_eq!(d.etat, EtatDiagnostic::Ok, "{d:?}\n{}", lue.xml);
    assert!(gestion::desinstaller_veille(&p, DOSSIER, &sid)
        .unwrap()
        .is_some());
    assert_eq!(
        gestion::desinstaller_veille(&p, DOSSIER, &sid).unwrap(),
        None
    );
}

#[test]
#[ignore = "Planificateur réel : CI Windows seulement"]
fn execution_reelle_s4u_et_code_relu() {
    let _g = Garde;
    let p = PlanificateurWindows::connecter().unwrap();
    let sid = utilisateur_sid().unwrap();
    let pr = profil(&HEBDO.replace("duree_max_min = 30\n", "compte = \"sans_mot_de_passe\"\n"));
    let c = chemin("s4u");
    let x = avec_arguments(&xml(&pr, &sid), "/c exit 3");
    assert!(x.contains("<LogonType>S4U</LogonType>"));
    p.enregistrer(&c, &x, &CompteTache::SansMotDePasse).unwrap();
    p.executer(&c).unwrap();
    let debut = Instant::now();
    let resultat = loop {
        let t = p
            .lister(DOSSIER)
            .unwrap()
            .into_iter()
            .find(|t| t.chemin.eq_ignore_ascii_case(&c))
            .unwrap();
        // 0x41301 : en cours.
        if t.derniere_execution.is_some()
            && t.dernier_resultat.is_some()
            && t.dernier_resultat != Some(0x0004_1301)
        {
            break t.dernier_resultat;
        }
        assert!(
            debut.elapsed() < Duration::from_secs(90),
            "la tâche n'a pas fini : {t:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(resultat, Some(3));
}

#[test]
#[ignore = "Planificateur réel : CI Windows seulement"]
fn prochaine_execution_egale_au_calendrier() {
    let _g = Garde;
    let p = PlanificateurWindows::connecter().unwrap();
    let sid = utilisateur_sid().unwrap();
    let calendriers = [
        (
            "quotidien",
            "type = \"quotidien\"\ndebut = \"2030-01-03T06:15\"\ntous_les = 3\n",
        ),
        ("hebdomadaire", HEBDO),
        (
            "mensuel",
            "type = \"mensuel\"\ndebut = \"2030-01-01T08:00\"\njours_du_mois = [15, \"dernier\"]\n\
             mois = [\"fev\", \"avr\"]\n",
        ),
        (
            "mensuel_semaine",
            "type = \"mensuel\"\ndebut = \"2030-01-01T12:00\"\nsemaine_du_mois = \"derniere\"\n\
             jours = [\"ven\"]\n",
        ),
        (
            "une_fois",
            "type = \"une_fois\"\ndebut = \"2030-05-20T23:45\"\nrepeter_toutes_min = 30\n\
             repeter_pendant_min = 120\n",
        ),
    ];
    for (nom, suite) in calendriers {
        let pr = profil(suite);
        let c = chemin(nom);
        p.enregistrer(&c, &xml(&pr, &sid), &CompteTache::Connecte)
            .unwrap_or_else(|e| panic!("{nom} : {e}"));
        let t = p
            .lister(DOSSIER)
            .unwrap()
            .into_iter()
            .find(|t| t.chemin.eq_ignore_ascii_case(&c))
            .unwrap();
        let maintenant = Local::now();
        let attendu = occurrences(
            pr.planification.as_ref().unwrap(),
            maintenant,
            maintenant + chrono::Duration::days(3700),
        )
        .unwrap()
        .into_iter()
        .next();
        assert_eq!(
            t.prochaine_execution
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string()),
            attendu.map(|d| d.format("%Y-%m-%d %H:%M").to_string()),
            "{nom}\n{}",
            t.xml
        );
        assert_eq!(
            diagnostiquer(&t, Some(&pr), &cmd()).unwrap().etat,
            EtatDiagnostic::Ok,
            "{nom}\n{}",
            t.xml
        );
    }
}

#[test]
#[ignore = "Planificateur réel : CI Windows seulement"]
fn mot_de_passe_jamais_relu_ni_cite() {
    let _g = Garde;
    let (Ok(utilisateur), Ok(mdp)) = (
        std::env::var("SYNCRUST_CI_PLANIF_UTILISATEUR"),
        std::env::var("SYNCRUST_CI_PLANIF_MOT_DE_PASSE"),
    ) else {
        eprintln!("compte de test absent : test sauté");
        return;
    };
    let p = PlanificateurWindows::connecter().unwrap();
    let pr = profil(&HEBDO.replace("duree_max_min = 30\n", "compte = \"mot_de_passe\"\n"));
    let c = chemin("mdp");
    let x = xml(&pr, &utilisateur);
    assert!(x.contains("<LogonType>Password</LogonType>"));
    let t = p
        .enregistrer(
            &c,
            &x,
            &CompteTache::MotDePasse {
                mot_de_passe: Zeroizing::new(mdp.clone()),
            },
        )
        .unwrap();
    assert!(!t.xml.contains(&mdp), "mot de passe dans le XML relu");
    assert!(t.xml.contains("Password"));
    // Mauvais mot de passe : refus, sans le citer.
    let faux = format!("{mdp}-faux");
    let e = p
        .enregistrer(
            &chemin("mdp2"),
            &x,
            &CompteTache::MotDePasse {
                mot_de_passe: Zeroizing::new(faux.clone()),
            },
        )
        .unwrap_err()
        .to_string();
    assert!(!e.contains(&faux) && !e.contains(&mdp), "{e}");
    // S4U pour un autre compte : Windows peut le refuser selon les droits du
    // compte qui enregistre (constaté en CI). Seule exigence : en cas de refus,
    // une erreur claire qui ne cite aucun mot de passe.
    let pr = profil(&HEBDO.replace("duree_max_min = 30\n", "compte = \"sans_mot_de_passe\"\n"));
    if let Err(e) = p.enregistrer(
        &chemin("s4u-autre"),
        &xml(&pr, &utilisateur),
        &CompteTache::SansMotDePasse,
    ) {
        let e = e.to_string();
        assert!(e.contains("refusé"), "{e}");
        assert!(!e.contains(&mdp), "{e}");
    }
}
