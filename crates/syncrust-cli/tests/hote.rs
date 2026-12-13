//! `syncrust hote` : lister, oublier, vérifier (connexion sans authentification)
//! contre le serveur SFTP de test.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use syncrust_serveurs_test::{OptionsServeurs, Regeneration, Serveurs};

fn hote(donnees: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .arg("hote")
        .arg("--donnees")
        .arg(donnees)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn texte(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn verifier_memorise_sans_authentification_puis_detecte_le_changement() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().join("racine");
    let donnees = t.path().join("data");
    let mut serveurs = Serveurs::demarrer(OptionsServeurs::nouvelles(racine)).unwrap();
    let infos = serveurs.infos();
    let url = format!("sftp://127.0.0.1:{}/", infos.sftp);
    let cle = format!("[127.0.0.1]:{}", infos.sftp);

    // Sans --oui et sans console : l'empreinte est affichée, rien n'est mémorisé.
    let o = hote(&donnees, &["verifier", &url]);
    let sortie = texte(&o);
    assert_eq!(o.status.code(), Some(1), "{sortie}");
    assert!(sortie.contains(&infos.empreinte_cle_hote), "{sortie}");
    assert!(!donnees.join("hotes_connus").exists());
    assert!(hote(&donnees, &["lister"]).stdout.is_empty());

    // --oui : mémorisée. Aucun coffre n'existe : aucune authentification.
    let o = hote(&donnees, &["verifier", &url, "--oui"]);
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(!donnees.join("secrets").exists(), "le coffre n'est pas lu");
    let liste = texte(&hote(&donnees, &["lister"]));
    assert!(
        liste.contains(&cle) && liste.contains(&infos.empreinte_cle_hote),
        "{liste}"
    );

    // Deuxième vérification : déjà mémorisée.
    let o = hote(&donnees, &["verifier", &url]);
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(texte(&o).contains("déjà mémorisée"));

    // Clé changée : refus net, même avec --oui, fichier inchangé.
    let avant = std::fs::read_to_string(donnees.join("hotes_connus")).unwrap();
    serveurs.regenerer(Regeneration::CleHote).unwrap();
    let nouvelle = serveurs.infos().empreinte_cle_hote;
    assert_ne!(nouvelle, infos.empreinte_cle_hote);
    let o = hote(&donnees, &["verifier", &url, "--oui"]);
    let sortie = texte(&o);
    assert_eq!(o.status.code(), Some(1), "{sortie}");
    assert!(
        sortie.contains("A CHANGÉ") && sortie.contains(&nouvelle),
        "{sortie}"
    );
    assert_eq!(
        std::fs::read_to_string(donnees.join("hotes_connus")).unwrap(),
        avant
    );

    // Oubli, puis mémorisation de la nouvelle clé.
    let o = hote(&donnees, &["oublier", &cle]);
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    let o = hote(&donnees, &["oublier", &cle]);
    assert_eq!(o.status.code(), Some(1), "hôte déjà oublié");
    let o = hote(&donnees, &["verifier", &url, "--oui"]);
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(texte(&hote(&donnees, &["lister"])).contains(&nouvelle));
    serveurs.arreter();
}

#[test]
fn verifier_refuse_ce_qui_n_est_pas_une_url_sftp() {
    let t = tempfile::tempdir().unwrap();
    for url in ["ftp://127.0.0.1:21/", "C:\\dossier", "ftp://u:Secret99@h/x"] {
        let o = hote(t.path(), &["verifier", url]);
        let sortie = texte(&o);
        assert_eq!(o.status.code(), Some(2), "{url} : {sortie}");
        assert!(!sortie.contains("Secret99"), "{sortie}");
    }
}

#[test]
fn verifier_demande_l_algorithme_deja_memorise() {
    // Le serveur offre une clé Ed25519 puis une clé ECDSA ; l'hôte connu
    // est l'ECDSA : pas de fausse alerte « A CHANGÉ ».
    let t = tempfile::tempdir().unwrap();
    let donnees = t.path().join("data");
    std::fs::create_dir_all(&donnees).unwrap();
    let serveurs = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().join("racine"))).unwrap();
    let infos = serveurs.infos();
    let url = format!("sftp://127.0.0.1:{}/", infos.sftp);
    let cible = syncrust_core::analyser_url(&url).unwrap().unwrap();
    let ecdsa =
        syncrust_distant::sftp::lire_cle_hote(&cible, 10, Some("ecdsa-sha2-nistp256")).unwrap();
    assert_eq!(ecdsa.empreinte, infos.empreinte_cle_hote_ecdsa);
    let defaut = syncrust_distant::sftp::lire_cle_hote(&cible, 10, None).unwrap();
    assert_eq!(defaut.empreinte, infos.empreinte_cle_hote);
    let mut h = syncrust_core::distant::hotes_connus::HotesConnus::charger(&donnees).unwrap();
    h.ajouter(ecdsa);
    h.enregistrer(&donnees).unwrap();
    let o = hote(&donnees, &["verifier", &url]);
    let sortie = texte(&o);
    assert_eq!(o.status.code(), Some(0), "{sortie}");
    assert!(sortie.contains("déjà mémorisée"), "{sortie}");
    assert!(!sortie.contains("A CHANGÉ"), "{sortie}");
    serveurs.arreter();
}
