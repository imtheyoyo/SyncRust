//! Lot F : `syncrust veille` de bout en bout (processus enfant `syncrustw run`,
//! instance unique, état, arrêt).

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn attendre<T>(max: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let debut = Instant::now();
    while debut.elapsed() < max {
        if let Some(x) = f() {
            return Some(x);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

#[test]
fn veille_lance_un_enfant_puis_s_arrete() {
    let t = tempfile::tempdir().unwrap();
    let donnees = t.path().join("data");
    let profils = t.path().join("profils");
    let g = t.path().join("g");
    fs::create_dir_all(&profils).unwrap();
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    fs::write(
        profils.join("p.toml"),
        format!(
            "nom = \"p\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n\
             [[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\nau_demarrage = true\n",
            g.display(),
            t.path().join("d").display()
        ),
    )
    .unwrap();
    let mut veille = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .arg("veille")
        .arg("--donnees")
        .arg(&donnees)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let etat = donnees.join("veille").join("etat.json");
    let lu = attendre(Duration::from_secs(30), || {
        let texte = fs::read_to_string(&etat).ok()?;
        texte.contains("\"code\": 0").then_some(texte)
    });
    let copie = t.path().join("d").join("a.txt").exists();
    // Seconde veille sur les mêmes données : refusée.
    let seconde = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["veille", "--donnees"])
        .arg(&donnees)
        .output()
        .unwrap();
    let sortie_etat = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["veille", "etat", "--donnees"])
        .arg(&donnees)
        .output()
        .unwrap();
    let arret = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["veille", "arreter", "--donnees"])
        .arg(&donnees)
        .output()
        .unwrap();
    let code = attendre(Duration::from_secs(20), || veille.try_wait().unwrap());
    if code.is_none() {
        let _ = veille.kill();
    }
    let lu = lu.expect("exécution du profil dans etat.json");
    assert!(lu.contains("\"declencheur\": \"periodique\""), "{lu}");
    assert!(copie, "copie faite par l'enfant");
    assert_eq!(seconde.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&seconde.stderr).contains("déjà en cours"));
    let e = String::from_utf8_lossy(&sortie_etat.stdout);
    assert!(
        e.contains("Veille active") && e.contains("- p [actif]"),
        "{e}"
    );
    assert_eq!(arret.status.code(), Some(0));
    assert_eq!(code.and_then(|c| c.code()), Some(0));
    // Journal de la veille, enfant journalisé avec le déclencheur.
    let journaux: Vec<_> = fs::read_dir(donnees.join("veille").join("journaux"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    assert_eq!(journaux.len(), 1);
    let j = fs::read_to_string(&journaux[0]).unwrap();
    assert!(j.contains("lancement de p (periodique"), "{j}");
    assert!(j.contains("veille arrêtée"), "{j}");
    let jp: Vec<_> = fs::read_dir(profils.join("journaux"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    assert_eq!(jp.len(), 1);
    assert!(fs::read_to_string(&jp[0])
        .unwrap()
        .contains(r#""declencheur":{"type":"periodique"}"#));
    // Après l'arrêt.
    let s = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["veille", "etat", "--donnees"])
        .arg(&donnees)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&s.stdout).contains("Aucune veille en cours"));
    let s = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(["veille", "arreter", "--donnees"])
        .arg(&donnees)
        .output()
        .unwrap();
    assert_eq!(s.status.code(), Some(1));
}
