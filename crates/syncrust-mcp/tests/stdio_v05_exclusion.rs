//! Lot B v0.5 : `syncrust_verrou_tenir` (exécution unique), paramètres
//! `duree_max_s` et `declencheur` de `syncrust_executer`.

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
fn verrou_tenu_puis_executer_abandonne_deja_en_cours() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("p/g")).unwrap();
    std::fs::write(t.path().join("p/g/a.txt"), "a").unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.profil("p/a.toml", "p/g", "p/d", json!({})).unwrap();
    let r = s
        .outil(
            "syncrust_verrou_tenir",
            json!({"profil":"p/a.toml","secondes":2}),
        )
        .unwrap();
    assert_eq!(r["tenu"], json!(true), "{r}");
    // Un second verrou sur le même profil est refusé.
    let e = s
        .outil(
            "syncrust_verrou_tenir",
            json!({"profil":"p/a.toml","secondes":1}),
        )
        .unwrap_err();
    assert!(e.contains("déjà verrouillé"), "{e}");
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], json!(3), "{r}");
    assert_eq!(
        r["rapport"]["abandon"],
        json!("une exécution de ce profil est déjà en cours")
    );
    assert_eq!(r["rapport"]["copies"], json!(0));
    assert!(!t.path().join("p/d/a.txt").exists());
    // Verrou libéré à l'échéance : l'exécution passe.
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], json!(0), "{r}");
    assert!(t.path().join("p/d/a.txt").is_file());
}

#[test]
fn verrou_tenir_refuse_les_valeurs_hors_bornes_et_hors_racine() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.profil("p/a.toml", "p/g", "p/d", json!({})).unwrap();
    for secondes in [0, 121] {
        let e = s
            .outil(
                "syncrust_verrou_tenir",
                json!({"profil":"p/a.toml","secondes":secondes}),
            )
            .unwrap_err();
        assert!(e.contains("secondes"), "{e}");
    }
    assert!(s
        .outil(
            "syncrust_verrou_tenir",
            json!({"profil":"../dehors.toml","secondes":1}),
        )
        .is_err());
}

#[test]
fn executer_avec_declencheur_et_duree_max() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("p/g")).unwrap();
    std::fs::write(t.path().join("p/g/a.txt"), "a").unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.profil("p/a.toml", "p/g", "p/d", json!({})).unwrap();
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":false,"duree_max_s":3600,
                   "declencheur":"peripherique=E"}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], json!(0), "{r}");
    assert_eq!(
        r["rapport"]["declencheur"],
        json!({"type":"peripherique","lettre":"E"})
    );
    let e = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","declencheur":"inconnu"}),
        )
        .unwrap_err();
    assert!(e.contains("déclencheur inconnu"), "{e}");
    let e = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","duree_max_s":0}),
        )
        .unwrap_err();
    assert!(e.contains("duree_max_s"), "{e}");
}
