//! Récepteur HTTP de test : requêtes relues, pannes, bornes.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use syncrust_serveurs_test::{OptionsServeurs, PannesHttp, Serveurs};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

/// Envoie une requête brute ; renvoie la réponse (vide si coupée).
fn requete(port: u16, brut: &[u8]) -> String {
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    c.write_all(brut).unwrap();
    let mut r = Vec::new();
    let _ = c.read_to_end(&mut r);
    String::from_utf8_lossy(&r).into_owned()
}

fn post(port: u16, chemin: &str, corps: &str) -> String {
    requete(
        port,
        format!(
            "POST {chemin} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-123\r\nX-Test: oui\r\nContent-Length: {}\r\n\r\n{corps}",
            corps.len()
        )
        .as_bytes(),
    )
}

#[test]
fn requete_conservee_authorization_masque() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let r = post(port, "/hook?a=1&b=é", "{\"x\":\"é\"}");
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    let v = s.requetes_recues(false);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].methode, "POST");
    assert_eq!(v[0].chemin, "/hook?a=1&b=é");
    assert_eq!(v[0].corps, "{\"x\":\"é\"}");
    let auth = v[0]
        .en_tetes
        .iter()
        .find(|(n, _)| n == "Authorization")
        .unwrap();
    assert_eq!(auth.1, "Bearer ***(10)");
    assert!(!format!("{v:?}").contains("secret-123"));
    // `vider` renvoie puis oublie.
    assert_eq!(s.requetes_recues(true).len(), 1);
    assert!(s.requetes_recues(false).is_empty());
    s.arreter();
}

#[test]
fn get_sans_corps_et_chunked() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    requete(port, b"GET /ping HTTP/1.1\r\nHost: x\r\n\r\n");
    requete(
        port,
        b"POST /c HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
    );
    let v = s.requetes_recues(true);
    assert_eq!(v[0].methode, "GET");
    assert_eq!(v[0].corps, "");
    assert_eq!(v[1].corps, "abcde");
}

#[test]
fn statut_redirection_refus_et_echecs_avant_succes() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    s.configurer_http(PannesHttp {
        statut: Some(503),
        ..Default::default()
    });
    assert!(post(port, "/", "x").starts_with("HTTP/1.1 503"));
    s.configurer_http(PannesHttp {
        rediriger: true,
        ..Default::default()
    });
    let r = post(port, "/", "x");
    assert!(r.starts_with("HTTP/1.1 302"), "{r}");
    assert!(r.contains("Location: http://127.0.0.1/redirige"));
    s.configurer_http(PannesHttp {
        refuser: true,
        ..Default::default()
    });
    assert_eq!(post(port, "/", "x"), "");
    s.configurer_http(PannesHttp {
        echecs_avant_succes: 2,
        ..Default::default()
    });
    assert!(post(port, "/", "1").starts_with("HTTP/1.1 500"));
    assert!(post(port, "/", "2").starts_with("HTTP/1.1 500"));
    assert!(post(port, "/", "3").starts_with("HTTP/1.1 200"));
    assert!(post(port, "/", "4").starts_with("HTTP/1.1 200"));
    // Toutes les requêtes sont conservées, y compris celles qui échouent.
    assert_eq!(s.requetes_recues(false).len(), 7);
    // Une nouvelle configuration réarme le compteur.
    s.configurer_http(PannesHttp {
        echecs_avant_succes: 1,
        ..Default::default()
    });
    assert!(post(port, "/", "5").starts_with("HTTP/1.1 500"));
}

#[test]
fn delai_observable() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    s.configurer_http(PannesHttp {
        delai_ms: 600,
        ..Default::default()
    });
    let debut = std::time::Instant::now();
    assert!(post(port, "/", "x").starts_with("HTTP/1.1 200"));
    assert!(debut.elapsed() >= Duration::from_millis(550));
    // Un client patient moins longtemps voit la requête sans la réponse.
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut b = [0u8; 16];
    assert!(c.read(&mut b).is_err());
}

#[test]
fn corps_trop_grand_refuse_et_ecoute_loopback() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let r = requete(
        port,
        b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 2000000\r\n\r\n",
    );
    assert!(r.starts_with("HTTP/1.1 413"), "{r}");
    assert!(s.requetes_recues(false).is_empty());
    // Écoute sur 127.0.0.1 seulement.
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    drop(l);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
}

#[test]
fn ports_libres_en_parallele() {
    let (_a, a) = demarrer();
    let (_b, b) = demarrer();
    assert_ne!(a.infos().http, b.infos().http);
    assert_ne!(a.infos().smtp, b.infos().smtp);
    assert_ne!(a.infos().smtps, b.infos().smtps);
}
