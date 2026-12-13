//! Lot 0 v0.5 : options de `run`, binaire sans console `syncrustw`,
//! sous-commandes en bouchons.

use std::fs;
use std::path::Path;
use std::process::Command;

fn profil(dossier: &Path) -> std::path::PathBuf {
    let g = dossier.join("g");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    let p = dossier.join("p.toml");
    fs::write(
        &p,
        format!(
            "nom = \"p\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n",
            g.display(),
            dossier.join("d").display()
        ),
    )
    .unwrap();
    p
}

fn premier_jsonl(dossier: &Path) -> String {
    let f = fs::read_dir(dossier)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .expect("un .jsonl");
    fs::read_to_string(f).unwrap()
}

#[test]
fn run_avec_declencheur_et_donnees() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path());
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args([
            "run",
            "--simulation",
            "--declencheur",
            "planificateur",
            "--donnees",
        ])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
    let j = premier_jsonl(&t.path().join("journaux"));
    assert!(
        j.contains(r#""declencheur":{"type":"planificateur"}"#),
        "{j}"
    );
    // Déclencheur illisible : erreur de la CLI, code 2.
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--declencheur", "minuteur"])
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2));
    // Configuration globale illisible : refus clair.
    fs::create_dir_all(t.path().join("data")).unwrap();
    fs::write(t.path().join("data").join("syncrust.toml"), "version = [").unwrap();
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--simulation", "--donnees"])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&sortie.stderr).contains("configuration globale"));
}

#[test]
fn syncrustw_ecrit_un_journal_de_lancement_sur_erreur() {
    let t = tempfile::tempdir().unwrap();
    let donnees = t.path().join("data");
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrustw"))
        .args(["run", "--declencheur", "planificateur", "--donnees"])
        .arg(&donnees)
        .arg(t.path().join("absent.toml"))
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2));
    let j = premier_jsonl(&donnees.join("journaux"));
    assert!(
        j.contains(r#""type":"debut""#) && j.contains(r#""niveau":"erreur""#),
        "{j}"
    );
    assert!(
        j.contains(r#""type":"fin""#) && j.contains(r#""code":2"#),
        "{j}"
    );
    let nom = fs::read_dir(donnees.join("journaux"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    assert!(nom.to_string_lossy().starts_with("lancement_"));
    // Même exécution réussie que syncrust.
    let p = profil(t.path());
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrustw"))
        .args(["run", "--simulation"])
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
}

#[test]
fn sous_commandes_v05_en_bouchons() {
    for args in [
        vec!["taches"],
        vec!["planifier", "p.toml", "--compte", "sans_mot_de_passe"],
        vec!["deplanifier", "p.toml"],
        vec!["veille", "etat"],
        vec!["journal", "x.jsonl", "--format", "resume"],
        vec!["journal", "purger", "p.toml"],
        vec!["notifications", "enregistrer"],
    ] {
        let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(sortie.status.code(), Some(2), "{args:?}");
        let e = String::from_utf8_lossy(&sortie.stderr);
        assert!(e.contains("non implémenté"), "{args:?} : {e}");
    }
}
