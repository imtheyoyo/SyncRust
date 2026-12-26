//! Webhooks contre le récepteur HTTP de test (127.0.0.1) : méthode, réessai,
//! délai, redirection refusée, jeton et URL du coffre, restrictions.

mod commun;

use commun::{coffre, Donnees};
use std::sync::Arc;
use syncrust_core::profil_v05::{NotifWebhook, Quand};
use syncrust_core::{ConfigGlobale, Notificateur};
use syncrust_notif::{Destination, NotificateurSyncRust, Restrictions};
use syncrust_serveurs_test::{OptionsServeurs, PannesHttp, Serveurs};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

fn webhook(url: String, message: &str) -> NotifWebhook {
    NotifWebhook {
        url,
        url_coffre: String::new(),
        jeton_coffre: String::new(),
        methode: Default::default(),
        message: message.into(),
        type_contenu: String::new(),
        quand: None,
        delai_s: 5,
        essais: 1,
        pause_s: 0,
    }
}

fn notificateur(c: Option<Arc<syncrust_core::Coffre>>, r: Restrictions) -> NotificateurSyncRust {
    NotificateurSyncRust::nouveau(Arc::new(ConfigGlobale::default()), c, r)
}

#[test]
fn get_sans_message_post_avec_message() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let mut d = Donnees::nouvelles("w1");
    d.profil.notifications.webhook = vec![
        webhook(
            format!("http://127.0.0.1:{port}/a?p=%PROFILENAME%&r=%RUNRESULT%"),
            "",
        ),
        NotifWebhook {
            type_contenu: "application/json".into(),
            ..webhook(
                format!("http://127.0.0.1:{port}/b"),
                r#"{"code":%CODE%,"profil":"%PROFILENAME%"}"#,
            )
        },
    ];
    let r = notificateur(None, Restrictions::aucune()).notifier(&d.fin());
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r.iter().all(|x| x.reussi && x.canal == "webhook"), "{r:?}");
    assert!(
        r[0].message.contains(&format!("http://127.0.0.1:{port}/…")),
        "{r:?}"
    );
    assert!(!r[0].message.contains("/a?"), "URL non réduite : {r:?}");
    let q = s.requetes_recues(true);
    assert_eq!(q.len(), 2);
    assert_eq!(q[0].methode, "GET");
    assert_eq!(q[0].chemin, "/a?p=w1&r=R%C3%A9ussite");
    assert_eq!(q[1].methode, "POST");
    assert_eq!(q[1].chemin, "/b");
    assert_eq!(q[1].corps, r#"{"code":0,"profil":"w1"}"#);
    assert!(q[1]
        .en_tetes
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("content-type") && v == "application/json"));
}

#[test]
fn reessai_apres_500() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    s.configurer_http(PannesHttp {
        statut: None,
        echecs_avant_succes: 1,
        ..Default::default()
    });
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        essais: 2,
        ..webhook(format!("http://127.0.0.1:{port}/x"), "")
    }];
    let r = notificateur(None, Restrictions::aucune()).notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    assert!(r[0].message.contains("essai 2"), "{r:?}");
    assert_eq!(s.requetes_recues(true).len(), 2);
    // Toujours en échec : échec après 2 essais, statut cité.
    s.configurer_http(PannesHttp {
        statut: Some(503),
        ..Default::default()
    });
    let r = notificateur(None, Restrictions::aucune()).notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("échec après 2 essai(s)"), "{r:?}");
    assert!(r[0].message.contains("503"), "{r:?}");
}

#[test]
fn delai_redirection_et_refus() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        delai_s: 1,
        ..webhook(format!("http://127.0.0.1:{port}/x?jeton=SECRET123"), "")
    }];
    let n = notificateur(None, Restrictions::aucune());
    s.configurer_http(PannesHttp {
        delai_ms: 3000,
        ..Default::default()
    });
    let r = n.notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("délai dépassé"), "{r:?}");
    s.configurer_http(PannesHttp {
        rediriger: true,
        ..Default::default()
    });
    let r = n.notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("redirection refusée"), "{r:?}");
    s.requetes_recues(true);
    s.configurer_http(PannesHttp {
        refuser: true,
        ..Default::default()
    });
    let r = n.notifier(&d.fin());
    assert!(!r[0].reussi, "{r:?}");
    // Redirection : une seule requête, jamais suivie.
    for x in &r {
        assert!(!x.message.contains("SECRET123"), "{x:?}");
    }
}

#[test]
fn jeton_et_url_du_coffre() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let url = format!("http://127.0.0.1:{port}/hook/JETON-DANS-URL?k=%PROFILENAME%");
    let c = coffre(&[
        ("jeton-test", "x", "JETON-SECRET-42"),
        ("url-test", "x", &url),
    ]);
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        url: String::new(),
        url_coffre: "url-test".into(),
        jeton_coffre: "jeton-test".into(),
        ..webhook(String::new(), "corps")
    }];
    let r = notificateur(Some(c), Restrictions::aucune()).notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    let texte = format!("{r:?}");
    assert!(!texte.contains("JETON"), "{texte}");
    let q = s.requetes_recues(true);
    assert_eq!(q[0].chemin, "/hook/JETON-DANS-URL?k=w");
    assert!(q[0]
        .en_tetes
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("authorization") && v == "Bearer ***(15)"));
    // Entrée absente du coffre ou coffre indisponible : échec non bloquant.
    let r = notificateur(None, Restrictions::aucune()).notifier(&d.fin());
    assert!(!r[0].reussi && r[0].message.contains("coffre"), "{r:?}");
}

#[test]
fn restrictions_avant_connexion() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![
        webhook("https://exemple.invalid/x".into(), ""),
        webhook(format!("http://127.0.0.1:{}/x", port + 1), ""),
        webhook(format!("http://127.0.0.1:{port}/ok"), ""),
    ];
    let r = notificateur(
        None,
        Restrictions::seulement(vec![Destination::Http {
            hote: "127.0.0.1".into(),
            port,
        }]),
    )
    .notifier(&d.fin());
    assert!(
        !r[0].reussi
            && r[0]
                .message
                .contains("destination de notification non autorisée")
    );
    assert!(r[0].message.contains("https://exemple.invalid/…"), "{r:?}");
    assert!(!r[1].reussi && r[1].message.contains("non autorisée"));
    assert!(r[2].reussi, "{r:?}");
    assert!(r[0].message.starts_with("n° 1 : "), "{r:?}");
    assert_eq!(s.requetes_recues(true).len(), 1);
}

#[test]
fn filtres_quand_et_simulation() {
    let (_t, s) = demarrer();
    let port = s.infos().http;
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        quand: Some(Quand::Echec),
        ..webhook(format!("http://127.0.0.1:{port}/x"), "")
    }];
    let n = notificateur(None, Restrictions::aucune());
    assert!(n.notifier(&d.fin()).is_empty());
    d.code = 2;
    d.simulation = true;
    assert!(n.notifier(&d.fin()).is_empty(), "pas_en_simulation");
    d.simulation = false;
    assert_eq!(n.notifier(&d.fin()).len(), 1);
    // Essai : sans filtre.
    d.code = 0;
    let e = n.essayer(&d.profil, Some(syncrust_notif::Canal::Webhook));
    assert_eq!(e.len(), 1);
    assert!(e[0].resultat.reussi);
    assert!(n
        .essayer(&d.profil, Some(syncrust_notif::Canal::Email))
        .is_empty());
    assert_eq!(s.requetes_recues(true).len(), 2);
}

/// Serveur qui répond 500 en citant le corps donné, une fois.
fn serveur_bavard(corps: &'static str) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut f, _) = l.accept().unwrap();
        // Requête lue jusqu'au bout : sous Windows, fermer avec des octets non
        // lus couperait la réponse.
        let (mut recu, mut tampon) = (Vec::new(), [0u8; 1024]);
        while !recu.ends_with(b"corps") {
            match f.read(&mut tampon) {
                Ok(n) if n > 0 => recu.extend_from_slice(&tampon[..n]),
                _ => break,
            }
        }
        let _ = write!(
            f,
            "HTTP/1.1 500 Erreur\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corps}",
            corps.len()
        );
    });
    port
}

#[test]
fn secret_partiellement_cite_par_le_serveur_absent_du_message() {
    // Segment seul, valeur de requête décodée, début du jeton : aucun n'est
    // l'URL, le chemin ou le jeton exact.
    let corps = "topic SEGMENT-SECRET unknown, key=VALEUR SECRETE, token JETON-SE...";
    let port = serveur_bavard(corps);
    let url = format!("http://127.0.0.1:{port}/hook/SEGMENT-SECRET?cle=VALEUR%20SECRETE");
    let c = coffre(&[("url-test", "x", &url), ("jeton-test", "x", "JETON-SECRET")]);
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        url_coffre: "url-test".into(),
        ..webhook(String::new(), "corps")
    }];
    let r = notificateur(Some(c.clone()), Restrictions::aucune()).notifier(&d.fin());
    assert!(!r[0].reussi && r[0].message.contains("statut 500"), "{r:?}");
    assert!(!r[0].message.contains("SECRET"), "{r:?}");
    // Jeton seul au coffre.
    let port = serveur_bavard(corps);
    d.profil.notifications.webhook = vec![NotifWebhook {
        jeton_coffre: "jeton-test".into(),
        ..webhook(format!("http://127.0.0.1:{port}/x"), "corps")
    }];
    let r = notificateur(Some(c), Restrictions::aucune()).notifier(&d.fin());
    assert!(r[0].message.contains("statut 500"), "{r:?}");
    assert!(!r[0].message.contains("JETON"), "{r:?}");
    // Sans secret : la réponse reste citée (diagnostic).
    let port = serveur_bavard(corps);
    d.profil.notifications.webhook = vec![webhook(format!("http://127.0.0.1:{port}/x"), "corps")];
    let r = notificateur(None, Restrictions::aucune()).notifier(&d.fin());
    assert!(r[0].message.contains("topic"), "{r:?}");
}

#[test]
fn jeton_refuse_en_clair_hors_boucle_locale() {
    let c = coffre(&[("jeton-test", "x", "JETON-SECRET")]);
    let mut d = Donnees::nouvelles("w");
    d.profil.notifications.webhook = vec![NotifWebhook {
        jeton_coffre: "jeton-test".into(),
        ..webhook("http://exemple.invalid/x".into(), "corps")
    }];
    let r = notificateur(Some(c), Restrictions::aucune()).notifier(&d.fin());
    assert!(!r[0].reussi && r[0].message.contains("en clair"), "{r:?}");
}
