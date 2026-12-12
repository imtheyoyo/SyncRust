//! `syncrust plan` doit refuser ce que `syncrust run` refuse (même développement vérifié).

use std::fs;
use std::process::Command;

#[test]
fn plan_refuse_un_developpement_trop_profond_comme_le_lancement() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("g")).unwrap();
    let mut variables = String::new();
    for i in 0..14 {
        variables.push_str(&format!("V{i} = \"%V{}%\"\n", i + 1));
    }
    variables.push_str("V14 = \"fin\"\n");
    let profil = t.path().join("p.toml");
    fs::write(
        &profil,
        format!(
            "nom = \"p\"\ngauche = \"g\"\ndroite = \"%V0%\"\nmode = \"sauvegarde\"\n[variables]\n{variables}"
        ),
    )
    .unwrap();
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .arg("plan")
        .arg(&profil)
        .current_dir(t.path())
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2));
    let erreur = String::from_utf8_lossy(&sortie.stderr);
    assert!(erreur.contains("trop profond"), "{erreur}");
}

#[test]
fn plan_refuse_une_exclusion_de_versions_qui_exclut_tout() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("g")).unwrap();
    let profil = t.path().join("p.toml");
    fs::write(
        &profil,
        "nom = \"p\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n[versions]\ndroite = true\nexclusions = [\"**\"]\n",
    )
    .unwrap();
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .arg("plan")
        .arg(&profil)
        .current_dir(t.path())
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2));
    let erreur = String::from_utf8_lossy(&sortie.stderr);
    assert!(erreur.contains("exclusion de versions"), "{erreur}");
}

#[test]
fn profil_distant_utilise_le_client_injecte() {
    // La fabrique réelle est injectée : le client FTP (lot C) tente la
    // connexion (aucun serveur à l'écoute) et échoue sans rien créer.
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("g")).unwrap();
    let profil = t.path().join("p.toml");
    fs::write(
        &profil,
        "nom = \"p\"\ngauche = \"g\"\ndroite = \"ftp://127.0.0.1:2121/x\"\nmode = \"sauvegarde\"\n",
    )
    .unwrap();
    for args in [vec!["plan"], vec!["run", "--simulation"], vec!["run"]] {
        let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
            .args(&args)
            .arg(&profil)
            .current_dir(t.path())
            .output()
            .unwrap();
        assert_eq!(sortie.status.code(), Some(2), "{args:?}");
        let erreur = String::from_utf8_lossy(&sortie.stderr);
        assert!(
            erreur.contains("ftp://127.0.0.1:2121/x"),
            "{args:?} : {erreur}"
        );
    }
    assert!(!t.path().join("ftp:").exists());
}
