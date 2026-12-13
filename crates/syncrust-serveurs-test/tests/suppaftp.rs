//! Interopérabilité : le client FTP réel du projet (suppaftp) contre le serveur de test.

mod client_ftp;

use client_ftp::config_epinglee;
use std::io::Cursor;
use std::time::Duration;
use suppaftp::types::FileType;
use suppaftp::{FtpStream, RustlsConnector, RustlsFtpStream};
use syncrust_serveurs_test::{InfosServeurs, OptionsServeurs, Pannes, Protocoles, Serveurs};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

fn compte(i: &InfosServeurs) -> (String, String) {
    let c = i.comptes.iter().find(|c| c.protocole == "ftp").unwrap();
    (c.utilisateur.clone(), c.mot_de_passe.to_string())
}

#[test]
fn ftp_en_clair_passif_et_actif() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let (u, m) = compte(&i);
    for actif in [false, true] {
        let mut f = FtpStream::connect(("127.0.0.1", i.ftp)).unwrap();
        if actif {
            f = f.active_mode(Duration::from_secs(10));
        }
        f.login(u.as_str(), m.as_str()).unwrap();
        f.transfer_type(FileType::Binary).unwrap();
        let nom = if actif { "actif" } else { "passif" };
        f.mkdir(nom).unwrap();
        f.cwd(nom).unwrap();
        let contenu: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
        f.put_file("a.bin", &mut Cursor::new(contenu.clone()))
            .unwrap();
        assert_eq!(f.size("a.bin").unwrap(), 70_000);
        assert_eq!(f.retr_as_buffer("a.bin").unwrap().into_inner(), contenu);
        // Reprise (REST) et ajout (APPE).
        f.resume_transfer(69_000).unwrap();
        assert_eq!(
            f.retr_as_buffer("a.bin").unwrap().into_inner(),
            contenu[69_000..]
        );
        f.append_file("a.bin", &mut Cursor::new(b"FIN".to_vec()))
            .unwrap();
        assert_eq!(f.size("a.bin").unwrap(), 70_003);
        // Listes.
        let mlsd = f.mlsd(None).unwrap();
        assert!(
            mlsd.iter()
                .any(|l| l.contains("a.bin") && l.contains("size=70003")),
            "{mlsd:?}"
        );
        let list = f.list(None).unwrap();
        assert!(list.iter().any(|l| l.contains("a.bin")), "{list:?}");
        assert_eq!(f.nlst(None).unwrap(), ["a.bin"]);
        // Dates : MFMT annoncé par FEAT, MDTM relu.
        assert!(f.feat().unwrap().contains_key("MFMT"));
        f.custom_command("MFMT 20210304050607 a.bin", &[suppaftp::Status::File])
            .unwrap();
        assert_eq!(f.mdtm("a.bin").unwrap().to_string(), "2021-03-04T05:06:07");
        f.rename("a.bin", "b.bin").unwrap();
        f.rm("b.bin").unwrap();
        f.cdup().unwrap();
        f.rmdir(nom).unwrap();
        f.quit().unwrap();
    }
}

#[test]
fn ftps_explicite_et_implicite() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let (u, m) = compte(&i);
    let connecteur = || RustlsConnector::from(config_epinglee(&i.empreinte_certificat));
    // Explicite : AUTH TLS, PBSZ 0, PROT P.
    let mut f = RustlsFtpStream::connect(("127.0.0.1", i.ftp))
        .unwrap()
        .into_secure(connecteur(), "127.0.0.1")
        .unwrap();
    f.login(u.as_str(), m.as_str()).unwrap();
    f.transfer_type(FileType::Binary).unwrap();
    f.put_file("tls.txt", &mut Cursor::new(b"chiffre".to_vec()))
        .unwrap();
    let mut lu = String::new();
    f.retr("tls.txt", |r| {
        r.read_to_string(&mut lu)
            .map_err(suppaftp::FtpError::ConnectionError)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(lu, "chiffre");
    assert!(f.mlsd(None).unwrap().iter().any(|l| l.contains("tls.txt")));
    f.quit().unwrap();
    // Implicite.
    let mut g = RustlsFtpStream::connect_secure_implicit(
        ("127.0.0.1", i.ftps_implicite),
        connecteur(),
        "127.0.0.1",
    )
    .unwrap();
    g.login(u.as_str(), m.as_str()).unwrap();
    g.transfer_type(FileType::Binary).unwrap();
    assert_eq!(g.size("tls.txt").unwrap(), 7);
    assert_eq!(g.nlst(None).unwrap(), ["tls.txt"]);
    g.quit().unwrap();
    // Une empreinte différente est refusée par le client.
    let faux = RustlsConnector::from(config_epinglee(&"00".repeat(32)));
    let r = RustlsFtpStream::connect(("127.0.0.1", i.ftp))
        .unwrap()
        .into_secure(faux, "127.0.0.1");
    assert!(r.is_err());
}

#[test]
fn coupure_vue_par_le_client() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let (u, m) = compte(&i);
    s.configurer(
        Protocoles::Ftp,
        Pannes {
            couper_apres_octets: Some(5_000),
            ..Default::default()
        },
    );
    let mut f = FtpStream::connect(("127.0.0.1", i.ftp)).unwrap();
    f.login(u.as_str(), m.as_str()).unwrap();
    f.transfer_type(FileType::Binary).unwrap();
    let r = f.put_file("coupe.bin", &mut Cursor::new(vec![9u8; 50_000]));
    assert!(r.is_err(), "{r:?}");
    assert_eq!(
        std::fs::metadata(i.racine_ftp.join("coupe.bin"))
            .unwrap()
            .len(),
        5_000
    );
}
