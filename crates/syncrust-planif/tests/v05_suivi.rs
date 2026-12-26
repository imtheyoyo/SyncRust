//! Exécutions planifiées manquées signalées par la veille (lot G,
//! `PLAN_v0.5.md` §5.3) : bornes, une seule fois, relance de la veille.

use chrono::{DateTime, Duration, Local, TimeZone};
use std::path::Path;
use std::sync::Arc;
use syncrust_core::historique::{ajouter, EntreeHistorique};
use syncrust_core::{Declenchement, Profil};
use syncrust_planif::tache::{gestion, DOSSIER_TESTS_MCP, SID_FICTIF};
use syncrust_planif::veille::suivi::{verifier, AccesTaches, Manquees};
use syncrust_planif::{
    CibleAction, CompteTache, FormeAction, Planificateur, PlanificateurMemoire, TacheLue,
};

const ID: &str = "suivi-0001";

fn t(j: u32, h: u32, m: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, j, h, m, 0).unwrap()
}

/// Partage un planificateur en mémoire entre les connexions.
struct Partage(Arc<PlanificateurMemoire>);

impl Planificateur for Partage {
    fn lister(&self, d: &str) -> syncrust_core::Result<Vec<TacheLue>> {
        self.0.lister(d)
    }
    fn enregistrer(&self, c: &str, x: &str, k: &CompteTache) -> syncrust_core::Result<TacheLue> {
        self.0.enregistrer(c, x, k)
    }
    fn supprimer(&self, c: &str) -> syncrust_core::Result<()> {
        self.0.supprimer(c)
    }
    fn executer(&self, c: &str) -> syncrust_core::Result<()> {
        self.0.executer(c)
    }
    fn activer(&self, c: &str, a: bool) -> syncrust_core::Result<()> {
        self.0.activer(c, a)
    }
    fn supprimer_dossier_si_vide(&self, d: &str) -> syncrust_core::Result<()> {
        self.0.supprimer_dossier_si_vide(d)
    }
}

fn execution(donnees: &Path, debut: DateTime<Local>) {
    ajouter(
        donnees,
        ID,
        &EntreeHistorique {
            debut,
            fin: Some(debut),
            code: Some(0),
            declencheur: Declenchement::Planificateur,
            simulation: false,
        },
    )
    .unwrap();
}

#[test]
fn signalees_une_seule_fois_meme_apres_relance() {
    let d = tempfile::tempdir().unwrap();
    let donnees = d.path().join("data");
    let chemin = d.path().join("p.toml");
    std::fs::write(
        &chemin,
        format!(
            "id = \"{ID}\"\nnom = \"p\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n\
             [planification]\ntype = \"quotidien\"\ndebut = \"2026-12-01T10:00\"\n\
             [notifications]\nsignaler_manquees = true\n"
        ),
    )
    .unwrap();
    let pl = Arc::new(PlanificateurMemoire::nouveau());
    let cible = CibleAction {
        exe: d.path().join("syncrustw.exe"),
        dossier_travail: d.path().to_path_buf(),
        forme: FormeAction::Cli {
            journaux: None,
            donnees: None,
        },
    };
    gestion::planifier(
        pl.as_ref(),
        &gestion::Demande {
            profil: &Profil::charger(&chemin).unwrap(),
            chemin_profil: &chemin,
            config: None,
            dossier: DOSSIER_TESTS_MCP,
            cible: &cible,
            sid: SID_FICTIF,
            compte: &CompteTache::Connecte,
            maintenant: t(2, 12, 0).naive_local(),
        },
    )
    .unwrap();
    let partage = pl.clone();
    let acces = AccesTaches {
        connecter: Arc::new(move || Ok(Box::new(Partage(partage.clone())) as Box<_>)),
        donnees: donnees.clone(),
        exe: cible.exe.clone(),
    };
    let verif = |quand| {
        verifier(&acces, DOSSIER_TESTS_MCP, &donnees, quand)
            .unwrap()
            .manquees
    };
    // 03/12 manquée, 04/12 exécutée ; rien avant l'enregistrement (02/12 12 h).
    execution(&donnees, t(4, 10, 1));
    assert_eq!(
        verif(t(5, 10, 5)),
        vec![Manquees {
            profil: "p".into(),
            occurrences: vec![t(3, 10, 0)],
            notifier: true,
            rattrapage: true,
        }]
    );
    // 05/12 10:00 : dans le délai de grâce à la première vérification ; la
    // borne exacte (12 min) n'est ni perdue ni signalée deux fois.
    assert!(verif(t(5, 10, 12)).is_empty());
    let v = verif(t(5, 10, 22) + Duration::milliseconds(700));
    assert_eq!(v[0].occurrences, vec![t(5, 10, 0)]);
    // Relance de la veille : la marque est gardée sur disque.
    assert!(verif(t(5, 10, 32)).is_empty());
    // Longue absence : liste abrégée.
    let v = verif(t(14, 9, 0));
    assert_eq!(v[0].occurrences.len(), 8);
    assert!(v[0]
        .liste()
        .ends_with("13/12/2026 10:00, et 3 plus ancienne(s)"));
    // Horloge reculée : la marque future est ignorée, pas de panique.
    assert_eq!(verif(t(3, 9, 0)), vec![]);
    // Profil supprimé (tâche orpheline) : pas d'erreur.
    std::fs::remove_file(&chemin).unwrap();
    assert!(verif(t(20, 9, 0)).is_empty());
}

#[test]
fn planificateur_en_panne() {
    let d = tempfile::tempdir().unwrap();
    let acces = AccesTaches {
        connecter: Arc::new(|| Err(syncrust_core::Erreur::Planification("panne".into()))),
        donnees: d.path().to_path_buf(),
        exe: d.path().join("x.exe"),
    };
    assert!(verifier(&acces, DOSSIER_TESTS_MCP, d.path(), t(5, 10, 0)).is_err());
    assert!(
        !d.path().join("veille").join("manquees.json").exists(),
        "vérification non faite : elle reste à faire"
    );
}

#[test]
fn une_planification_en_erreur_n_arrete_pas_les_autres() {
    let d = tempfile::tempdir().unwrap();
    let donnees = d.path().join("data");
    let pl = Arc::new(PlanificateurMemoire::nouveau());
    let cible = CibleAction {
        exe: d.path().join("syncrustw.exe"),
        dossier_travail: d.path().to_path_buf(),
        forme: FormeAction::Cli {
            journaux: None,
            donnees: None,
        },
    };
    for nom in ["a", "b", "c"] {
        let chemin = d.path().join(format!("{nom}.toml"));
        std::fs::write(
            &chemin,
            format!(
                "id = \"suivi-{nom}\"\nnom = \"{nom}\"\ngauche = 'g'\ndroite = 'd'\n\
                 mode = \"miroir\"\n[planification]\ntype = \"quotidien\"\n\
                 debut = \"2026-12-01T10:00\"\n"
            ),
        )
        .unwrap();
        gestion::planifier(
            pl.as_ref(),
            &gestion::Demande {
                profil: &Profil::charger(&chemin).unwrap(),
                chemin_profil: &chemin,
                config: None,
                dossier: DOSSIER_TESTS_MCP,
                cible: &cible,
                sid: SID_FICTIF,
                compte: &CompteTache::Connecte,
                maintenant: t(2, 12, 0).naive_local(),
            },
        )
        .unwrap();
    }
    // Planification de `a` devenue impossible à calculer (sans début) ;
    // historique de `b` illisible (un dossier à sa place).
    let a = d.path().join("a.toml");
    let texte = std::fs::read_to_string(&a).unwrap();
    std::fs::write(&a, texte.replace("debut = \"2026-12-01T10:00\"\n", "")).unwrap();
    std::fs::create_dir_all(syncrust_core::historique::chemin(&donnees, "suivi-b").unwrap())
        .unwrap();
    let acces = AccesTaches {
        connecter: Arc::new(move || Ok(Box::new(Partage(pl.clone())) as Box<_>)),
        donnees: donnees.clone(),
        exe: cible.exe.clone(),
    };
    let v = verifier(&acces, DOSSIER_TESTS_MCP, &donnees, t(3, 12, 0)).unwrap();
    assert_eq!(v.erreurs.len(), 2, "{:?}", v.erreurs);
    assert!(v.erreurs[0].starts_with("a : ") && v.erreurs[1].starts_with("b : "));
    assert_eq!(v.manquees.len(), 1);
    assert_eq!(v.manquees[0].profil, "c");
}
