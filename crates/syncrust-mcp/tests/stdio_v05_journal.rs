//! Lot A v0.5 : formats de `syncrust_lire_journal`, `syncrust_journal_purger`.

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
fn lire_journal_quatre_formats_et_purge() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.profil(
        "p/a.toml",
        "p/g",
        "p/d",
        json!({"journal":{"garder_nombre":1}}),
    )
    .unwrap();
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"p/g/a&b'c.txt","contenu":"x"}),
    )
    .unwrap();
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":false,"verbeux":true}),
        )
        .unwrap();
    let jsonl = r["journaux"]["jsonl"].as_str().unwrap().to_string();
    let html = r["journaux"]["html"].as_str().unwrap().to_string();
    let texte = s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":jsonl,"format":"texte"}),
        )
        .unwrap();
    assert_eq!(texte.as_str().unwrap(), r["journal"].as_str().unwrap());
    let json_ = s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":jsonl,"format":"json"}),
        )
        .unwrap();
    let ev = json_.as_array().unwrap();
    assert_eq!(ev[0]["type"], "debut");
    assert_eq!(ev.last().unwrap()["type"], "fin");
    let page = s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":jsonl,"format":"html"}),
        )
        .unwrap();
    let page = page.as_str().unwrap();
    assert!(
        page.contains("a&amp;b&#39;c.txt") && !page.contains("<script"),
        "{page}"
    );
    // Le .html écrit par le moteur est lisible tel quel.
    let brut = s
        .outil("syncrust_lire_journal", json!({"chemin":html}))
        .unwrap();
    assert!(brut.as_str().unwrap().contains("<!DOCTYPE html>"));
    let resume = s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":jsonl,"format":"resume"}),
        )
        .unwrap();
    assert!(resume.as_str().unwrap().contains("Résultat : Réussite"));
    assert!(s
        .outil(
            "syncrust_lire_journal",
            json!({"chemin":jsonl,"format":"zzz"})
        )
        .is_err());
    // Purge : deux anciens journaux ajoutés, un seul groupe gardé.
    for n in ["a_20200101-000000.jsonl", "a_20200102-000000.log"] {
        s.outil(
            "syncrust_ecrire_fichier",
            json!({"chemin":format!("p/journaux/{n}"),"contenu":"x"}),
        )
        .unwrap();
    }
    let p = s
        .outil("syncrust_journal_purger", json!({"profil":"p/a.toml"}))
        .unwrap();
    assert!(p["supprimes"].as_array().unwrap().len() >= 2, "{p}");
    let liste = s
        .outil("syncrust_lire_journal", json!({"chemin":"p/journaux"}))
        .unwrap();
    assert_eq!(liste.as_array().unwrap().len(), 1, "{liste}");
}
