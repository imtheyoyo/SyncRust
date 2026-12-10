//! Lot D v0.3 : archives ZIP par le protocole MCP (profils compressés, outil `syncrust_lister_zip`).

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

fn ecrire(s: &mut Serveur, chemin: &str, contenu: &str, mtime: i64) {
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":chemin,"contenu":contenu,"mtime":mtime}),
    )
    .unwrap();
}

fn noms(liste: &Value) -> Vec<String> {
    let mut v: Vec<String> = liste["entrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["nom"].as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

const T0: i64 = 1_700_000_000;

#[test]
fn archive_unique_executer_puis_lister() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    let mut s = Serveur::lancer(&racine, &[]);
    ecrire(&mut s, "g/a.txt", "contenu de a", T0);
    ecrire(&mut s, "g/sous/b.txt", "contenu de b", T0 + 5);
    s.profil(
        "p/essai.toml",
        "g",
        "d",
        json!({"compression":{"mode":"unique"}}),
    )
    .unwrap();
    // Simulation : rien n'est écrit.
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/essai.toml","simulation":true}),
        )
        .unwrap();
    assert_eq!(r["rapport"]["copies"], 2, "{r}");
    assert!(!racine.join("d/essai.zip").exists());
    // Exécution réelle.
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/essai.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], 0, "{r}");
    assert!(racine.join("d/essai.zip").is_file());
    let l = s
        .outil(
            "syncrust_lister_zip",
            json!({"chemin":"d/essai.zip","verifier":true}),
        )
        .unwrap();
    assert_eq!(l["marqueur"], "syncrust:unique:1");
    assert_eq!(l["verifie"], true);
    assert_eq!(noms(&l), ["a.txt", "sous/", "sous/b.txt"]);
    let b = l["entrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["nom"] == "sous/b.txt")
        .unwrap();
    assert_eq!(
        (b["taille"].as_u64(), b["mtime"].as_i64()),
        (Some(12), Some(T0 + 5))
    );
    assert_eq!(b["chiffree"], false);
    // Deuxième passage : rien à faire.
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/essai.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["rapport"]["copies"], 0, "{r}");
    assert_eq!(r["code_retour"], 0);
}

#[test]
fn archive_par_fichier_executer_puis_lister() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    let mut s = Serveur::lancer(&racine, &[]);
    ecrire(&mut s, "g/a.txt", "contenu de a", T0);
    s.profil(
        "p/pf.toml",
        "g",
        "d",
        json!({"compression":{"mode":"par_fichier"}}),
    )
    .unwrap();
    let r = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/pf.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(r["code_retour"], 0, "{r}");
    let l = s
        .outil("syncrust_lister_zip", json!({"chemin":"d/a.txt.zip"}))
        .unwrap();
    assert_eq!(l["marqueur"], "syncrust:par_fichier:1");
    assert_eq!(noms(&l), ["a.txt"]);
    // Chemin relatif à la racine : jamais le chemin absolu (nom d'utilisateur).
    assert_eq!(l["chemin"], "d/a.txt.zip", "{l}");
    assert!(
        !l.to_string().contains(t.path().to_str().unwrap()),
        "chemin absolu dans {l}"
    );
    // `syncrust_lister` voit le fichier zip comme un fichier ordinaire.
    let d = s.outil("syncrust_lister", json!({"dossier":"d"})).unwrap();
    assert!(d.to_string().contains("a.txt.zip"), "{d}");
}

#[test]
fn compression_incoherente_refusee_a_la_creation() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let e = s
        .outil(
            "syncrust_creer_profil",
            json!({"profil":"p/a.toml","gauche":"g","droite":"d","mode":"synchro",
                   "options":{"compression":{"mode":"unique"}}}),
        )
        .unwrap_err();
    assert!(e.contains("synchro"), "{e}");
    let e = s
        .profil(
            "p/b.toml",
            "g",
            "d",
            json!({"compression":{"mode":"unique"},"versions":{"droite":true}}),
        )
        .unwrap_err();
    assert!(e.contains("versions"), "{e}");
    // Un nom d'archive qui sort du dossier est refusé.
    let e = s
        .profil(
            "p/c.toml",
            "g",
            "d",
            json!({"compression":{"mode":"unique","nom_archive":"../x.zip"}}),
        )
        .unwrap_err();
    assert!(e.contains("nom_archive"), "{e}");
}

#[test]
fn lister_zip_confine_a_la_racine_et_sans_fuite_de_secret() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    let dehors = tempfile::tempdir().unwrap();
    // Archive hors racine : refusée même par chemin absolu ou par « .. ».
    let hors = dehors.path().join("x.zip");
    // Archive vide : seul l'enregistrement de fin de répertoire central.
    let mut vide = b"PK\x05\x06".to_vec();
    vide.extend([0u8; 18]);
    std::fs::write(&hors, &vide).unwrap();
    let mut s = Serveur::lancer(&racine, &[]);
    assert!(s
        .outil(
            "syncrust_lister_zip",
            json!({"chemin":hors.to_str().unwrap()})
        )
        .unwrap_err()
        .contains("hors du dossier racine"));
    assert!(s
        .outil("syncrust_lister_zip", json!({"chemin":"../x.zip"}))
        .is_err());
    // Une archive dans la racine, sans marqueur, se liste (lecture seule).
    std::fs::copy(&hors, racine.join("vide.zip")).unwrap();
    let l = s
        .outil("syncrust_lister_zip", json!({"chemin":"vide.zip"}))
        .unwrap();
    assert_eq!(
        (l["nb_entrees"].as_u64(), l["marqueur"].is_null()),
        (Some(0), true)
    );
    // Fichier qui n'est pas un zip : erreur claire.
    std::fs::write(racine.join("faux.zip"), "pas un zip").unwrap();
    let e = s
        .outil("syncrust_lister_zip", json!({"chemin":"faux.zip"}))
        .unwrap_err();
    assert!(e.contains("illisible"), "{e}");
    // Secret introuvable : message sans valeur.
    let e = s
        .outil(
            "syncrust_lister_zip",
            json!({"chemin":"vide.zip","mot_de_passe_secret":"inconnu"}),
        )
        .unwrap_err();
    assert!(!e.is_empty());
}
