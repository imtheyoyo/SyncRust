//! Lot B v0.3 : outil MCP `syncrust_verrouiller` et refus de VSS sans option.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
}

impl Serveur {
    fn lancer(racine: &std::path::Path) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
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

    fn requete(&mut self, methode: &str, params: Value) -> Value {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":methode,"params":params});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    }

    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        let r = self.requete("tools/call", json!({"name":nom,"arguments":args}));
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

#[test]
fn l_outil_est_annonce() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path());
    let r = s.requete("tools/list", json!({}));
    let noms: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    assert!(noms.contains(&"syncrust_verrouiller"), "{noms:?}");
}

#[test]
fn verrouiller_un_fichier_de_la_racine() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    std::fs::write(racine.join("f.txt"), "x").unwrap();
    let mut s = Serveur::lancer(&racine);
    let r = s
        .outil(
            "syncrust_verrouiller",
            json!({"chemin":"f.txt","secondes":3,"mode":"lecture_partagee"}),
        )
        .unwrap();
    assert_eq!(r["mode"], "lecture_partagee");
    assert_eq!(r["secondes"], 3);
    assert_eq!(r["verrou_reel"], json!(cfg!(windows)));
    #[cfg(windows)]
    {
        // Lecture permise, écriture refusée.
        assert!(std::fs::read(racine.join("f.txt")).is_ok());
        assert!(std::fs::OpenOptions::new()
            .write(true)
            .open(racine.join("f.txt"))
            .is_err());
    }
    let e = s
        .outil(
            "syncrust_verrouiller",
            json!({"chemin":"f.txt","secondes":301}),
        )
        .unwrap_err();
    assert!(e.contains("entre 1 et 300"), "{e}");
}

#[test]
fn verrouiller_refuse_hors_de_la_racine() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().join("racine");
    std::fs::create_dir_all(&racine).unwrap();
    let dehors = t.path().join("dehors.txt");
    std::fs::write(&dehors, "x").unwrap();
    let mut s = Serveur::lancer(&racine.canonicalize().unwrap());
    for chemin in ["../dehors.txt", dehors.to_str().unwrap()] {
        let e = s
            .outil(
                "syncrust_verrouiller",
                json!({"chemin":chemin,"secondes":1}),
            )
            .unwrap_err();
        assert!(!e.is_empty(), "{chemin}");
    }
}

#[cfg(windows)]
#[test]
fn verrou_exclusif_empeche_l_ouverture() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    std::fs::write(racine.join("f.txt"), "x").unwrap();
    let mut s = Serveur::lancer(&racine);
    s.outil(
        "syncrust_verrouiller",
        json!({"chemin":"f.txt","secondes":5}),
    )
    .unwrap();
    let e = std::fs::File::open(racine.join("f.txt")).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(32), "{e}");
}
