//! Serveur FTP / FTPS de test : démarrage, confinement, protocole, pannes.

mod client_ftp;

use client_ftp::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_serveurs_test::{
    InfosServeurs, OptionsServeurs, Pannes, Protocoles, Regeneration, Serveurs,
};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

fn compte_ftp(i: &InfosServeurs) -> (String, String) {
    let c = i.comptes.iter().find(|c| c.protocole == "ftp").unwrap();
    (c.utilisateur.clone(), c.mot_de_passe.to_string())
}

fn connecte(i: &InfosServeurs) -> Ftp {
    let (u, m) = compte_ftp(i);
    let mut f = Ftp::ouvrir(i.ftp);
    f.connecter(&u, &m);
    f
}

fn pannes(f: impl FnOnce(&mut Pannes)) -> Pannes {
    let mut p = Pannes::default();
    f(&mut p);
    p
}

#[test]
fn demarrage_ecoute_loopback_et_arret() {
    let (_t, s) = demarrer();
    let i = s.infos();
    assert!(i.ftp != 0 && i.ftps_implicite != 0 && i.sftp != 0);
    assert!(i.empreinte_cle_hote.starts_with("SHA256:"));
    assert_eq!(i.empreinte_certificat.len(), 64);
    assert_eq!(
        i.comptes.iter().filter(|c| c.protocole == "sftp").count(),
        2
    );
    for c in &i.comptes {
        assert_eq!(c.mot_de_passe.len(), 24);
        // Le Debug ne montre jamais le mot de passe.
        assert!(!format!("{c:?}").contains(c.mot_de_passe.as_str()));
    }
    for p in [i.ftp, i.ftps_implicite, i.sftp] {
        assert!(TcpStream::connect(("127.0.0.1", p)).is_ok());
    }
    // Aucune écoute sur l'adresse de la carte réseau, si elle existe.
    if let Ok(u) = UdpSocket::bind("0.0.0.0:0") {
        if u.connect("192.0.2.1:9").is_ok() {
            if let Ok(a) = u.local_addr() {
                if !a.ip().is_loopback() && !a.ip().is_unspecified() {
                    for p in [i.ftp, i.ftps_implicite, i.sftp] {
                        assert!(
                            TcpStream::connect_timeout(&(a.ip(), p).into(), Duration::from_secs(2))
                                .is_err(),
                            "écoute sur {a} : {p}"
                        );
                    }
                }
            }
        }
    }
    s.arreter();
    for p in [i.ftp, i.ftps_implicite, i.sftp] {
        assert!(
            TcpStream::connect(("127.0.0.1", p)).is_err(),
            "port {p} encore ouvert"
        );
    }
}

#[test]
fn un_port_prefere_occupe_est_remplace() {
    let occupe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupe.local_addr().unwrap().port();
    let t = tempfile::tempdir().unwrap();
    let mut o = OptionsServeurs::nouvelles(t.path().to_path_buf());
    o.ports.ftp = port;
    let s = Serveurs::demarrer(o).unwrap();
    assert_ne!(s.infos().ftp, port);
}

#[test]
fn authentification_et_session_de_base() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut f = Ftp::ouvrir(i.ftp);
    // Commande avant connexion.
    assert_eq!(f.cmd("PWD").0, 530);
    assert_eq!(f.cmd("USER ftptest").0, 331);
    assert_eq!(f.cmd("PASS mauvais").0, 530);
    assert_eq!(f.cmd("PASS x").0, 503);
    let (u, m) = compte_ftp(&i);
    f.connecter(&u, &m);
    assert_eq!(f.cmd("PWD").0, 257);
    assert_eq!(f.cmd("SYST").0, 215);
    assert_eq!(f.cmd("NOOP").0, 200);
    let feat = f.cmd("FEAT");
    for attendu in [
        "MLST",
        "MFMT",
        "UTF8",
        "REST STREAM",
        "SIZE",
        "MDTM",
        "AUTH TLS",
    ] {
        assert!(feat.1.contains(attendu), "{attendu} : {feat:?}");
    }
    assert_eq!(f.cmd("QUIT").0, 221);
}

#[test]
fn transferts_listes_et_operations() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut f = connecte(&i);
    assert_eq!(f.cmd("MKD dossier").0, 257);
    assert_eq!(f.cmd("MKD dossier").0, 550);
    assert_eq!(f.cmd("CWD dossier").0, 250);
    let contenu: Vec<u8> = (0..100_000u32).map(|n| (n % 251) as u8).collect();
    assert_eq!(f.televerser("STOR a.bin", &contenu).0, 226);
    assert_eq!(
        std::fs::read(i.racine_ftp.join("dossier/a.bin")).unwrap(),
        contenu
    );
    assert_eq!(f.cmd("SIZE a.bin"), (213, "213 100000".into()));
    // RETR, avec REST.
    let (_, lu, fin) = f.telecharger("RETR a.bin");
    assert_eq!(fin.0, 226);
    assert_eq!(lu, contenu);
    assert_eq!(f.cmd("REST 99000").0, 350);
    let (_, lu, _) = f.telecharger("RETR a.bin");
    assert_eq!(lu, contenu[99_000..]);
    // STOR avec REST (reprise) puis APPE.
    assert_eq!(f.televerser("STOR b.bin", &contenu[..40_000]).0, 226);
    assert_eq!(f.cmd("REST 40000").0, 350);
    assert_eq!(f.televerser("STOR b.bin", &contenu[40_000..]).0, 226);
    assert_eq!(
        std::fs::read(i.racine_ftp.join("dossier/b.bin")).unwrap(),
        contenu
    );
    assert_eq!(f.cmd("REST 999999").0, 350);
    assert_eq!(f.televerser("STOR b.bin", b"x").0, 554);
    assert_eq!(f.televerser("APPE b.bin", b"FIN").0, 226);
    assert!(std::fs::read(i.racine_ftp.join("dossier/b.bin"))
        .unwrap()
        .ends_with(b"FIN"));
    // Listes.
    let mlsd = f.liste("MLSD");
    assert!(mlsd.contains("type=file;size=100000;modify="), "{mlsd}");
    assert!(mlsd.contains("a.bin"), "{mlsd}");
    let list = f.liste("LIST");
    assert!(
        list.contains("-rw-r--r--") && list.contains("a.bin"),
        "{list}"
    );
    assert_eq!(f.liste("NLST").lines().count(), 2);
    assert!(f.liste("LIST -la").contains("b.bin"));
    // Renommage, suppression.
    assert_eq!(f.cmd("RNFR a.bin").0, 350);
    assert_eq!(f.cmd("RNTO c.bin").0, 250);
    assert_eq!(f.cmd("RNFR inconnu").0, 550);
    assert_eq!(f.cmd("DELE c.bin").0, 250);
    assert_eq!(f.cmd("DELE c.bin").0, 550);
    assert_eq!(f.cmd("CDUP").0, 250);
    assert_eq!(f.cmd("RMD dossier").0, 550); // non vide
    assert_eq!(f.cmd("CWD dossier").0, 250);
    assert_eq!(f.cmd("DELE b.bin").0, 250);
    assert_eq!(f.cmd("CDUP").0, 250);
    assert_eq!(f.cmd("RMD dossier").0, 250);
    // PWD à la racine.
    assert_eq!(f.cmd("PWD").1, "257 \"/\" est le dossier courant");
}

#[test]
fn dates_mfmt_site_utime_mdtm() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut f = connecte(&i);
    assert_eq!(f.televerser("STOR d.txt", b"x").0, 226);
    assert_eq!(f.cmd("MFMT 20200229123456 d.txt").0, 213);
    assert_eq!(f.cmd("MDTM d.txt"), (213, "213 20200229123456".into()));
    assert!(f.liste("MLSD").contains("modify=20200229123456;"));
    // LIST : date ancienne = jour et année.
    assert!(f.liste("LIST").contains("Feb 29  2020"));
    assert_eq!(f.cmd("SITE UTIME 20210101000000 d.txt").0, 200);
    assert_eq!(f.cmd("MDTM d.txt").1, "213 20210101000000");
    assert_eq!(
        f.cmd("SITE UTIME d.txt 20220202000000 20220303040506 20220202000000 UTC")
            .0,
        200
    );
    assert_eq!(f.cmd("MDTM d.txt").1, "213 20220303040506");
    assert_eq!(f.cmd("MDTM 20230101000000 d.txt").0, 213);
    assert_eq!(f.cmd("MDTM d.txt").1, "213 20230101000000");
    // Fichier récent : heure et minute.
    assert_eq!(f.televerser("STOR r.txt", b"y").0, 226);
    let l = f.liste("LIST");
    let ligne = l.lines().find(|x| x.ends_with("r.txt")).unwrap();
    assert!(ligne.contains(':'), "{ligne}");
    // Date réelle sur disque (File::set_modified).
    let m = std::fs::metadata(i.racine_ftp.join("d.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        m.duration_since(UNIX_EPOCH).unwrap().as_secs(),
        1_672_531_200
    );
    // Date invalide.
    assert_eq!(f.cmd("MFMT 2020 d.txt").0, 501);
    assert_eq!(f.cmd("MFMT 20200229123456 absent.txt").0, 550);
}

#[test]
fn confinement_chemins_et_liens() {
    let (t, s) = demarrer();
    let i = s.infos();
    std::fs::write(t.path().join("secret.txt"), b"secret").unwrap();
    let mut f = connecte(&i);
    for mauvais in [
        "CWD ..",
        "CWD ../..",
        "RETR ../../secret.txt",
        "STOR ../x",
        "MKD a/../b",
        "DELE /../secret.txt",
        "RETR a\\b",
    ] {
        let r = f.cmd(mauvais);
        assert!(r.0 == 553 || r.0 == 550, "{mauvais} : {r:?}");
    }
    assert!(t.path().join("secret.txt").exists());
    assert!(!t.path().join("x").exists());
    // CDUP à la racine reste à la racine.
    assert_eq!(f.cmd("CDUP").0, 250);
    assert_eq!(f.cmd("PWD").1, "257 \"/\" est le dossier courant");
    // Un chemin absolu s'entend depuis la racine du serveur.
    assert_eq!(f.cmd("MKD /abs").0, 257);
    assert!(i.racine_ftp.join("abs").is_dir());
    // Aucun lien n'est créé par le serveur (pas de commande SYMLINK).
    assert_eq!(f.cmd("SITE SYMLINK a b").0, 500);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.path(), i.racine_ftp.join("lien")).unwrap();
        assert_eq!(f.cmd("CWD lien").0, 550);
        assert_eq!(f.cmd("SIZE lien/secret.txt").0, 550);
        assert_eq!(f.cmd("DELE lien").0, 550);
        // Listé comme lien, jamais suivi.
        let l = f.liste("LIST");
        assert!(
            l.lines().any(|x| x.starts_with('l') && x.contains("lien")),
            "{l}"
        );
        assert!(f.liste("MLSD").contains("type=OS.unix=slink:"));
    }
}

#[test]
fn port_et_eprt_vers_une_autre_adresse_refuses_et_mode_actif() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut f = connecte(&i);
    assert_eq!(f.cmd("PORT 10,0,0,5,4,1").0, 504);
    assert_eq!(f.cmd("EPRT |1|192.0.2.7|1025|").0, 504);
    assert_eq!(f.cmd("EPRT |2|::1|1025|").0, 504);
    // Mode actif vers 127.0.0.1.
    assert_eq!(f.televerser("STOR actif.txt", b"abc").0, 226);
    let ecoute = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = ecoute.local_addr().unwrap().port();
    assert_eq!(
        f.cmd(&format!("PORT 127,0,0,1,{},{}", port / 256, port % 256))
            .0,
        200
    );
    f.envoyer("RETR actif.txt");
    let (mut d, _) = ecoute.accept().unwrap();
    d.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut v = Vec::new();
    d.read_to_end(&mut v).unwrap();
    assert_eq!(v, b"abc");
    assert_eq!(f.reponse().0, 150);
    assert_eq!(f.reponse().0, 226);
    // EPRT.
    let ecoute = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = ecoute.local_addr().unwrap().port();
    assert_eq!(f.cmd(&format!("EPRT |1|127.0.0.1|{port}|")).0, 200);
    f.envoyer("LIST");
    let (mut d, _) = ecoute.accept().unwrap();
    d.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut v = String::new();
    d.read_to_string(&mut v).unwrap();
    assert!(v.contains("actif.txt"));
    assert_eq!(f.reponse().0, 150);
    assert_eq!(f.reponse().0, 226);
}

#[test]
fn ftps_explicite_et_implicite() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let (u, m) = compte_ftp(&i);
    // Explicite.
    let mut f = Ftp::ouvrir(i.ftp);
    f.auth_tls(&i.empreinte_certificat);
    assert_eq!(f.cmd("PROT P").0, 200);
    f.prot_p = true;
    f.connecter(&u, &m);
    f.proteger();
    let r = f.televerser("STOR tls.txt", b"chiffre");
    assert_eq!(r.0, 226, "STOR en FTPES/PROT P : {r:?}");
    let (_, lu, fin) = f.telecharger("RETR tls.txt");
    assert_eq!((lu.as_slice(), fin.0), (&b"chiffre"[..], 226));
    assert!(f.liste("MLSD").contains("tls.txt"));
    assert_eq!(f.cmd("QUIT").0, 221);
    // Implicite.
    let mut g = Ftp::ouvrir_implicite(i.ftps_implicite, &i.empreinte_certificat);
    g.connecter(&u, &m);
    g.proteger();
    let (_, lu, _) = g.telecharger("RETR tls.txt");
    assert_eq!(lu, b"chiffre");
    // Un client qui épingle une autre empreinte est refusé.
    let faux = "00".repeat(32);
    let tcp = connecter(i.ftps_implicite);
    let mut flux = tls_sur(tcp, &config_epinglee(&faux));
    let mut b = [0u8; 16];
    assert!(flux.read(&mut b).is_err());
    // Données en clair sur un contrôle chiffré : permis tant que PROT C.
    let mut h = Ftp::ouvrir(i.ftp);
    h.auth_tls(&i.empreinte_certificat);
    h.connecter(&u, &m);
    assert!(h.liste("NLST").contains("tls.txt"));
}

#[test]
fn exiger_tls() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let (u, m) = compte_ftp(&i);
    s.configurer(Protocoles::Ftp, pannes(|p| p.exiger_tls = true));
    let mut f = Ftp::ouvrir(i.ftp);
    assert_eq!(f.cmd(&format!("USER {u}")).0, 530);
    f.auth_tls(&i.empreinte_certificat);
    f.connecter(&u, &m);
    // Données en clair refusées.
    let mut d = f.passif();
    assert_eq!(f.cmd("LIST").0, 522);
    let _ = d.write_all(b"");
    assert_eq!(f.cmd("PROT C").0, 534);
    f.proteger();
    assert!(f.liste("NLST").is_empty());
}

#[test]
fn coupure_apres_n_octets_televersement_puis_reprise() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let contenu: Vec<u8> = (0..200_000u32).map(|n| (n % 253) as u8).collect();
    s.configurer(
        Protocoles::Ftp,
        pannes(|p| {
            p.couper_apres_octets = Some(70_000);
            p.une_fois = true;
        }),
    );
    let mut f = connecte(&i);
    let r = f.televerser("STOR gros.bin", &contenu);
    assert_ne!(r.0, 226, "{r:?}");
    assert_eq!(
        std::fs::metadata(i.racine_ftp.join("gros.bin"))
            .unwrap()
            .len(),
        70_000
    );
    // Le contrôle est fermé.
    assert!(f.cmd("NOOP").0 != 200);
    // Une fois : la panne est levée, la reprise (REST) aboutit.
    assert_eq!(s.pannes(Protocoles::Ftp).couper_apres_octets, None);
    let mut g = connecte(&i);
    assert_eq!(g.cmd("REST 70000").0, 350);
    assert_eq!(g.televerser("STOR gros.bin", &contenu[70_000..]).0, 226);
    assert_eq!(
        std::fs::read(i.racine_ftp.join("gros.bin")).unwrap(),
        contenu
    );
}

#[test]
fn coupure_au_telechargement_et_connexions_refusees_apres() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let contenu = vec![7u8; 100_000];
    let mut f = connecte(&i);
    assert_eq!(f.televerser("STOR g.bin", &contenu).0, 226);
    s.configurer(
        Protocoles::Ftp,
        pannes(|p| {
            p.couper_apres_octets = Some(1000);
            p.refuser_connexions_apres_coupure = true;
        }),
    );
    let mut g = connecte(&i);
    let (_, lu, fin) = g.telecharger("RETR g.bin");
    assert_eq!(lu.len(), 1000);
    assert_ne!(fin.0, 226);
    // Après la coupure : nouvelles connexions refusées.
    let mut h = Ftp::ouvrir_sans_banniere(i.ftp);
    assert_eq!(h.reponse().0, 421);
    // `configurer({})` remet tout à zéro.
    s.configurer(Protocoles::Tous, Pannes::default());
    let mut k = connecte(&i);
    assert_eq!(k.cmd("NOOP").0, 200);
}

#[test]
fn refuser_connexions() {
    let (_t, s) = demarrer();
    let i = s.infos();
    s.configurer(Protocoles::Ftp, pannes(|p| p.refuser_connexions = true));
    let mut f = Ftp::ouvrir_sans_banniere(i.ftp);
    assert_eq!(f.reponse().0, 421);
}

#[test]
fn variantes_mfmt_mlsd_renommage_decalage() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let mut f = connecte(&i);
    assert_eq!(f.televerser("STOR v.txt", b"1").0, 226);
    assert_eq!(f.televerser("STOR w.txt", b"2").0, 226);
    assert_eq!(f.cmd("MFMT 20200101000000 v.txt").0, 213);
    drop(f);

    s.configurer(
        Protocoles::Ftp,
        pannes(|p| {
            p.sans_mfmt = true;
            p.sans_mlsd = true;
            p.refuser_renommage_ecrasant = true;
            p.dates_millisecondes = true;
        }),
    );
    let mut f = connecte(&i);
    let feat = f.cmd("FEAT").1;
    assert!(!feat.contains("MFMT") && !feat.contains("MLST"), "{feat}");
    assert_eq!(f.cmd("MFMT 20200101000000 v.txt").0, 500);
    assert_eq!(f.cmd("MLST v.txt").0, 502);
    let mut d = f.passif();
    assert_eq!(f.cmd("MLSD").0, 502);
    let _ = d.flush();
    // SITE UTIME reste disponible (MFMT absent seulement).
    assert_eq!(f.cmd("SITE UTIME 20190101000000 v.txt").0, 200);
    // Millisecondes.
    assert!(f.cmd("MDTM v.txt").1.starts_with("213 20190101000000.000"));
    // Renommage écrasant refusé.
    assert_eq!(f.cmd("RNFR v.txt").0, 350);
    assert_eq!(f.cmd("RNTO w.txt").0, 550);
    assert_eq!(std::fs::read(i.racine_ftp.join("w.txt")).unwrap(), b"2");
    assert_eq!(f.cmd("RNFR v.txt").0, 350);
    assert_eq!(f.cmd("RNTO z.txt").0, 250);

    s.configurer(
        Protocoles::Ftp,
        pannes(|p| {
            p.sans_mfmt = true;
            p.sans_site_utime = true;
            p.sans_mdtm_ecriture = true;
        }),
    );
    let mut f = connecte(&i);
    assert_eq!(f.cmd("SITE UTIME 20190101000000 w.txt").0, 500);
    // `MDTM <date> <fichier>` est alors lu comme un chemin : introuvable.
    assert_eq!(f.cmd("MDTM 20190101000000 w.txt").0, 550);

    // Décalage : un serveur en heure locale (+2 h).
    s.configurer(Protocoles::Ftp, pannes(|p| p.decalage_dates_s = 7200));
    let mut f = connecte(&i);
    assert_eq!(f.cmd("MFMT 20200101020000 w.txt").0, 213);
    assert_eq!(f.cmd("MDTM w.txt").1, "213 20200101020000");
    let reelle = std::fs::metadata(i.racine_ftp.join("w.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        reelle.duration_since(UNIX_EPOCH).unwrap().as_secs(),
        1_577_836_800
    );
}

#[test]
fn corruption_d_une_ecriture_et_latence() {
    let (_t, s) = demarrer();
    let i = s.infos();
    s.configurer(
        Protocoles::Ftp,
        pannes(|p| {
            p.corrompre_une_ecriture = true;
            p.latence_ms = 100;
        }),
    );
    let mut f = connecte(&i);
    let debut = std::time::Instant::now();
    assert_eq!(f.televerser("STOR c1.bin", b"ABCDEF").0, 226);
    assert!(debut.elapsed() >= Duration::from_millis(180), "latence");
    assert_eq!(f.televerser("STOR c2.bin", b"ABCDEF").0, 226);
    let c1 = std::fs::read(i.racine_ftp.join("c1.bin")).unwrap();
    assert_ne!(c1, b"ABCDEF");
    assert_eq!(c1.len(), 6);
    // Se désarme après usage.
    assert_eq!(
        std::fs::read(i.racine_ftp.join("c2.bin")).unwrap(),
        b"ABCDEF"
    );
    assert!(!s.pannes(Protocoles::Ftp).corrompre_une_ecriture);
}

#[test]
fn identifiants_et_empreintes_stables_puis_regeneres() {
    let t = tempfile::tempdir().unwrap();
    let o = || OptionsServeurs::nouvelles(t.path().to_path_buf());
    let a = Serveurs::demarrer(o()).unwrap();
    let ia = a.infos();
    a.arreter();
    let mut b = Serveurs::demarrer(o()).unwrap();
    let ib = b.infos();
    assert_eq!(ia.empreinte_certificat, ib.empreinte_certificat);
    assert_eq!(ia.empreinte_cle_hote, ib.empreinte_cle_hote);
    for (x, y) in ia.comptes.iter().zip(&ib.comptes) {
        assert_eq!(x.utilisateur, y.utilisateur);
        assert_eq!(*x.mot_de_passe, *y.mot_de_passe);
        assert_eq!(x.cle_privee, y.cle_privee);
    }
    b.regenerer(Regeneration::Certificat).unwrap();
    b.regenerer(Regeneration::CleHote).unwrap();
    let ic = b.infos();
    assert_ne!(ic.empreinte_certificat, ib.empreinte_certificat);
    assert_ne!(ic.empreinte_cle_hote, ib.empreinte_cle_hote);
    // Le nouveau certificat est servi aux nouvelles connexions.
    let mut f = Ftp::ouvrir(ic.ftp);
    f.auth_tls(&ic.empreinte_certificat);
    // Et il est persistant.
    drop(f);
    b.arreter();
    let c = Serveurs::demarrer(o()).unwrap();
    assert_eq!(c.infos().empreinte_certificat, ic.empreinte_certificat);
    assert_eq!(c.infos().empreinte_cle_hote, ic.empreinte_cle_hote);
    let _ = SystemTime::now();
}
