//! Lot A v0.5 : `syncrust journal`.

use std::fs;
use std::process::Command;

fn syncrust(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(args)
        .output()
        .unwrap();
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn journal_formats_profil_dossier_et_purge() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    let p = t.path().join("p.toml");
    fs::write(
        &p,
        format!(
            "nom = \"p\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n[journal]\ngarder_nombre = 1\n",
            g.display(),
            t.path().join("d").display()
        ),
    )
    .unwrap();
    let ps = p.to_str().unwrap();
    assert_eq!(syncrust(&["run", ps]).0, 0);
    let j = t.path().join("journaux");
    fs::write(j.join("p_20200101-000000.jsonl"), "x").unwrap();
    let (c, texte, _) = syncrust(&["journal", ps]);
    assert_eq!(c, 0);
    assert!(texte.contains("Début") && texte.contains("Fin"), "{texte}");
    let (_, resume, _) = syncrust(&["journal", ps, "--format", "resume"]);
    assert!(resume.contains("Profil : p"), "{resume}");
    let (_, json, _) = syncrust(&["journal", ps, "--format", "json"]);
    assert!(json.trim_start().starts_with('['), "{json}");
    let (_, html, _) = syncrust(&["journal", ps, "--format", "html"]);
    assert!(html.starts_with("<!DOCTYPE html>"));
    let (_, liste, _) = syncrust(&["journal", j.to_str().unwrap()]);
    assert!(liste.contains("p_20200101-000000.jsonl"));
    let (c, sortie, _) = syncrust(&["journal", "purger", ps]);
    assert_eq!(c, 0, "{sortie}");
    assert!(!j.join("p_20200101-000000.jsonl").exists());
}
