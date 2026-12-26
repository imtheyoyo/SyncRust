//! Récepteur SMTP de test, avec un vrai client (lettre) : STARTTLS, TLS
//! implicite, AUTH, pannes, pièces jointes, noms dangereux.

use lettre::message::header::ContentType;
use lettre::message::{Attachment, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::{Message, SmtpTransport, Transport};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;
use syncrust_serveurs_test::{InfosServeurs, OptionsServeurs, PannesSmtp, Regeneration, Serveurs};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

fn tls(i: &InfosServeurs) -> TlsParameters {
    let pem = std::fs::read(&i.ac_smtp).unwrap();
    TlsParameters::builder("127.0.0.1".to_string())
        .add_root_certificate(Certificate::from_pem(&pem).unwrap())
        .build_rustls()
        .unwrap()
}

fn transport(i: &InfosServeurs, implicite: bool, mdp: Option<&str>) -> SmtpTransport {
    let b = SmtpTransport::builder_dangerous("127.0.0.1").timeout(Some(Duration::from_secs(10)));
    let b = if implicite {
        b.port(i.smtps).tls(Tls::Wrapper(tls(i)))
    } else {
        b.port(i.smtp).tls(Tls::Required(tls(i)))
    };
    let b = match mdp {
        Some(m) => b
            .credentials(Credentials::new(
                i.compte_smtp.utilisateur.clone(),
                m.to_string(),
            ))
            .authentication(vec![Mechanism::Plain]),
        None => b,
    };
    b.build()
}

fn mdp(i: &InfosServeurs) -> String {
    i.compte_smtp.mot_de_passe.to_string()
}

fn message(objet: &str) -> Message {
    Message::builder()
        .from("SyncRust <syncrust@test.invalid>".parse().unwrap())
        .to("Dest <dest@test.invalid>".parse().unwrap())
        .subject(objet)
        .body("Bonjour, été".to_string())
        .unwrap()
}

#[test]
fn starttls_auth_et_lecture() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let m = message("Résultat : é & <b>");
    transport(&i, false, Some(&mdp(&i))).send(&m).unwrap();
    let v = s.messages_recus(false);
    assert_eq!(v.len(), 1);
    let r = &v[0];
    assert!(r.chiffre);
    assert_eq!(r.authentifie.as_deref(), Some("smtptest"));
    assert_eq!(r.de, "syncrust@test.invalid");
    assert_eq!(r.a, vec!["dest@test.invalid"]);
    assert_eq!(r.objet, "Résultat : é & <b>");
    assert!(r.texte.contains("Bonjour, été"));
    assert!(r.eml.exists());
    assert!(r
        .en_tetes
        .iter()
        .any(|(n, v)| n == "From" && v.contains("syncrust@test.invalid")));
    let st = s.stats_smtp();
    assert_eq!((st.starttls, st.auth_reussies, st.messages), (1, 1, 1));
    assert_eq!(s.messages_recus(true).len(), 1);
    assert!(s.messages_recus(false).is_empty());
}

#[test]
fn tls_implicite() {
    let (_t, s) = demarrer();
    let i = s.infos();
    transport(&i, true, Some(&mdp(&i)))
        .send(&message("implicite"))
        .unwrap();
    let v = s.messages_recus(false);
    assert!(v[0].chiffre);
    assert_eq!(v[0].authentifie.as_deref(), Some("smtptest"));
}

#[test]
fn mauvais_mot_de_passe_et_refuser_auth() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let e = transport(&i, false, Some("pas-le-bon"))
        .send(&message("x"))
        .unwrap_err();
    assert!(e.is_permanent(), "{e}");
    assert!(!e.to_string().contains("pas-le-bon"));
    assert!(s.messages_recus(false).is_empty());
    assert_eq!(s.stats_smtp().auth_refusees, 1);
    // Bon mot de passe, mais refus injecté.
    s.configurer_smtp(PannesSmtp {
        refuser_auth: true,
        ..Default::default()
    });
    assert!(transport(&i, false, Some(&mdp(&i)))
        .send(&message("x"))
        .is_err());
    assert_eq!(s.stats_smtp().auth_refusees, 2);
    assert!(s.messages_recus(false).is_empty());
}

#[test]
fn sans_starttls_refuse_sans_envoi_en_clair() {
    let (_t, s) = demarrer();
    let i = s.infos();
    s.configurer_smtp(PannesSmtp {
        sans_starttls: true,
        ..Default::default()
    });
    assert!(transport(&i, false, Some(&mdp(&i)))
        .send(&message("x"))
        .is_err());
    assert!(s.messages_recus(false).is_empty());
    // Le relais en clair sans authentification reste possible (P10).
    let clair = SmtpTransport::builder_dangerous("127.0.0.1")
        .port(i.smtp)
        .tls(Tls::None)
        .build();
    clair.send(&message("relais")).unwrap();
    let v = s.messages_recus(false);
    assert!(!v[0].chiffre);
    assert_eq!(v[0].authentifie, None);
}

#[test]
fn auth_refusee_en_clair() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut c = TcpStream::connect(("127.0.0.1", i.smtp)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut l = String::new();
    r.read_line(&mut l).unwrap();
    c.write_all(b"EHLO x\r\n").unwrap();
    let mut ehlo = String::new();
    loop {
        l.clear();
        r.read_line(&mut l).unwrap();
        ehlo.push_str(&l);
        if l.starts_with("250 ") {
            break;
        }
    }
    assert!(ehlo.contains("STARTTLS") && !ehlo.contains("AUTH"));
    c.write_all(b"AUTH PLAIN AHg6eA==\r\n").unwrap();
    l.clear();
    r.read_line(&mut l).unwrap();
    assert!(l.starts_with("538"), "{l}");
}

#[test]
fn code_temporaire_et_delai() {
    let (_t, s) = demarrer();
    let i = s.infos();
    s.configurer_smtp(PannesSmtp {
        code_temporaire: true,
        ..Default::default()
    });
    let e = transport(&i, false, Some(&mdp(&i)))
        .send(&message("x"))
        .unwrap_err();
    assert!(e.is_transient(), "{e}");
    s.configurer_smtp(PannesSmtp {
        delai_ms: 1500,
        ..Default::default()
    });
    let court = SmtpTransport::builder_dangerous("127.0.0.1")
        .port(i.smtp)
        .tls(Tls::Required(tls(&i)))
        .timeout(Some(Duration::from_millis(300)))
        .build();
    assert!(court.send(&message("x")).is_err());
}

#[test]
fn piece_jointe_extraite_et_nom_dangereux() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let zip = vec![0x50u8, 0x4b, 3, 4, 0, 1, 2, 255, 254];
    let m = Message::builder()
        .from("a@test.invalid".parse().unwrap())
        .to("b@test.invalid".parse().unwrap())
        .subject("pj")
        .multipart(
            MultiPart::mixed()
                .singlepart(SinglePart::html("<p>corps</p>".to_string()))
                .singlepart(
                    Attachment::new("..\\..\\evil.zip".to_string())
                        .body(zip.clone(), ContentType::parse("application/zip").unwrap()),
                )
                .singlepart(
                    Attachment::new("../../x.txt".to_string())
                        .body(b"ok".to_vec(), ContentType::TEXT_PLAIN),
                ),
        )
        .unwrap();
    transport(&i, false, Some(&mdp(&i))).send(&m).unwrap();
    let v = s.messages_recus(false);
    let r = &v[0];
    assert_eq!(r.html.as_deref(), Some("<p>corps</p>"));
    let pj: Vec<_> = r.parties.iter().filter(|p| p.piece_jointe).collect();
    assert_eq!(pj.len(), 2);
    assert_eq!(pj[0].nom, "evil.zip");
    assert_eq!(pj[0].type_mime, "application/zip");
    assert_eq!(pj[0].taille, zip.len() as u64);
    let chemin = pj[0].chemin.as_ref().unwrap();
    assert_eq!(std::fs::read(chemin).unwrap(), zip);
    let pieces = i.racine_ftp.parent().unwrap().join("smtp").join("pieces");
    // Comparaison après canonisation : sous Windows, le dossier temporaire
    // peut apparaître sous sa forme courte (8.3) d'un côté et longue de l'autre.
    let pieces_canon = std::fs::canonicalize(&pieces).unwrap();
    for p in &pj {
        let c = std::fs::canonicalize(p.chemin.as_ref().unwrap()).unwrap();
        assert!(c.starts_with(&pieces_canon), "{c:?}");
    }
    assert_eq!(pj[1].nom, "x.txt");
    assert!(!pieces.join("evil.zip").exists());
}

#[test]
fn message_trop_grand_refuse() {
    let (_t, s) = demarrer();
    let i = s.infos();
    // Écriture manuelle : plus de 25 Mio après TLS serait lent ; on vérifie
    // la limite par une grande ligne de DATA en clair (relais sans AUTH).
    let mut c = TcpStream::connect(("127.0.0.1", i.smtp)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut l = String::new();
    let mut lire = |r: &mut BufReader<TcpStream>| loop {
        l.clear();
        r.read_line(&mut l).unwrap();
        if l.as_bytes().get(3) != Some(&b'-') {
            return l.clone();
        }
    };
    lire(&mut r);
    for cmd in ["EHLO x", "MAIL FROM:<a@b.c>", "RCPT TO:<d@e.f>", "DATA"] {
        c.write_all(format!("{cmd}\r\n").as_bytes()).unwrap();
        lire(&mut r);
    }
    let ligne = vec![b'a'; 900];
    let mut gros = Vec::new();
    while gros.len() < 26 * 1024 * 1024 {
        gros.extend_from_slice(&ligne);
        gros.extend_from_slice(b"\r\n");
    }
    gros.extend_from_slice(b".\r\n");
    c.write_all(&gros).unwrap();
    assert!(lire(&mut r).starts_with("552"));
    assert!(s.messages_recus(false).is_empty());
}

#[test]
fn ac_regeneree_change_l_empreinte() {
    let (_t, mut s) = demarrer();
    let a = s.infos().empreinte_ac_smtp;
    s.regenerer(Regeneration::AcSmtp).unwrap();
    assert_ne!(s.infos().empreinte_ac_smtp, a);
    let i = s.infos();
    // Le nouveau couple fonctionne pour les nouvelles connexions.
    transport(&i, false, Some(&mdp(&i)))
        .send(&message("après"))
        .unwrap();
}

#[test]
fn numerotation_persistante_apres_redemarrage() {
    let t = tempfile::tempdir().unwrap();
    let ouvrir = || Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    let s = ouvrir();
    let i = s.infos();
    transport(&i, false, Some(&mdp(&i)))
        .send(&message("un"))
        .unwrap();
    let eml1 = s.messages_recus(false)[0].eml.clone();
    s.arreter();
    let s = ouvrir();
    let i2 = s.infos();
    assert_eq!(i2.empreinte_ac_smtp, i.empreinte_ac_smtp);
    assert_eq!(mdp(&i2), mdp(&i));
    transport(&i2, false, Some(&mdp(&i2)))
        .send(&message("deux"))
        .unwrap();
    let eml2 = s.messages_recus(false)[0].eml.clone();
    assert_ne!(eml1, eml2);
    assert!(eml1.exists() && eml2.exists());
}
