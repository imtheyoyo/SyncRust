//! E-mail du journal contre le récepteur SMTP de test : STARTTLS exigé, TLS
//! implicite, pièce jointe ZIP, taille maximale, mauvais mot de passe,
//! restrictions, relais en clair sans authentification seulement.

mod commun;

use commun::{coffre, Donnees};
use std::io::Read;
use std::sync::Arc;
use syncrust_core::profil_v05::{FormatEmail, NotifEmail, PieceJointe};
use syncrust_core::{Coffre, CompteSmtp, ConfigGlobale, Notificateur, SecuriteSmtp};
use syncrust_notif::{Destination, NotificateurSyncRust, Restrictions};
use syncrust_serveurs_test::{InfosServeurs, OptionsServeurs, PannesSmtp, Serveurs};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

fn config(i: &InfosServeurs, implicite: bool, identifiant: &str) -> ConfigGlobale {
    let mut c = ConfigGlobale::default();
    c.smtp.insert(
        "test".into(),
        CompteSmtp {
            serveur: "127.0.0.1".into(),
            port: if implicite { i.smtps } else { i.smtp },
            securite: if implicite {
                SecuriteSmtp::Tls
            } else {
                SecuriteSmtp::Starttls
            },
            identifiant: identifiant.into(),
            expediteur: "SyncRust <syncrust@test.invalid>".into(),
            certificat_ac: i.ac_smtp.to_string_lossy().into_owned(),
            nom_ehlo: "syncrust.test".into(),
            delai_s: 10,
        },
    );
    c
}

fn coffre_smtp(i: &InfosServeurs, mdp: &str) -> Arc<Coffre> {
    coffre(&[("test-smtp", &i.compte_smtp.utilisateur, mdp)])
}

fn email() -> NotifEmail {
    NotifEmail {
        actif: true,
        quand: None,
        compte: "test".into(),
        a: vec!["dest@test.invalid".into()],
        objet: "SyncRust : %PROFILENAME% : %RUNRESULT%".into(),
        format: FormatEmail::Html,
        corps: String::new(),
        joindre: PieceJointe::Zip,
        taille_max_jointe_mo: 10,
    }
}

/// Donnees avec un journal JSONL + HTML sur disque.
fn donnees(dossier: &std::path::Path) -> Donnees {
    let mut d = Donnees::nouvelles("e1");
    let j = dossier.join("e1_20261214-213000.jsonl");
    let h = dossier.join("e1_20261214-213000.html");
    std::fs::write(&j, "{\"v\":1,\"type\":\"debut\"}\n").unwrap();
    std::fs::write(&h, "<!DOCTYPE html><p>journal</p>").unwrap();
    d.jsonl = Some(j);
    d.html = Some(h);
    d.profil.notifications.email = Some(email());
    d
}

fn notificateur(c: ConfigGlobale, k: Arc<Coffre>) -> NotificateurSyncRust {
    NotificateurSyncRust::nouveau(Arc::new(c), Some(k), Restrictions::aucune())
}

#[test]
fn starttls_authentification_et_zip() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    let d = donnees(t.path());
    let r = notificateur(config(&i, false, "test-smtp"), coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert_eq!(r.len(), 1);
    assert!(r[0].reussi, "{r:?}");
    assert_eq!(r[0].canal, "email");
    assert_eq!(r[0].message, "envoyé à 1 destinataire(s)");
    let m = s.messages_recus(true);
    assert_eq!(m.len(), 1);
    assert!(m[0].chiffre);
    assert_eq!(
        m[0].authentifie.as_deref(),
        Some(i.compte_smtp.utilisateur.as_str())
    );
    assert_eq!(m[0].objet, "SyncRust : e1 : Réussite");
    assert!(m[0].html.as_deref().unwrap_or("").contains("SyncRust : e1"));
    let zip = m[0]
        .parties
        .iter()
        .find(|p| p.piece_jointe)
        .expect("pièce jointe");
    assert_eq!(zip.nom, "e1_20261214-213000.zip");
    let octets = std::fs::read(zip.chemin.as_ref().unwrap()).unwrap();
    let mut a = zip::ZipArchive::new(std::io::Cursor::new(octets)).unwrap();
    let mut noms: Vec<String> = a.file_names().map(|n| n.unwrap().to_string()).collect();
    noms.sort();
    assert_eq!(
        noms,
        ["e1_20261214-213000.html", "e1_20261214-213000.jsonl"]
    );
    let mut c = String::new();
    a.by_name("e1_20261214-213000.jsonl")
        .unwrap()
        .read_to_string(&mut c)
        .unwrap();
    assert!(c.contains("\"debut\""));
    assert!(!format!("{r:?}").contains(&mdp));
}

#[test]
fn tls_implicite_et_texte() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    let mut d = donnees(t.path());
    let e = d.profil.notifications.email.as_mut().unwrap();
    e.format = FormatEmail::Texte;
    e.joindre = PieceJointe::Html;
    e.corps = "Profil %PROFILENAME% : %COPIES% copies".into();
    let r = notificateur(config(&i, true, "test-smtp"), coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    let m = s.messages_recus(true);
    assert!(m[0].chiffre);
    assert!(
        m[0].texte.contains("Profil e1 : 3 copies"),
        "{}",
        m[0].texte
    );
    assert!(m[0]
        .parties
        .iter()
        .any(|p| p.piece_jointe && p.nom == "e1_20261214-213000.html"));
}

#[test]
fn jamais_de_repli_en_clair() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    s.configurer_smtp(PannesSmtp {
        sans_starttls: true,
        ..Default::default()
    });
    let d = donnees(t.path());
    let r = notificateur(config(&i, false, "test-smtp"), coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("STARTTLS non proposé"), "{r:?}");
    assert!(s.messages_recus(false).is_empty());
    // Sans STARTTLS, même sans authentification : refus aussi.
    let r = notificateur(config(&i, false, ""), coffre(&[])).notifier(&d.fin());
    assert!(!r[0].reussi, "{r:?}");
    assert!(s.messages_recus(false).is_empty());
}

#[test]
fn securite_aucune_seulement_sans_authentification() {
    let (t, s) = demarrer();
    let i = s.infos();
    let d = donnees(t.path());
    let mut c = config(&i, false, "test-smtp");
    c.smtp.get_mut("test").unwrap().securite = SecuriteSmtp::Aucune;
    let r = notificateur(c.clone(), coffre_smtp(&i, "x")).notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("connexion en clair"), "{r:?}");
    assert!(s.messages_recus(false).is_empty());
    // Relais local sans authentification : permis (P10).
    c.smtp.get_mut("test").unwrap().identifiant.clear();
    let r = notificateur(c, coffre(&[])).notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    let m = s.messages_recus(true);
    assert!(!m[0].chiffre);
    assert!(m[0].authentifie.is_none());
}

#[test]
fn mauvais_mot_de_passe_sans_fuite() {
    let (t, s) = demarrer();
    let i = s.infos();
    let d = donnees(t.path());
    let r = notificateur(
        config(&i, false, "test-smtp"),
        coffre_smtp(&i, "MAUVAIS-MDP-77"),
    )
    .notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(r[0].message.contains("authentification refusée"), "{r:?}");
    assert!(!format!("{r:?}").contains("MAUVAIS-MDP-77"));
    assert!(s.messages_recus(false).is_empty());
}

#[test]
fn taille_maximale_pas_de_piece_jointe() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    let mut d = donnees(t.path());
    // Journal HTML incompressible de plus de 1 Mo.
    let mut alea = Vec::with_capacity(1_200_000);
    let mut x: u32 = 12345;
    for _ in 0..1_200_000 {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        alea.push((x >> 16) as u8);
    }
    std::fs::write(d.html.as_ref().unwrap(), &alea).unwrap();
    let e = d.profil.notifications.email.as_mut().unwrap();
    e.taille_max_jointe_mo = 1;
    let r = notificateur(config(&i, false, "test-smtp"), coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    assert!(r[0].message.contains("pièce jointe omise"), "{r:?}");
    let m = s.messages_recus(true);
    assert!(m[0].parties.iter().all(|p| !p.piece_jointe));
    assert!(m[0].html.as_deref().unwrap().contains("pièce jointe omise"));
}

#[test]
fn compte_absent_et_restrictions() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    let d = donnees(t.path());
    let r = notificateur(ConfigGlobale::default(), coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert!(
        !r[0].reussi && r[0].message.contains("aucun compte"),
        "{r:?}"
    );
    let n = NotificateurSyncRust::nouveau(
        Arc::new(config(&i, false, "test-smtp")),
        Some(coffre_smtp(&i, &mdp)),
        Restrictions::seulement(vec![Destination::Smtp {
            hote: "127.0.0.1".into(),
            port: i.smtps,
        }]),
    );
    let r = n.notifier(&d.fin());
    assert!(!r[0].reussi);
    assert!(
        r[0].message
            .contains("destination de notification non autorisée"),
        "{r:?}"
    );
    assert_eq!(s.stats_smtp().connexions, 0, "aucune connexion avant refus");
}

#[test]
fn certificat_ac_relatif_a_la_base() {
    let (t, s) = demarrer();
    let i = s.infos();
    let mdp = i.compte_smtp.mot_de_passe.to_string();
    let d = donnees(t.path());
    let mut c = config(&i, false, "test-smtp");
    let base = i.ac_smtp.parent().unwrap().to_path_buf();
    c.smtp.get_mut("test").unwrap().certificat_ac = i
        .ac_smtp
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let r = notificateur(c.clone(), coffre_smtp(&i, &mdp))
        .avec_base(&base)
        .notifier(&d.fin());
    assert!(r[0].reussi, "{r:?}");
    // Sans l'AC de test : certificat refusé (jamais d'acceptation aveugle).
    c.smtp.get_mut("test").unwrap().certificat_ac.clear();
    let r = notificateur(c, coffre_smtp(&i, &mdp)).notifier(&d.fin());
    assert!(!r[0].reussi, "{r:?}");
    assert_eq!(s.messages_recus(true).len(), 1);
}
