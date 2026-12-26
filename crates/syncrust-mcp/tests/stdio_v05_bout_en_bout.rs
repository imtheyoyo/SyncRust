//! Lot G v0.5 : bout en bout par le MCP (`PLAN_v0.5.md` §10). Un profil créé
//! par syncrust_creer_profil est planifié dans `\SyncRust\Tests`, exécuté par
//! sa tâche, journalisé en JSONL et en HTML, et notifie par webhook et par
//! e-mail les récepteurs de test ; puis nettoyage.
//!
//! Le Planificateur est simulé en mémoire (`SYNCRUST_MCP_PLANIFICATEUR`) ;
//! l'action réelle d'une tâche (`syncrust-mcp --executer … --recepteurs-test`)
//! est lancée ici dans un vrai processus séparé.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
}

impl Serveur {
    fn lancer(racine: &Path, options: &[&str]) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .args(options)
            .env("SYNCRUST_MCP_PLANIFICATEUR", "memoire")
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

    fn ok(&mut self, nom: &str, args: Value) -> Value {
        self.outil(nom, args.clone())
            .unwrap_or_else(|e| panic!("{nom} {args} : {e}"))
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

/// Serveur avec récepteurs démarrés et profil notifié planifiable `r05/b.toml`.
/// Rend l'argument `http,smtp,smtps`.
fn preparer(s: &mut Serveur) -> String {
    let d = s.ok(
        "syncrust_serveurs_test_demarrer",
        json!({"ports_libres":true}),
    );
    let port = |n: &str| d["ports"][n].as_u64().unwrap();
    let (http, smtp, smtps) = (port("http"), port("smtp"), port("smtps"));
    s.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"data/syncrust.toml","contenu":format!(
            "version = 1\n[smtp.test]\nserveur = \"127.0.0.1\"\nport = {smtp}\n\
             securite = \"starttls\"\nidentifiant = \"test-smtp\"\n\
             expediteur = \"SyncRust <syncrust@test.invalid>\"\n\
             certificat_ac = '{}'\n", d["smtp"]["ac_smtp"].as_str().unwrap())}),
    );
    s.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"r05/b/g/a.txt","contenu":"a"}),
    );
    // Sections v0.5 données en paramètres propres.
    let v = s.ok(
        "syncrust_creer_profil",
        json!({"profil":"r05/b.toml","gauche":"r05/b/g","droite":"r05/b/d","mode":"miroir",
               "planification":{"type":"quotidien","debut":"2030-01-07T21:30"},
               "journal":{"garder_nombre":5},
               "notifications":{
                   "webhook":[{"url":format!("http://127.0.0.1:{http}/fin?p=%PROFILENAME%&c=%CODE%"),"essais":1}],
                   "email":{"compte":"test","a":["dest@test.invalid"]}}}),
    );
    assert_eq!(v["avertissements"], json!([]), "{v}");
    format!("{http},{smtp},{smtps}")
}

/// Un webhook et un e-mail (chiffré, authentifié, ZIP du journal) reçus.
fn verifier_recus(s: &mut Serveur) {
    let r = s.ok("syncrust_serveurs_test_recus", json!({"vider":true}));
    assert_eq!(r["http"]["nombre"], json!(1), "{r}");
    assert_eq!(
        r["http"]["requetes"][0]["chemin"],
        json!("/fin?p=b&c=0"),
        "{r}"
    );
    assert_eq!(r["smtp"]["nombre"], json!(1), "{r}");
    let m = &r["smtp"]["messages"][0];
    assert_eq!(m["chiffre"], json!(true));
    assert!(m["authentifie"].is_string());
    let piece = m["parties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["piece_jointe"] == json!(true))
        .unwrap()["chemin"]
        .clone();
    let z = s.ok("syncrust_lister_zip", json!({"chemin":piece}));
    let noms = z["entrees"].to_string();
    assert!(noms.contains(".jsonl") && noms.contains(".html"), "{z}");
}

fn journaux(racine: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(racine.join("r05/journaux"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn planifie_execute_journalise_notifie_nettoie() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &["--serveurs-test", "--autoriser-planificateur"]);
    let ports = preparer(&mut s);
    let v = s.ok("syncrust_planifier", json!({"profil":"r05/b.toml"}));
    assert_eq!(v["etat"], json!("ok"), "{v}");
    assert!(v["tache"]
        .as_str()
        .unwrap()
        .starts_with(r"\SyncRust\Tests\b ("));
    // L'action transmet les ports, jamais --serveurs-test.
    let x = s.ok("syncrust_tache_xml", json!({"profil":"r05/b.toml"}))["xml"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        x.contains(&format!("--recepteurs-test &quot;{ports}&quot; --executer")),
        "{x}"
    );
    assert!(!x.contains("--serveurs-test"));
    let e = s.ok(
        "syncrust_tache_executer",
        json!({"profil":"r05/b.toml","attendre_s":30}),
    );
    assert_eq!(e["dernier_resultat"], json!(0), "{e}");
    let j = journaux(t.path());
    assert_eq!(j.len(), 2, "{j:?}");
    assert!(j[0].ends_with(".html") && j[1].ends_with(".jsonl"), "{j:?}");
    let evenements = s.ok(
        "syncrust_lire_journal",
        json!({"chemin":format!("r05/journaux/{}", j[1]),"format":"json"}),
    );
    let l = evenements.as_array().unwrap();
    assert_eq!(l[0]["declencheur"]["type"], json!("planificateur"));
    let reussies = l
        .iter()
        .filter(|e| e["type"] == json!("notification") && e["reussi"] == json!(true))
        .count();
    assert_eq!(reussies, 2, "{evenements}");
    verifier_recus(&mut s);
    // Récepteurs arrêtés : la tâche reste « ok » (ports relus dans l'action).
    s.ok("syncrust_serveurs_test_arreter", json!({}));
    let l = s.ok("syncrust_taches", json!({}));
    assert_eq!(l["taches"][0]["etat"], json!("ok"), "{l}");
    let n = s.ok("syncrust_taches_nettoyer", json!({}));
    assert_eq!(n["supprimees"].as_array().unwrap().len(), 1);
    assert_eq!(s.ok("syncrust_taches", json!({}))["taches"], json!([]));
}

#[test]
fn processus_de_tache_joint_seulement_les_recepteurs_transmis() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &["--serveurs-test"]);
    let ports = preparer(&mut s);
    let lancer = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(t.path())
            .args(options)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    // Sans l'option : exécution réussie, mais aucune destination réseau.
    let o = lancer(&["--executer", "r05/b.toml"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let r = s.ok("syncrust_serveurs_test_recus", json!({}));
    assert_eq!(r["http"]["nombre"], json!(0));
    assert_eq!(r["smtp"]["nombre"], json!(0));
    let refus = std::fs::read_dir(t.path().join("r05/journaux"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .any(|x| x.contains("destination de notification non autorisée"));
    assert!(refus);
    // Avec les ports du serveur : les deux notifications arrivent.
    let o = lancer(&["--recepteurs-test", &ports, "--executer", "r05/b.toml"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    verifier_recus(&mut s);
    // Valeur illisible (un hôte n'est jamais accepté), ou hors tâche : refus.
    for options in [
        &["--recepteurs-test", "exemple.org:80,1,2", "--executer", "x"][..],
        &["--recepteurs-test", "80,0,2", "--executer", "x"],
        &["--recepteurs-test", &ports],
    ] {
        assert_eq!(lancer(options).status.code(), Some(2), "{options:?}");
    }
}
