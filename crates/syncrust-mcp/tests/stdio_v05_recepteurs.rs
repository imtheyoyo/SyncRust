//! Lot E v0.5 : récepteurs HTTP et SMTP de test pilotés par le MCP
//! (`--serveurs-test`) : démarrage, relecture des requêtes et messages,
//! pannes, secrets.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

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

fn http(port: u64, brut: &str) -> String {
    let mut c = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    c.write_all(brut.as_bytes()).unwrap();
    let mut r = String::new();
    let _ = c.read_to_string(&mut r);
    r
}

fn reponse_smtp(r: &mut BufReader<TcpStream>) -> String {
    loop {
        let mut l = String::new();
        r.read_line(&mut l).unwrap();
        if l.as_bytes().get(3) != Some(&b'-') {
            return l;
        }
    }
}

#[test]
fn demarrage_ports_libres_secret_et_refus_sans_option() {
    let (_t, r) = racine();
    let mut sans = Serveur::lancer(&r, &[]);
    let e = sans
        .outil("syncrust_serveurs_test_recus", json!({}))
        .unwrap_err();
    assert!(e.contains("--serveurs-test"), "{e}");
    drop(sans);

    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    for p in ["http", "smtp", "smtps"] {
        assert!(d["ports"][p].as_u64().unwrap() > 0, "{d}");
    }
    assert_ne!(d["ports"]["http"], 52080, "ports libres demandés");
    assert_eq!(d["smtp"]["ac_smtp"], "serveurs_test/etat/ac_test.pem");
    assert!(r.join("serveurs_test/etat/ac_test.pem").is_file());
    assert_eq!(d["smtp"]["secret"], "test-smtp");
    assert_eq!(
        d["urls"]["http"],
        format!("http://127.0.0.1:{}/", d["ports"]["http"])
    );
    let l = s.outil("syncrust_secret_lister", json!({})).unwrap();
    assert!(l["noms"].to_string().contains("test-smtp"));
    // Aucun mot de passe dans les réponses.
    let texte = std::fs::read_to_string(r.join("serveurs_test/etat/comptes.txt")).unwrap();
    for (_, v) in texte.lines().filter_map(|l| l.split_once('=')) {
        assert!(!s.journal.contains(v), "mot de passe dans une réponse");
    }
    // Idempotent, mêmes ports.
    let b = s
        .outil("syncrust_serveurs_test_demarrer", json!({}))
        .unwrap();
    assert_eq!(b["ports"], d["ports"]);
    let e = s.outil("syncrust_serveurs_test_etat", json!({})).unwrap();
    assert_eq!(e["pannes"]["http"]["statut"], Value::Null);
}

#[test]
fn requetes_http_relues_pannes_et_vider() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    let port = d["ports"]["http"].as_u64().unwrap();
    let rep = http(
        port,
        "POST /hook?x=1 HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer jeton-secret\r\nContent-Length: 5\r\n\r\nsalut",
    );
    assert!(rep.starts_with("HTTP/1.1 200"), "{rep}");
    let v = s
        .outil("syncrust_serveurs_test_recus", json!({"recepteur":"http"}))
        .unwrap();
    assert_eq!(v["http"]["nombre"], 1);
    let q = &v["http"]["requetes"][0];
    assert_eq!(
        (
            q["methode"].as_str(),
            q["chemin"].as_str(),
            q["corps"].as_str()
        ),
        (Some("POST"), Some("/hook?x=1"), Some("salut"))
    );
    assert!(v["http"]["requetes"].to_string().contains("Bearer ***(12)"));
    assert!(!s.journal.contains("jeton-secret"));
    assert!(v.get("smtp").is_none());

    // Pannes : statut, puis échecs avant succès ; un champ SMTP est refusé.
    s.outil(
        "syncrust_serveurs_test_configurer",
        json!({"protocole":"http","statut":503}),
    )
    .unwrap();
    assert!(http(port, "GET / HTTP/1.1\r\nHost: h\r\n\r\n").starts_with("HTTP/1.1 503"));
    s.outil(
        "syncrust_serveurs_test_configurer",
        json!({"protocole":"http","echecs_avant_succes":1}),
    )
    .unwrap();
    assert!(http(port, "GET / HTTP/1.1\r\nHost: h\r\n\r\n").starts_with("HTTP/1.1 500"));
    assert!(http(port, "GET / HTTP/1.1\r\nHost: h\r\n\r\n").starts_with("HTTP/1.1 200"));
    let e = s
        .outil(
            "syncrust_serveurs_test_configurer",
            json!({"protocole":"http","sans_starttls":true}),
        )
        .unwrap_err();
    assert!(e.contains("sans_starttls"), "{e}");
    let e = s
        .outil(
            "syncrust_serveurs_test_configurer",
            json!({"protocole":"http","statut":999}),
        )
        .unwrap_err();
    assert!(e.contains("statut"), "{e}");

    let v = s
        .outil(
            "syncrust_serveurs_test_recus",
            json!({"recepteur":"http","vider":true}),
        )
        .unwrap();
    assert_eq!(v["http"]["nombre"], 4);
    let v = s.outil("syncrust_serveurs_test_recus", json!({})).unwrap();
    assert_eq!(v["http"]["nombre"], 0);
    assert_eq!(v["smtp"]["nombre"], 0);

    // « {} » remet les récepteurs à zéro.
    s.outil("syncrust_serveurs_test_configurer", json!({}))
        .unwrap();
    assert!(http(port, "GET / HTTP/1.1\r\nHost: h\r\n\r\n").starts_with("HTTP/1.1 200"));
}

#[test]
fn messages_smtp_relus_avec_piece_jointe() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    let port = d["ports"]["smtp"].as_u64().unwrap() as u16;
    // Relais en clair sans authentification (P10), écrit à la main.
    let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut lec = BufReader::new(c.try_clone().unwrap());
    let mut c = c;
    reponse_smtp(&mut lec);
    let corps = "From: a@test.invalid\r\nTo: b@test.invalid\r\nSubject: =?UTF-8?B?w6l0w6k=?=\r\n\
        Content-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nbonjour\r\n\
        --B\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=\"..\\..\\j.zip\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--B--\r\n.\r\n";
    for cmd in [
        "EHLO t",
        "MAIL FROM:<a@test.invalid>",
        "RCPT TO:<b@test.invalid>",
        "DATA",
    ] {
        c.write_all(format!("{cmd}\r\n").as_bytes()).unwrap();
        let rep = reponse_smtp(&mut lec);
        assert!(
            rep.starts_with("250") || rep.starts_with("354"),
            "{cmd} : {rep}"
        );
    }
    c.write_all(corps.as_bytes()).unwrap();
    assert!(reponse_smtp(&mut lec).starts_with("250"));
    c.write_all(b"QUIT\r\n").unwrap();

    let v = s
        .outil("syncrust_serveurs_test_recus", json!({"recepteur":"smtp"}))
        .unwrap();
    let m = &v["smtp"]["messages"][0];
    assert_eq!(m["objet"], "été");
    assert_eq!(m["de"], "a@test.invalid");
    assert_eq!(m["chiffre"], false);
    assert_eq!(m["texte"], "bonjour");
    let pj = m["parties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["piece_jointe"] == true)
        .unwrap();
    assert_eq!(pj["nom"], "j.zip");
    assert_eq!(pj["taille"], 5);
    let chemin = pj["chemin"].as_str().unwrap();
    assert!(chemin.starts_with("serveurs_test/smtp/pieces/"), "{chemin}");
    assert_eq!(std::fs::read(r.join(chemin)).unwrap(), b"hello");
    assert!(r.join(m["eml"].as_str().unwrap()).is_file());
    // Les pièces se lisent avec syncrust_lister.
    let dossier = std::path::Path::new(chemin)
        .parent()
        .unwrap()
        .to_str()
        .unwrap();
    let l = s
        .outil("syncrust_lister", json!({"dossier": dossier}))
        .unwrap();
    assert!(l.to_string().contains("j.zip"), "{l}");
    let e = s.outil("syncrust_serveurs_test_etat", json!({})).unwrap();
    assert_eq!(e["smtp"]["stats"]["messages"], 1);

    let v = s
        .outil(
            "syncrust_serveurs_test_recus",
            json!({"recepteur":"smtp","vider":true}),
        )
        .unwrap();
    assert_eq!(v["smtp"]["nombre"], 1);
    let v = s
        .outil("syncrust_serveurs_test_recus", json!({"recepteur":"smtp"}))
        .unwrap();
    assert_eq!(v["smtp"]["nombre"], 0);

    // Pannes SMTP : sans STARTTLS.
    s.outil(
        "syncrust_serveurs_test_configurer",
        json!({"protocole":"smtp","sans_starttls":true}),
    )
    .unwrap();
    let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut lec = BufReader::new(c.try_clone().unwrap());
    let mut c = c;
    reponse_smtp(&mut lec);
    c.write_all(b"EHLO t\r\n").unwrap();
    let mut ehlo = String::new();
    loop {
        let mut l = String::new();
        lec.read_line(&mut l).unwrap();
        ehlo.push_str(&l);
        if l.starts_with("250 ") {
            break;
        }
    }
    assert!(!ehlo.contains("STARTTLS"), "{ehlo}");
}

#[test]
fn regenerer_ac_smtp() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let a = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        )
        .unwrap();
    let b = s
        .outil(
            "syncrust_serveurs_test_regenerer",
            json!({"objet":"ac_smtp"}),
        )
        .unwrap();
    assert_ne!(a["smtp"]["empreinte_ac"], b["smtp"]["empreinte_ac"]);
}
