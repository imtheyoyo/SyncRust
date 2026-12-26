//! Lot 0 v0.5 : journal JSONL rendu en texte par `syncrust_executer` et
//! `syncrust_lire_journal`, option `--autoriser-planificateur`.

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

    fn profil(
        &mut self,
        chemin: &str,
        gauche: &str,
        droite: &str,
        options: Value,
    ) -> Result<Value, String> {
        self.outil(
            "syncrust_creer_profil",
            json!({"profil":chemin,"gauche":gauche,"droite":droite,"mode":"sauvegarde","options":options}),
        )
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

#[test]
fn executer_renvoie_le_texte_v04_et_les_journaux() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &["--autoriser-planificateur"]);
    s.profil("p/a.toml", "p/g", "p/d", json!({})).unwrap();
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"p/g/x.txt","contenu":"x"}),
    )
    .unwrap();
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], 0, "{r}");
    let journal = r["journal"].as_str().unwrap();
    let premiere = journal.lines().next().unwrap();
    assert!(
        premiere.starts_with('[') && premiere.ends_with("] Début"),
        "{journal}"
    );
    assert!(
        journal.lines().last().unwrap().ends_with("] Fin"),
        "{journal}"
    );
    let jsonl = r["journaux"]["jsonl"].as_str().unwrap();
    assert!(
        jsonl.starts_with("p/journaux/a_") && jsonl.ends_with(".jsonl"),
        "{r}"
    );
    assert!(r["journaux"]["texte"].is_null());
    assert_eq!(r["rapport"]["declencheur"]["type"], "mcp");
    // Le dossier liste les .jsonl ; un .jsonl est rendu en texte.
    let liste = s
        .outil("syncrust_lire_journal", json!({"chemin":"p/journaux"}))
        .unwrap();
    let noms: Vec<&str> = liste
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(noms.iter().any(|n| n.ends_with(".jsonl")), "{noms:?}");
    let texte = s
        .outil("syncrust_lire_journal", json!({"chemin":jsonl}))
        .unwrap();
    assert_eq!(texte.as_str().unwrap(), journal);
    // Un ancien .log est rendu brut et listé.
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"p/journaux/a_20260101-000000.log","contenu":"[2026-01-01 00:00:00] Début\n"}),
    )
    .unwrap();
    let brut = s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":"p/journaux/a_20260101-000000.log"}),
        )
        .unwrap();
    assert_eq!(brut.as_str().unwrap(), "[2026-01-01 00:00:00] Début\n");
}
