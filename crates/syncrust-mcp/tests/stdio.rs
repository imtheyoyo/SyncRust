//! Test de bout en bout du serveur MCP via son entrée/sortie standard.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn appel(id: u64, nom: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":nom,"arguments":args}})
}

#[test]
fn scenario_miroir_et_confinement() {
    let t = tempfile::tempdir().unwrap();
    let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
        .arg("--racine")
        .arg(t.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut entree = enfant.stdin.take().unwrap();
    let mut sortie = BufReader::new(enfant.stdout.take().unwrap());
    let mut echanger = |m: Value| -> Value {
        writeln!(entree, "{m}").unwrap();
        let mut l = String::new();
        sortie.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };

    let r = echanger(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
    );
    assert_eq!(r["result"]["serverInfo"]["name"], "syncrust-mcp");
    let r = echanger(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    assert!(r["result"]["tools"].as_array().unwrap().len() >= 11);

    echanger(appel(
        3,
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    ));
    echanger(appel(
        4,
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/b.txt","contenu":"b"}),
    ));
    echanger(appel(
        5,
        "syncrust_ecrire_fichier",
        json!({"chemin":"d/orph.txt","contenu":"o"}),
    ));
    echanger(appel(
        6,
        "syncrust_creer_profil",
        json!({"profil":"p/miroir.toml","gauche":"g","droite":"d","mode":"miroir"}),
    ));

    let r = echanger(appel(
        7,
        "syncrust_executer",
        json!({"profil":"p/miroir.toml","simulation":false}),
    ));
    assert_eq!(r["result"]["isError"], Value::Null);
    let texte: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(texte["rapport"]["copies"], 2);
    assert_eq!(texte["rapport"]["suppressions"], 1);
    assert!(!t.path().join("d/orph.txt").exists());

    // Outils v0.2 : test de filtre et développement de variables.
    let contenu = |r: &Value| -> Value {
        assert_eq!(r["result"]["isError"], Value::Null, "{r}");
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let r = echanger(appel(
        10,
        "syncrust_tester_filtre",
        json!({"type_filtre":"dos","inclusions":["*.txt/*\\"],"exclusions":["\\temp\\"],
               "chemins":[{"chemin":"a.txt"},{"chemin":"b.doc"},{"chemin":"Sous","dossier":true},
                          {"chemin":"temp","dossier":true},{"chemin":"x/y.txt"}]}),
    ));
    let v = contenu(&r);
    let retenus: Vec<bool> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["retenu"].as_bool().unwrap())
        .collect();
    assert_eq!(retenus, vec![true, false, true, false, true]);
    let r = echanger(appel(
        11,
        "syncrust_tester_filtre",
        json!({"type_filtre":"regex","exclusions":["(abc"],"chemins":[]}),
    ));
    assert_eq!(r["result"]["isError"], true);

    echanger(appel(
        12,
        "syncrust_creer_profil",
        json!({"profil":"p/var.toml","gauche":"g","droite":"d","mode":"sauvegarde",
               "options":{"variables":{"MAVAR":"sauv_%PROFILENAME%"}}}),
    ));
    let r = echanger(appel(
        13,
        "syncrust_developper",
        json!({"texte":"%MAVAR%-%YEAR%-%INCONNUE_ZZ%","profil":"p/var.toml"}),
    ));
    let texte = contenu(&r)["texte"].as_str().unwrap().to_string();
    assert!(
        texte.starts_with("sauv_var-2") && texte.ends_with("-%INCONNUE_ZZ%"),
        "{texte}"
    );
    let r = echanger(appel(14, "syncrust_developper", json!({"texte":"%MONTH%"})));
    assert_eq!(contenu(&r)["texte"].as_str().unwrap().len(), 2);

    // Évasion hors de la racine refusée.
    let r = echanger(appel(
        8,
        "syncrust_ecrire_fichier",
        json!({"chemin":"../dehors.txt","contenu":"x"}),
    ));
    assert_eq!(r["result"]["isError"], true);
    let r = echanger(appel(9, "syncrust_supprimer", json!({"chemin":"/etc"})));
    assert_eq!(r["result"]["isError"], true);
    drop(entree);
    enfant.wait().unwrap();
}
