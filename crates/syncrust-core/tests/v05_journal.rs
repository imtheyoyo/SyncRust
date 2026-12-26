//! Lot A v0.5 : journal HTML, rotation, lecture.

use std::fs;
use std::path::Path;
use syncrust_core::journal::{html, lire_journal, rotation, Evenement, Fin, Ligne, Niveau};
use syncrust_core::{lancer_avec_options, Mode, OptionsLancement, Profil};

fn evenements(nom_fichier: &str) -> Vec<Evenement> {
    use syncrust_core::journal::Entete;
    use syncrust_core::Declenchement;
    let mut e = Entete::nouveau("P & <Q>", None, "miroir", false, Declenchement::Manuel);
    e.t = "2026-01-01T10:00:00.000+01:00".into();
    let l = |niveau, msg: &str| {
        Evenement::Ligne(Ligne {
            t: "2026-01-01T10:00:01.000+01:00".into(),
            niveau,
            msg: msg.into(),
        })
    };
    let mut f = Fin::nouveau(
        1,
        8123,
        serde_json::json!({"copies":3,"octets":2048,"erreurs":[],"conflits":["a.txt : deux versions"]}),
    );
    f.t = "2026-01-01T10:00:09.000+01:00".into();
    vec![
        Evenement::Debut(e),
        l(Niveau::Info, "Début"),
        l(Niveau::Detail, &format!("Copie G->D {nom_fichier}")),
        l(Niveau::Avertissement, &format!("Lecture de {nom_fichier}")),
        l(Niveau::Erreur, "échec 'x' \"y\""),
        Evenement::Fin(f),
    ]
}

/// Vérifie que les balises non vides sont bien appariées.
fn balises_fermees(page: &str) {
    const VIDES: [&str; 3] = ["meta", "br", "hr"];
    let mut pile: Vec<String> = Vec::new();
    let mut reste = page;
    if let Some(r) = reste.strip_prefix("<!DOCTYPE html>") {
        reste = r;
    }
    while let Some(i) = reste.find('<') {
        reste = &reste[i + 1..];
        let j = reste.find('>').expect("balise non terminée");
        let corps = &reste[..j];
        reste = &reste[j + 1..];
        if let Some(nom) = corps.strip_prefix('/') {
            assert_eq!(pile.pop().as_deref(), Some(nom), "fermeture inattendue");
        } else {
            let nom = corps.split_whitespace().next().unwrap().to_string();
            if !VIDES.contains(&nom.as_str()) {
                pile.push(nom);
            }
        }
    }
    assert!(pile.is_empty(), "balises non fermées : {pile:?}");
}

#[test]
fn html_sans_ressource_externe_et_echappe() {
    let page = html::rendre(&evenements("<script>alert(1)</script>.txt")).unwrap();
    for interdit in ["<script", "src=", "href=\"http", "@import", "url("] {
        assert!(!page.contains(interdit), "{interdit} présent");
    }
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;.txt"));
    assert!(page.contains("Content-Security-Policy"));
    assert!(page.contains("default-src 'none'"));
    assert!(page.contains("P &amp; &lt;Q&gt;"));
    assert!(page.contains("échec &#39;x&#39; &quot;y&quot;"));
    assert!(page.contains("a.txt : deux versions"));
    balises_fermees(&page);
}

#[test]
fn html_journal_incomplet_et_detail_tronque() {
    let mut e = evenements("x");
    e.pop();
    let page = html::rendre(&e).unwrap();
    assert!(page.contains("Incomplet"));
    balises_fermees(&page);
    let mut g = e;
    for i in 0..html::MAX_LIGNES_DETAIL + 5 {
        g.push(Evenement::Ligne(Ligne {
            t: "2026-01-01T10:00:01.000+01:00".into(),
            niveau: Niveau::Detail,
            msg: format!("d{i}"),
        }));
    }
    let page = html::rendre(&g).unwrap();
    assert!(page.contains("détail complet dans le JSONL"));
    assert!(!page.contains(&format!(">d{}<", html::MAX_LIGNES_DETAIL + 1)));
    balises_fermees(&page);
}

fn touch(d: &Path, n: &str) {
    fs::write(d.join(n), n).unwrap();
}

fn restants(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn banc_rotation() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    for n in [
        "A_20261201-100000.jsonl",
        "A_20261201-110000.jsonl",
        "A_20261203-100000.jsonl",
        "A_20261203-100000.html",
        "A_20261205-100000.log",
        "A_20261206-100000.jsonl",
        "A_20261206-100000_2.jsonl",
        "A_B_20261130-100000.jsonl",
        "A_notes.txt",
        "Photos_notes.txt",
    ] {
        touch(t.path(), n);
    }
    t
}

#[test]
fn rotation_n_seul() {
    let t = banc_rotation();
    let (s, a) = rotation::appliquer(t.path(), "A", 3, 0, None).unwrap();
    assert!(a.is_empty());
    assert_eq!(s.len(), 4, "{s:?}");
    let r = restants(t.path());
    assert!(r.contains(&"A_20261206-100000_2.jsonl".to_string()));
    assert!(r.contains(&"A_20261206-100000.jsonl".to_string()));
    assert!(r.contains(&"A_20261205-100000.log".to_string()));
    assert!(!r.contains(&"A_20261203-100000.html".to_string()));
    // Fichiers étrangers et profil A_B intacts.
    for n in [
        "A_B_20261130-100000.jsonl",
        "A_notes.txt",
        "Photos_notes.txt",
    ] {
        assert!(r.contains(&n.to_string()), "{n}");
    }
}

#[test]
fn rotation_d_seul_jours_distincts() {
    let t = banc_rotation();
    // Jours avec exécution : 01, 03, 05, 06. D=2 : 05 et 06 gardés.
    rotation::appliquer(t.path(), "A", 0, 2, None).unwrap();
    let r = restants(t.path());
    assert!(!r.iter().any(|n| n.starts_with("A_20261201")));
    assert!(!r.iter().any(|n| n.starts_with("A_20261203")));
    assert!(r.contains(&"A_20261205-100000.log".to_string()));
    assert_eq!(r.iter().filter(|n| n.starts_with("A_20261206")).count(), 2);
}

#[test]
fn rotation_n_et_d_n_prioritaire() {
    let t = banc_rotation();
    // D=4 garderait tout (5 groupes de 4 jours... tous) ; N=2 l'emporte.
    rotation::appliquer(t.path(), "A", 2, 4, None).unwrap();
    let r = restants(t.path());
    let a: Vec<_> = r.iter().filter(|n| n.starts_with("A_2026")).collect();
    assert_eq!(a.len(), 2, "{a:?}");
}

#[test]
fn rotation_zero_zero_rien_et_en_cours_garde() {
    let t = banc_rotation();
    let (s, _) = rotation::appliquer(t.path(), "A", 0, 0, None).unwrap();
    assert!(s.is_empty());
    rotation::appliquer(t.path(), "A", 1, 0, Some("A_20261201-100000")).unwrap();
    let r = restants(t.path());
    assert!(r.contains(&"A_20261201-100000.jsonl".to_string()));
    assert!(r.contains(&"A_20261206-100000_2.jsonl".to_string()));
    assert!(!r.contains(&"A_20261205-100000.log".to_string()));
}

#[cfg(unix)]
#[test]
fn rotation_ne_suit_jamais_un_lien() {
    let t = banc_rotation();
    let ext = tempfile::tempdir().unwrap();
    fs::write(ext.path().join("cible"), "x").unwrap();
    std::os::unix::fs::symlink(
        ext.path().join("cible"),
        t.path().join("A_20200101-000000.jsonl"),
    )
    .unwrap();
    rotation::appliquer(t.path(), "A", 1, 0, None).unwrap();
    assert!(t
        .path()
        .join("A_20200101-000000.jsonl")
        .symlink_metadata()
        .is_ok());
    assert!(ext.path().join("cible").exists());
}

#[test]
fn lecture_tronquee_champ_inconnu_et_log() {
    let t = tempfile::tempdir().unwrap();
    let c = "{\"v\":1,\"type\":\"debut\",\"t\":\"2026-01-01T00:00:00.000+01:00\",\"profil\":\"p\",\"mode\":\"miroir\",\"simulation\":false,\"version\":\"0.5.0\",\"nouveau\":1}\n\
             {\"v\":1,\"type\":\"ligne\",\"t\":\"2026-01-01T00:00:01.000+01:00\",\"niveau\":\"info\",\"msg\":\"ok\",\"extra\":[1]}\n\
             {\"v\":1,\"type\":\"ligne\",\"t\":\"2026-01-0";
    let f = t.path().join("p_20260101-000000.jsonl");
    fs::write(&f, c).unwrap();
    let j = lire_journal(&f).unwrap();
    assert!(j.incomplet);
    assert!(j.fin.is_none());
    assert_eq!(j.lignes.len(), 1);
    assert_eq!(j.entete.as_ref().unwrap().profil, "p");
    assert!(j.resume().contains("incomplet"));
    assert_eq!(j.en_json().as_array().unwrap().len(), 2);

    let log = t.path().join("p_20260101-000000.log");
    fs::write(
        &log,
        "[2026-01-01 00:00:00] Début\n[2026-01-01 00:00:01] AVERTISSEMENT : a\nsuite\n[2026-01-01 00:00:02]   Copie x\n",
    )
    .unwrap();
    let j = lire_journal(&log).unwrap();
    assert!(!j.incomplet);
    assert_eq!(j.lignes.len(), 3);
    assert_eq!(j.lignes[1].niveau, Niveau::Avertissement);
    assert_eq!(j.lignes[1].msg, "a\nsuite");
    assert_eq!(j.lignes[2].niveau, Niveau::Detail);
    assert_eq!(
        j.en_texte(),
        fs::read_to_string(&log).unwrap(),
        "aller-retour du .log"
    );
}

#[test]
fn moteur_ecrit_html_et_applique_la_rotation() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    let d = t.path().join("d");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    // `<` et `>` sont interdits dans un nom Windows : `&` et `'` testent l'échappement.
    fs::write(g.join("a&b'c.txt"), "x").unwrap();
    let j = t.path().join("journaux");
    fs::create_dir_all(&j).unwrap();
    for n in [
        "p_20200101-000000.jsonl",
        "p_20200102-000000.jsonl",
        "p_notes.txt",
    ] {
        touch(&j, n);
    }
    let mut p = Profil::nouveau("p", &g, &d, Mode::Sauvegarde);
    p.dossier_etat = Some(t.path().join("etat"));
    p.journal.garder_nombre = 1;
    let r = lancer_avec_options(
        &p,
        false,
        &j,
        &OptionsLancement {
            verbeux: true,
            ..OptionsLancement::default()
        },
    )
    .unwrap();
    let html = r.journal_html.expect("html");
    let page = fs::read_to_string(html).unwrap();
    assert!(!page.contains("<script"));
    assert!(page.contains("a&amp;b&#39;c.txt"));
    let r = restants(&j);
    assert!(!r.contains(&"p_20200101-000000.jsonl".to_string()));
    assert!(r.contains(&"p_notes.txt".to_string()));
    assert_eq!(r.iter().filter(|n| n.ends_with(".jsonl")).count(), 1);
}
