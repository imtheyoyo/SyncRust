//! Lot D v0.5 : `syncrust run` notifie (webhook contre le récepteur de test),
//! code de retour inchangé par un échec de notification (P5),
//! `syncrust notifications essayer`.

use std::fs;
use std::path::Path;
use std::process::Command;
use syncrust_serveurs_test::{OptionsServeurs, PannesHttp, Serveurs};

fn profil(dossier: &Path, port: u16, extra: &str) -> std::path::PathBuf {
    let g = dossier.join("g");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    let p = dossier.join("w.toml");
    fs::write(
        &p,
        format!(
            "nom = \"w\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n\n\
             [notifications]\npas_en_simulation = false\n{extra}\n\
             [[notifications.webhook]]\nurl = \"http://127.0.0.1:{port}/fin?r=%RUNRESULT%&c=%CODE%\"\n\
             delai_s = 3\nessais = 1\n",
            g.display(),
            dossier.join("d").display()
        ),
    )
    .unwrap();
    p
}

fn jsonl(dossier: &Path) -> String {
    let f = fs::read_dir(dossier)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .expect("un .jsonl");
    fs::read_to_string(f).unwrap()
}

#[test]
fn run_notifie_et_garde_le_code() {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().join("srv"))).unwrap();
    let port = s.infos().http;
    let p = profil(t.path(), port, "");
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--declencheur", "planificateur", "--donnees"])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
    let q = s.requetes_recues(true);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].chemin, "/fin?r=R%C3%A9ussite&c=0");
    let j = jsonl(&t.path().join("journaux"));
    assert!(
        j.contains(r#""type":"notification""#) && j.contains(r#""canal":"webhook","reussi":true"#),
        "{j}"
    );
    // Échec du webhook : événement au journal, code inchangé (P5).
    fs::remove_dir_all(t.path().join("journaux")).unwrap();
    s.configurer_http(PannesHttp {
        statut: Some(500),
        ..Default::default()
    });
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--declencheur", "planificateur", "--donnees"])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
    let j = jsonl(&t.path().join("journaux"));
    assert!(j.contains(r#""canal":"webhook","reussi":false"#), "{j}");
    assert!(!j.contains("/fin?"), "URL non réduite : {j}");
}

#[test]
fn pas_manuel_filtre_run_manuel() {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().join("srv"))).unwrap();
    let p = profil(t.path(), s.infos().http, "pas_manuel = true");
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["run", "--donnees"])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
    assert!(s.requetes_recues(true).is_empty());
}

#[test]
fn essayer_un_canal() {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().join("srv"))).unwrap();
    let p = profil(t.path(), s.infos().http, "quand = \"echec\"");
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args([
            "notifications",
            "essayer",
            "--canal",
            "webhook",
            "--donnees",
        ])
        .arg(t.path().join("data"))
        .arg(&p)
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(0), "{sortie:?}");
    assert!(String::from_utf8_lossy(&sortie.stdout).contains("webhook : réussi"));
    assert_eq!(s.requetes_recues(true).len(), 1);
    // Canal absent du profil, canal inconnu : erreur, code 2.
    for canal in ["email", "pushover"] {
        let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
            .args(["notifications", "essayer", "--canal", canal])
            .arg(&p)
            .output()
            .unwrap();
        assert_eq!(sortie.status.code(), Some(2), "{canal} {sortie:?}");
    }
}

#[cfg(not(windows))]
#[test]
fn enregistrer_hors_windows_refuse() {
    let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["notifications", "enregistrer"])
        .output()
        .unwrap();
    assert_eq!(sortie.status.code(), Some(2), "{sortie:?}");
    assert!(String::from_utf8_lossy(&sortie.stderr).contains("que sous Windows"));
}
