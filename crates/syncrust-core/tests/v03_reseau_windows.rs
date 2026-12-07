//! Lot C, Windows seulement : connexion à un vrai partage SMB avec les
//! identifiants du coffre, puis plus aucune connexion après l'exécution.
//!
//! Ces tests sont `#[ignore]` : ils exigent un partage local et un compte de
//! test (créés par une étape de la CI, ou une fois à la main pour la recette
//! R-72), décrits par trois variables d'environnement :
//!
//! - `SYNCRUST_TEST_UNC` : le partage, par ADRESSE IP pour éviter l'erreur 1219
//!   face à `localhost` (ex. `\\127.0.0.1\sr_test`) ;
//! - `SYNCRUST_TEST_UTILISATEUR` : le compte de test ;
//! - `SYNCRUST_TEST_MOT_DE_PASSE` : son mot de passe.
//!
//! Ils partagent un même serveur SMB : lancez-les en série
//! (`-- --include-ignored --test-threads=1`).
//!
//! Lancement : `cargo test -p syncrust-core --test v03_reseau_windows -- --include-ignored`.
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use syncrust_core::reseau::{connecter_profil, racine_unc, Connecteur, ConnecteurWindows};
use syncrust_core::{
    lancer_avec_options, Coffre, ConnexionReseau, Erreur, Journal, Mode, OptionsLancement, Profil,
    Secret,
};

struct Config {
    partage: String,
    utilisateur: String,
    mot_de_passe: String,
}

fn config() -> Config {
    let lire = |n: &str| {
        std::env::var(n).unwrap_or_else(|_| panic!("variable d'environnement {n} absente"))
    };
    Config {
        partage: lire("SYNCRUST_TEST_UNC"),
        utilisateur: lire("SYNCRUST_TEST_UTILISATEUR"),
        mot_de_passe: lire("SYNCRUST_TEST_MOT_DE_PASSE"),
    }
}

fn options(c: &Config, mot_de_passe: &str) -> OptionsLancement {
    let mut coffre = Coffre::en_memoire();
    coffre
        .definir(
            "partage-test",
            Secret::nouveau(&c.utilisateur, mot_de_passe),
        )
        .unwrap();
    OptionsLancement {
        coffre: Some(Arc::new(coffre)),
        ..Default::default()
    }
}

fn profil(droite: &str, sans_courante: bool) -> Profil {
    let mut p = Profil::nouveau("essai-reseau", "gauche", droite, Mode::Sauvegarde);
    p.reseau.droite = Some(ConnexionReseau {
        identifiant: "partage-test".into(),
        identifiant_d_abord: true,
        sans_identite_courante: sans_courante,
        ne_pas_deconnecter: false,
    });
    p
}

fn racine(c: &Config) -> String {
    racine_unc(&c.partage).expect("SYNCRUST_TEST_UNC doit être de la forme \\\\hote\\partage")
}

#[test]
#[ignore = "exige un partage SMB et un compte de test (SYNCRUST_TEST_UNC…)"]
fn connexion_avec_identifiants_puis_deconnexion() {
    let c = config();
    let r = racine(&c);
    let dossier = format!(
        "{}\\syncrust_{}",
        c.partage.trim_end_matches('\\'),
        std::process::id()
    );
    let p = profil(&dossier, true);
    let o = options(&c, &c.mot_de_passe);
    let mut j = Journal::new();

    let connexions = connecter_profil(&p, o.coffre.as_deref(), &o, &mut j).unwrap();
    assert_eq!(connexions.len(), 1, "{}", j.contenu());
    // Le partage est accessible avec ces identifiants.
    fs::create_dir_all(&dossier).unwrap();
    fs::write(PathBuf::from(&dossier).join("t.txt"), "contenu").unwrap();
    assert_eq!(
        fs::read_to_string(PathBuf::from(&dossier).join("t.txt")).unwrap(),
        "contenu"
    );
    // Le journal nomme l'utilisateur, jamais le mot de passe.
    let journal = j.contenu();
    assert!(journal.contains(&c.utilisateur), "{journal}");
    assert!(!journal.contains(&c.mot_de_passe));
    fs::remove_dir_all(&dossier).unwrap();

    assert!(ConnecteurWindows.utilisateur_connecte(&r).is_some());
    drop(connexions);
    assert!(
        ConnecteurWindows.utilisateur_connecte(&r).is_none(),
        "la connexion doit être fermée avec la Session"
    );
}

#[test]
#[ignore = "exige un partage SMB et un compte de test (SYNCRUST_TEST_UNC…)"]
fn mauvais_mot_de_passe_message_sans_fuite() {
    let c = config();
    let r = racine(&c);
    let p = profil(&c.partage, true);
    let faux = "Mot-de-passe-Faux-Zk93";
    let o = options(&c, faux);
    let mut j = Journal::new();
    let e = connecter_profil(&p, o.coffre.as_deref(), &o, &mut j).unwrap_err();
    assert!(matches!(e, Erreur::Reseau(_)), "{e:?}");
    let m = e.to_string();
    assert!(
        m.contains("identifiants refusés") || m.contains("1326"),
        "{m}"
    );
    assert!(!m.contains(faux) && !j.contenu().contains(faux));
    assert!(ConnecteurWindows.utilisateur_connecte(&r).is_none());
}

#[test]
#[ignore = "exige un partage SMB et un compte de test (SYNCRUST_TEST_UNC…)"]
fn execution_complete_vers_le_partage_puis_plus_aucune_connexion() {
    let c = config();
    let r = racine(&c);
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "alpha").unwrap();
    let dossier = format!(
        "{}\\syncrust_run_{}",
        c.partage.trim_end_matches('\\'),
        std::process::id()
    );
    let mut p = profil(&dossier, true);
    p.gauche = g;
    p.dossier_etat = Some(t.path().join("etat"));
    let o = options(&c, &c.mot_de_passe);
    let journaux = t.path().join("journaux");

    let rapport = lancer_avec_options(&p, false, &journaux, &o).unwrap();
    assert_eq!(rapport.copies, 1);
    assert!(rapport.erreurs.is_empty(), "{:?}", rapport.erreurs);
    assert!(
        ConnecteurWindows.utilisateur_connecte(&r).is_none(),
        "aucune connexion ne doit rester après l'exécution"
    );
    // Aucun mot de passe dans les journaux.
    for e in fs::read_dir(&journaux).unwrap().flatten() {
        let texte = fs::read_to_string(e.path()).unwrap();
        assert!(!texte.contains(&c.mot_de_passe), "{texte}");
        assert!(texte.contains(&c.utilisateur));
    }

    // Nettoyage : reconnexion le temps de supprimer le dossier d'essai.
    let mut j = Journal::new();
    let q = profil(&dossier, true);
    let connexions = connecter_profil(&q, o.coffre.as_deref(), &o, &mut j).unwrap();
    let _ = fs::remove_dir_all(&dossier);
    drop(connexions);
}
