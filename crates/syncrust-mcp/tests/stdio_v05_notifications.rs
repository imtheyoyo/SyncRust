//! Lot D v0.5 : notifications pilotées par le MCP. Le notificateur réel est
//! injecté dans syncrust_executer ; les destinations sont limitées aux
//! récepteurs de test démarrés (`--serveurs-test`) ; syncrust_notifier_essai.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
    /// Toutes les réponses reçues (recherche de secrets).
    journal: String,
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
            journal: String::new(),
        }
    }

    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call",
                       "params":{"name":nom,"arguments":args}});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        self.journal.push_str(&l);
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

fn racine() -> (tempfile::TempDir, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    (t, r)
}

fn profil(s: &mut Serveur, nom: &str, notifications: Value) {
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    )
    .unwrap();
    s.outil(
        "syncrust_creer_profil",
        json!({"profil":format!("p/{nom}.toml"),"gauche":"g","droite":"d","mode":"sauvegarde",
               "options":{"notifications":notifications}}),
    )
    .unwrap();
}

fn executer(s: &mut Serveur, nom: &str) -> Value {
    s.outil(
        "syncrust_executer",
        json!({"profil":format!("p/{nom}.toml"),"simulation":false,"declencheur":"planificateur"}),
    )
    .unwrap()
}

#[test]
fn webhooks_jeton_et_confinement() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    let port = d["ports"]["http"].as_u64().unwrap();
    profil(
        &mut s,
        "w1",
        json!({"webhook":[
            {"url":format!("http://127.0.0.1:{port}/a?p=%PROFILENAME%&r=%RUNRESULT%"),"essais":1},
            {"url":format!("http://127.0.0.1:{port}/b"),"message":"{\"code\":%CODE%,\"profil\":\"%PROFILENAME%\"}",
             "type_contenu":"application/json","essais":1}]}),
    );
    let v = executer(&mut s, "w1");
    assert_eq!(v["code_retour"], 0, "{v}");
    let j = v["journal"].as_str().unwrap();
    assert_eq!(j.matches("Notification (webhook)").count(), 2, "{j}");
    let q = s
        .outil(
            "syncrust_serveurs_test_recus",
            json!({"recepteur":"http","vider":true}),
        )
        .unwrap();
    assert_eq!(q["http"]["nombre"], 2, "{q}");
    assert_eq!(q["http"]["requetes"][0]["methode"], "GET");
    assert_eq!(
        q["http"]["requetes"][0]["chemin"],
        "/a?p=w1&r=R%C3%A9ussite"
    );
    assert_eq!(q["http"]["requetes"][1]["methode"], "POST");
    assert_eq!(
        q["http"]["requetes"][1]["corps"],
        "{\"code\":0,\"profil\":\"w1\"}"
    );

    // Jeton du coffre : masqué chez le récepteur, absent des réponses.
    s.outil(
        "syncrust_secret_definir",
        json!({"nom":"jeton-test","utilisateur":"x","mot_de_passe":"JETON-SECRET-42"}),
    )
    .unwrap();
    profil(
        &mut s,
        "w2",
        json!({"webhook":[{"url":format!("http://127.0.0.1:{port}/j"),"jeton_coffre":"jeton-test","essais":1}]}),
    );
    let v = executer(&mut s, "w2");
    assert_eq!(v["code_retour"], 0);
    let q = s
        .outil(
            "syncrust_serveurs_test_recus",
            json!({"recepteur":"http","vider":true}),
        )
        .unwrap();
    assert!(q.to_string().contains("Bearer ***(15)"), "{q}");

    // Hors récepteurs de test : refus avant connexion, code inchangé.
    profil(
        &mut s,
        "w3",
        json!({"webhook":[
            {"url":"https://exemple.invalid/x","essais":1},
            {"url":format!("http://127.0.0.1:{}/x", port + 1),"essais":1}]}),
    );
    let v = executer(&mut s, "w3");
    assert_eq!(v["code_retour"], 0);
    let j = v["journal"].as_str().unwrap();
    assert_eq!(
        j.matches("destination de notification non autorisée")
            .count(),
        2,
        "{j}"
    );
    let q = s
        .outil("syncrust_serveurs_test_recus", json!({"recepteur":"http"}))
        .unwrap();
    assert_eq!(q["http"]["nombre"], 0);
    assert!(!s.journal.contains("JETON-SECRET-42"));
}

#[test]
fn email_vers_le_recepteur_et_compte_hors_recepteurs() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    let smtp = d["ports"]["smtp"].as_u64().unwrap();
    // Port hors récepteurs : avec des ports libres, `smtp + 1` peut être
    // celui d'un autre récepteur (attribution séquentielle sous Windows).
    let pris: Vec<u64> = ["http", "smtp", "smtps"]
        .iter()
        .map(|c| d["ports"][c].as_u64().unwrap())
        .collect();
    let hors = (smtp + 1..).find(|p| !pris.contains(p)).unwrap();
    let config = format!(
        "version = 1\n[smtp.test]\nserveur = \"127.0.0.1\"\nport = {smtp}\nsecurite = \"starttls\"\n\
         identifiant = \"test-smtp\"\nexpediteur = \"SyncRust <syncrust@test.invalid>\"\n\
         certificat_ac = 'serveurs_test/etat/ac_test.pem'\n\
         [smtp.ailleurs]\nserveur = \"127.0.0.1\"\nport = {hors}\nexpediteur = \"a@test.invalid\"\n"
    );
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"data/syncrust.toml","contenu":config}),
    )
    .unwrap();
    profil(
        &mut s,
        "e1",
        json!({"email":{"compte":"test","a":["dest@test.invalid"],"joindre":"zip"}}),
    );
    let v = executer(&mut s, "e1");
    assert_eq!(v["code_retour"], 0, "{v}");
    assert!(
        v["journal"]
            .as_str()
            .unwrap()
            .contains("Notification (email) : envoyé à 1 destinataire(s)"),
        "{v}"
    );
    let m = s
        .outil("syncrust_serveurs_test_recus", json!({"recepteur":"smtp"}))
        .unwrap();
    assert_eq!(m["smtp"]["nombre"], 1, "{m}");
    let texte = m.to_string();
    assert!(texte.contains("SyncRust : e1 : Réussite"), "{texte}");

    profil(
        &mut s,
        "e2",
        json!({"email":{"compte":"ailleurs","a":["dest@test.invalid"]}}),
    );
    let v = executer(&mut s, "e2");
    assert_eq!(v["code_retour"], 0);
    assert!(
        v["journal"]
            .as_str()
            .unwrap()
            .contains("destination de notification non autorisée"),
        "{v}"
    );
}

#[test]
fn sans_recepteurs_aucune_destination_et_essai_toast() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &[]);
    profil(
        &mut s,
        "t1",
        json!({"toast":{"actif":true},"webhook":[{"url":"http://127.0.0.1:9/x","essais":1}]}),
    );
    let v = s
        .outil("syncrust_notifier_essai", json!({"profil":"p/t1.toml"}))
        .unwrap();
    let res = v["resultats"].as_array().unwrap();
    assert_eq!(res.len(), 2, "{v}");
    assert_eq!(res[0]["canal"], "toast");
    assert!(res[0]["xml"]
        .as_str()
        .unwrap()
        .contains("<text>SyncRust : t1</text>"));
    #[cfg(not(windows))]
    assert!(res[0]["resultat"]
        .as_str()
        .unwrap()
        .contains("identifiant non inscrit"));
    assert_eq!(res[1]["canal"], "webhook");
    assert_eq!(res[1]["reussi"], false);
    assert!(res[1]["message"]
        .as_str()
        .unwrap()
        .contains("destination de notification non autorisée"));
    // Un seul canal ; canal absent ; canal inconnu.
    let v = s
        .outil(
            "syncrust_notifier_essai",
            json!({"profil":"p/t1.toml","canal":"toast"}),
        )
        .unwrap();
    assert_eq!(v["resultats"].as_array().unwrap().len(), 1);
    let e = s
        .outil(
            "syncrust_notifier_essai",
            json!({"profil":"p/t1.toml","canal":"email"}),
        )
        .unwrap_err();
    assert!(e.contains("pas de canal email"), "{e}");
    assert!(s
        .outil(
            "syncrust_notifier_essai",
            json!({"profil":"p/t1.toml","canal":"sms"})
        )
        .is_err());
    let e = s
        .outil("syncrust_notifier_essai", json!({"profil":"../x.toml"}))
        .unwrap_err();
    assert!(!e.is_empty());
}
