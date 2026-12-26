//! Lot 0 v0.5 : options de `run`, binaire sans console `syncrustw`,
//! aperçu de la tâche de la veille.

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
fn veille_installer_apercu_xml() {
    let t = tempfile::tempdir().unwrap();
    let syncrust = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_syncrust"))
            .args(args)
            .output()
            .unwrap()
    };
    // Données par défaut : pas de --donnees dans l'action.
    let o = syncrust(&["veille", "installer", "--xml"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let x = String::from_utf8_lossy(&o.stdout);
    for morceau in [
        "<LogonTrigger><Enabled>true</Enabled><UserId>S-1-",
        "<LogonType>InteractiveToken</LogonType>",
        "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
        "<Arguments>veille</Arguments>",
        "syncrustw",
        "&quot;type&quot;:&quot;veille&quot;",
    ] {
        assert!(x.contains(morceau), "absent : {morceau}\n{x}");
    }
    // Autre dossier de données : transmis, en absolu.
    let d = t.path().join("autres données");
    let o = syncrust(&[
        "veille",
        "installer",
        "--xml",
        "--donnees",
        d.to_str().unwrap(),
    ]);
    let x = String::from_utf8_lossy(&o.stdout);
    assert!(
        x.contains(&format!(
            "<Arguments>veille --donnees &quot;{}&quot;</Arguments>",
            d.display()
        )),
        "{x}"
    );
    // --profils n'est pas gardé par la tâche : refus clair.
    let o = syncrust(&["veille", "--profils", "x.toml", "installer"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("[veille] profils"));
    // Hors Windows : pas de Planificateur.
    if !cfg!(windows) {
        for c in ["installer", "desinstaller"] {
            let o = syncrust(&["veille", c]);
            assert_eq!(o.status.code(), Some(2), "{c}");
            assert!(String::from_utf8_lossy(&o.stderr).contains("Windows"));
        }
    }
}

#[test]
fn configuration_globale_illisible_l_execution_a_lieu() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path());
    let data = t.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("syncrust.toml"), "[veille\nfaute").unwrap();
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--donnees"])
        .arg(&data)
        .arg(&p)
        .output()
        .unwrap();
    // Sauvegarde faite, avec un avertissement (code 1).
    assert_eq!(sortie.status.code(), Some(1), "{sortie:?}");
    assert!(t.path().join("d/a.txt").is_file());
    let j = premier_jsonl(&t.path().join("journaux"));
    assert!(j.contains("syncrust.toml illisible"), "{j}");
}

#[test]
fn run_manuel_leve_le_blocage_de_la_veille() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path());
    let donnees = t.path().join("data");
    let charge = syncrust_core::Profil::charger(&p).unwrap();
    let cle = syncrust_core::VerrouProfil::cle(&charge, Some(&p));
    let volumes = syncrust_planif::veille::volumes::VolumesAttendus::sur_disque(&donnees);
    let places = syncrust_planif::veille::volumes::places(&cle, &charge, &p);
    for x in &places {
        volumes.retenir(x, "volume:autre").unwrap();
    }
    let lancer = |suite: &[&str]| {
        let s = Command::new(env!("CARGO_BIN_EXE_syncrust"))
            .arg("run")
            .args(suite)
            .arg("--donnees")
            .arg(&donnees)
            .arg(&p)
            .output()
            .unwrap();
        assert_eq!(s.status.code(), Some(0), "{s:?}");
        String::from_utf8_lossy(&s.stdout).into_owned()
    };
    // Simulation, lancement par une tâche ou par la veille : rien ne change.
    for suite in [
        &["--simulation"][..],
        &["--declencheur", "planificateur"],
        &["--declencheur", "periodique"],
    ] {
        assert!(!lancer(suite).contains("Veille :"));
    }
    for x in &places {
        assert_eq!(volumes.attendu(x).as_deref(), Some("volume:autre"));
    }
    assert!(lancer(&[]).contains("Veille : disque(s)"));
    for x in &places {
        assert_ne!(volumes.attendu(x).as_deref(), Some("volume:autre"));
    }
    assert!(!lancer(&[]).contains("Veille :"));
}
