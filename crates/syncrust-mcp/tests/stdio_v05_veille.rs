//! Lot F v0.5 : outils de la veille (`syncrust_veille_*`), horloge simulée,
//! événements injectés, surveillance réelle des fichiers.

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
}

impl Serveur {
    fn lancer(racine: &std::path::Path, options: &[&str]) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let entree = enfant.stdin.take().unwrap();
        let sortie = BufReader::new(enfant.stdout.take().unwrap());
        Serveur {
            enfant,
            entree,
            sortie,
            id: 0,
        }
    }

    /// Appelle un outil ; renvoie `Ok(contenu JSON)` ou `Err(message d'erreur)`.
    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call",
                       "params":{"name":nom,"arguments":args}});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        let r: Value = serde_json::from_str(&l).unwrap();
        let texte = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        if r["result"]["isError"] == json!(true) {
            Err(texte)
        } else {
            Ok(serde_json::from_str(&texte).unwrap_or(Value::String(texte)))
        }
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

/// Écrit `r/<nom>.toml` (côtés `r/<nom>/g` et `r/<nom>/d`) avec `suite`.
fn profil(racine: &Path, nom: &str, mode: &str, suite: &str) {
    let d = racine.join("r");
    fs::create_dir_all(d.join(nom).join("g")).unwrap();
    fs::write(d.join(nom).join("g").join("a.txt"), nom).unwrap();
    fs::write(
        d.join(format!("{nom}.toml")),
        format!(
            "nom = \"{nom}\"\ngauche = 'r/{nom}/g'\ndroite = 'r/{nom}/d'\nmode = \"{mode}\"\n{suite}"
        ),
    )
    .unwrap();
}

fn executions(r: &Value) -> Vec<Value> {
    r["etat"]["executions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn periodique_avec_horloge_simulee() {
    // R-20.
    let t = tempfile::tempdir().unwrap();
    profil(
        t.path(),
        "v1",
        "sauvegarde",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\nfenetre = \"08:00-10:00\"\n",
    );
    let mut s = Serveur::lancer(t.path(), &[]);
    // Sans veille : erreur claire.
    assert!(s
        .outil("syncrust_veille_etat", json!({}))
        .unwrap_err()
        .contains("aucune veille"));
    let r = s
        .outil(
            "syncrust_veille_demarrer",
            json!({"profils":["r/v1.toml"],"horloge":"simulee","debut":"2026-12-14T07:30"}),
        )
        .unwrap();
    assert_eq!(r["etat"]["profils"][0]["chemin"], json!("r/v1.toml"), "{r}");
    assert_eq!(r["etat"]["profils"][0]["actif"], json!(true), "{r}");
    assert!(s
        .outil("syncrust_veille_demarrer", json!({"profils":["r/v1.toml"]}))
        .unwrap_err()
        .contains("déjà démarrée"));
    let r = s
        .outil("syncrust_veille_avancer", json!({"minutes":180}))
        .unwrap();
    let x = executions(&r);
    assert_eq!(x.len(), 2, "{r}");
    for e in &x {
        assert_eq!(e["declencheur"], json!("periodique"));
        assert_eq!(e["code"], json!(0), "{r}");
        assert!(
            e["journal"].as_str().unwrap().starts_with("r/journaux/v1_"),
            "{e}"
        );
    }
    assert!(x[0]["debut"].as_str().unwrap().contains("T08:00:00"), "{r}");
    assert!(x[1]["debut"].as_str().unwrap().contains("T09:00:00"), "{r}");
    assert!(
        r["maintenant"].as_str().unwrap().contains("T10:30:00"),
        "{r}"
    );
    assert!(t.path().join("r/v1/d/a.txt").is_file());
    let r = s.outil("syncrust_veille_arreter", json!({})).unwrap();
    assert_eq!(r["arretee"], json!(true));
    assert_eq!(
        s.outil("syncrust_veille_arreter", json!({})).unwrap()["arretee"],
        json!(false)
    );
}

#[test]
fn peripherique_raccourci_programme_injectes() {
    // R-22 et R-23.
    let t = tempfile::tempdir().unwrap();
    profil(
        t.path(),
        "v3",
        "sauvegarde",
        "[[declencheurs]]\ntype = \"peripherique\"\netiquette = \"sauv*\"\nnumero_serie = \"1A2B-*\"\n",
    );
    profil(
        t.path(),
        "v4",
        "sauvegarde",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+F11\"\n\
         [[declencheurs]]\ntype = \"programme\"\nevenement = \"arret\"\nnom = \"note*.exe\"\n",
    );
    let mut s = Serveur::lancer(t.path(), &[]);
    s.outil(
        "syncrust_veille_demarrer",
        json!({"profils":["r/*.toml"],"horloge":"simulee","debut":"2026-12-14T12:00"}),
    )
    .unwrap();
    // Le volume doit porter un des côtés du profil : lettre de la racine sous
    // Windows, quelconque ailleurs.
    let racine = t.path().canonicalize().unwrap();
    let racine = racine.to_string_lossy().replace(r"\\?\", "");
    let lettre = match racine.split_once(':') {
        Some((l, _)) if cfg!(windows) => l.to_uppercase(),
        _ => "F".to_string(),
    };
    let vol = |e: &str, n: &str, pret: bool| json!({"evenement":{"type":"peripherique","lettre":lettre,"etiquette":e,"numero_serie":n,"pret":pret}});
    s.outil("syncrust_veille_injecter", vol("AUTRE", "1A2B-0000", true))
        .unwrap();
    s.outil(
        "syncrust_veille_injecter",
        vol("SAUVEGARDE", "1A2B-3C4D", false),
    )
    .unwrap();
    s.outil(
        "syncrust_veille_injecter",
        vol("SAUVEGARDE", "1A2B-3C4D", true),
    )
    .unwrap();
    let r = s
        .outil(
            "syncrust_veille_injecter",
            vol("SAUVEGARDE", "1A2B-3C4D", true),
        )
        .unwrap();
    assert_eq!(r["decisions"][0]["decision"], json!("ignorer"), "{r}");
    let r = s
        .outil("syncrust_veille_avancer", json!({"minutes":1}))
        .unwrap();
    let x = executions(&r);
    assert_eq!(x.len(), 1, "{r}");
    assert_eq!(
        x[0]["declencheur"],
        json!(format!("peripherique={lettre}:"))
    );
    // Raccourci puis programme (arrêt seulement).
    let r = s
        .outil(
            "syncrust_veille_injecter",
            json!({"evenement":{"type":"raccourci","touches":"ctrl+alt+f11"}}),
        )
        .unwrap();
    assert_eq!(r["decisions"][0]["decision"], json!("lancer"), "{r}");
    s.outil("syncrust_veille_avancer", json!({"minutes":0}))
        .unwrap();
    s.outil(
        "syncrust_veille_injecter",
        json!({"evenement":{"type":"programme","nom":"notepad.exe","evenement":"demarrage"}}),
    )
    .unwrap();
    let r = s
        .outil("syncrust_veille_avancer", json!({"minutes":1}))
        .unwrap();
    assert_eq!(executions(&r).len(), 2, "{r}");
    s.outil(
        "syncrust_veille_injecter",
        json!({"evenement":{"type":"programme","nom":"notepad.exe","evenement":"arret"}}),
    )
    .unwrap();
    let r = s
        .outil("syncrust_veille_avancer", json!({"minutes":1}))
        .unwrap();
    let x = executions(&r);
    assert_eq!(x.len(), 3, "{r}");
    assert_eq!(x[1]["declencheur"], json!("raccourci=Ctrl+Alt+F11"));
    assert_eq!(x[2]["declencheur"], json!("programme=arret:notepad.exe"));
    assert!(x.iter().all(|e| e["code"] == json!(0)), "{r}");
    // Erreurs d'injection.
    assert!(s
        .outil(
            "syncrust_veille_injecter",
            json!({"evenement":{"type":"raccourci","touches":"Ctrl+Alt+F1"}})
        )
        .unwrap_err()
        .contains("non surveillé"));
    assert!(s
        .outil(
            "syncrust_veille_injecter",
            json!({"evenement":{"type":"autre"}})
        )
        .is_err());
    s.outil("syncrust_veille_arreter", json!({})).unwrap();
}

#[test]
fn rechargement_profil_invalide_et_confinement() {
    // R-25.
    let t = tempfile::tempdir().unwrap();
    profil(
        t.path(),
        "a",
        "sauvegarde",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+A\"\n",
    );
    profil(
        t.path(),
        "b",
        "sauvegarde",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+B\"\n",
    );
    let mut s = Serveur::lancer(t.path(), &[]);
    assert!(s
        .outil("syncrust_veille_demarrer", json!({"profils":["../x.toml"]}))
        .unwrap_err()
        .contains("refusé"));
    s.outil("syncrust_veille_demarrer", json!({"profils":["r/*.toml"]}))
        .unwrap();
    // Horloge réelle : avancer refusé.
    assert!(s
        .outil("syncrust_veille_avancer", json!({"minutes":1}))
        .unwrap_err()
        .contains("simulée"));
    let b = t.path().join("r/b.toml");
    let texte = fs::read_to_string(&b).unwrap();
    fs::write(&b, "nom = [").unwrap();
    let r = s.outil("syncrust_veille_etat", json!({})).unwrap();
    let p = r["etat"]["profils"].as_array().unwrap();
    assert_eq!(p.len(), 2, "{r}");
    assert_eq!(p[0]["actif"], json!(true), "{r}");
    assert_eq!(p[1]["actif"], json!(false), "{r}");
    assert!(r["lignes"].to_string().contains("b désactivé"), "{r}");
    fs::write(&b, texte).unwrap();
    let r = s.outil("syncrust_veille_etat", json!({})).unwrap();
    assert!(
        r["etat"]["profils"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["actif"] == json!(true)),
        "{r}"
    );
    s.outil("syncrust_veille_arreter", json!({})).unwrap();
}

#[test]
fn fichiers_reels_sans_boucle() {
    // R-21 : synchro des deux côtés, délai de calme court.
    let t = tempfile::tempdir().unwrap();
    profil(
        t.path(),
        "v2",
        "synchro",
        "[[declencheurs]]\ntype = \"fichiers\"\ncotes = \"les_deux\"\ncalme_s = 2\n",
    );
    fs::create_dir_all(t.path().join("r/v2/d")).unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.outil("syncrust_veille_demarrer", json!({"profils":["r/v2.toml"]}))
        .unwrap();
    for i in 0..5 {
        fs::write(t.path().join(format!("r/v2/g/f{i}.txt")), "x").unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let debut = Instant::now();
    let mut r = Value::Null;
    while debut.elapsed() < Duration::from_secs(20) {
        r = s.outil("syncrust_veille_etat", json!({})).unwrap();
        if executions(&r).iter().any(|e| e["code"] == json!(0)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(executions(&r)[0]["declencheur"], json!("fichiers=gauche"));
    assert!(t.path().join("r/v2/d/f4.txt").is_file());
    // Les écritures de la synchro dans d donnent un seul passage de contrôle,
    // qui ne copie rien et ne relance rien.
    let debut = Instant::now();
    while debut.elapsed() < Duration::from_secs(20) && executions(&r).len() < 2 {
        std::thread::sleep(Duration::from_millis(200));
        r = s.outil("syncrust_veille_etat", json!({})).unwrap();
    }
    std::thread::sleep(Duration::from_secs(6));
    let r = s.outil("syncrust_veille_etat", json!({})).unwrap();
    assert_eq!(executions(&r).len(), 2, "{r}");
    s.outil("syncrust_veille_arreter", json!({})).unwrap();
}

#[test]
fn autre_disque_a_la_place_attendue() {
    // R-26 : le volume attendu est remplacé dans `volumes.json`, ce qui revient à
    // brancher un autre disque.
    let t = tempfile::tempdir().unwrap();
    profil(
        t.path(),
        "v6",
        "miroir",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+F12\"\n",
    );
    let mut s = Serveur::lancer(t.path(), &[]);
    let raccourci = |s: &mut Serveur| {
        let e = json!({"type":"raccourci","touches":"Ctrl+Alt+F12"});
        s.outil("syncrust_veille_injecter", json!({"evenement": e}))
            .unwrap();
        // Fin de l'exécution, s'il y en a une.
        let debut = Instant::now();
        loop {
            let r = s.outil("syncrust_veille_etat", json!({})).unwrap();
            if r["etat"]["profils"][0]["en_cours"] == json!(false)
                || debut.elapsed() > Duration::from_secs(20)
            {
                return r;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let demarrer = json!({"profils":["r/v6.toml"],"horloge":"simulee","debut":"2026-12-14T07:30"});
    s.outil("syncrust_veille_demarrer", demarrer.clone())
        .unwrap();
    let r = raccourci(&mut s);
    assert_eq!(executions(&r)[0]["code"], json!(0), "{r}");
    // Les deux côtés sont retenus, y compris la destination qui vient d'être créée.
    let f = t.path().join("data").join("veille").join("volumes.json");
    let debut = Instant::now();
    let mut v = loop {
        let v: Value = fs::read_to_string(&f)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if v["volumes"].as_array().is_some_and(|l| l.len() == 2) {
            break v;
        }
        assert!(debut.elapsed() < Duration::from_secs(10), "{v}");
        std::thread::sleep(Duration::from_millis(20));
    };
    s.outil("syncrust_veille_arreter", json!({})).unwrap();
    let volumes = v["volumes"].as_array_mut().unwrap();
    for x in volumes {
        x["volume"] = json!("volume:autre");
    }
    fs::write(&f, v.to_string()).unwrap();

    // Un fichier que le miroir supprimerait.
    fs::write(t.path().join("r/v6/d/precieux.txt"), "p").unwrap();
    s.outil("syncrust_veille_demarrer", demarrer).unwrap();
    let r = raccourci(&mut s);
    let refus = executions(&r)[0]["refus"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(refus.contains("n'est PAS le volume attendu"), "{r}");
    assert!(t.path().join("r/v6/d/precieux.txt").exists());
    // Simulation : rien ne change ; exécution explicite : le disque est accepté.
    for simulation in [true, false] {
        fs::write(t.path().join("r/v6/g/b.txt"), "b").unwrap();
        s.outil(
            "syncrust_executer",
            json!({"profil":"r/v6.toml","simulation":simulation}),
        )
        .unwrap();
        let r = raccourci(&mut s);
        let x = executions(&r);
        assert_eq!(
            x.last().unwrap()["code"],
            if simulation { Value::Null } else { json!(0) },
            "{r}"
        );
    }
    s.outil("syncrust_veille_arreter", json!({})).unwrap();
}
