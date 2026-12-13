//! Serveur SFTP de test : authentification, confinement, protocole, pannes.

use russh::client::{self, Handle};
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::Disconnect;
use russh_sftp::client::{RawSftpSession, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, Packet, StatusCode};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use syncrust_serveurs_test::{
    CompteTest, InfosServeurs, OptionsServeurs, Pannes, Protocoles, Regeneration, Serveurs,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn demarrer() -> (tempfile::TempDir, Serveurs) {
    let t = tempfile::tempdir().unwrap();
    let s = Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
    (t, s)
}

struct Epingle(String);

impl client::Handler for Epingle {
    type Error = russh::Error;

    async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        match k {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                Ok(key.fingerprint(HashAlg::Sha256).to_string() == self.0)
            }
            _ => Ok(false),
        }
    }
}

async fn ouvrir(port: u16, empreinte: &str) -> Result<Handle<Epingle>, russh::Error> {
    let config = Arc::new(client::Config::default());
    client::connect(config, ("127.0.0.1", port), Epingle(empreinte.to_string())).await
}

fn compte<'a>(i: &'a InfosServeurs, u: &str) -> &'a CompteTest {
    i.comptes.iter().find(|c| c.utilisateur == u).unwrap()
}

async fn session_mdp(i: &InfosServeurs) -> Handle<Epingle> {
    let c = compte(i, "sftptest");
    let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
    let r = h
        .authenticate_password(&c.utilisateur, c.mot_de_passe.as_str())
        .await
        .unwrap();
    assert!(r.success());
    h
}

async fn flux_sftp(h: &Handle<Epingle>) -> russh::ChannelStream<russh::client::Msg> {
    let canal = h.channel_open_session().await.unwrap();
    canal.request_subsystem(true, "sftp").await.unwrap();
    canal.into_stream()
}

async fn sftp(h: &Handle<Epingle>) -> SftpSession {
    SftpSession::new(flux_sftp(h).await).await.unwrap()
}

fn cle(c: &CompteTest) -> PrivateKey {
    let texte = std::fs::read_to_string(c.cle_privee.as_ref().unwrap()).unwrap();
    let k = PrivateKey::from_openssh(texte.as_bytes()).unwrap();
    match &c.phrase {
        Some(p) => {
            assert!(k.is_encrypted());
            k.decrypt(p.as_bytes()).unwrap()
        }
        None => {
            assert!(!k.is_encrypted());
            k
        }
    }
}

fn pannes(f: impl FnOnce(&mut Pannes)) -> Pannes {
    let mut p = Pannes::default();
    f(&mut p);
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn authentification_mot_de_passe_et_cles() {
    let (_t, s) = demarrer();
    let i = s.infos();
    // Clé d'hôte : empreinte exposée = empreinte vue par le client.
    assert!(ouvrir(i.sftp, "SHA256:faux").await.is_err());
    // Mauvais mot de passe, mauvais utilisateur.
    let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
    assert!(!h
        .authenticate_password("sftptest", "mauvais")
        .await
        .unwrap()
        .success());
    assert!(!h
        .authenticate_password("inconnu", "x")
        .await
        .unwrap()
        .success());
    drop(h);
    // Mot de passe des deux comptes.
    for u in ["sftptest", "sftpnue"] {
        let c = compte(&i, u);
        let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
        assert!(h
            .authenticate_password(&c.utilisateur, c.mot_de_passe.as_str())
            .await
            .unwrap()
            .success());
    }
    // Clés : chiffrée (ed25519) et non chiffrée (ecdsa).
    for u in ["sftptest", "sftpnue"] {
        let c = compte(&i, u);
        let k = PrivateKeyWithHashAlg::new(Arc::new(cle(c)), None);
        let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
        assert!(
            h.authenticate_publickey(u, k).await.unwrap().success(),
            "{u}"
        );
    }
    // La clé d'un compte n'ouvre pas l'autre.
    let k = PrivateKeyWithHashAlg::new(Arc::new(cle(compte(&i, "sftptest"))), None);
    let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
    assert!(!h
        .authenticate_publickey("sftpnue", k)
        .await
        .unwrap()
        .success());
    // Une clé inconnue est refusée.
    let mut graine = [0u8; 32];
    getrandom::fill(&mut graine).unwrap();
    let inconnue =
        PrivateKey::new(KeypairData::from(Ed25519Keypair::from_seed(&graine)), "").unwrap();
    let mut h = ouvrir(i.sftp, &i.empreinte_cle_hote).await.unwrap();
    let k = PrivateKeyWithHashAlg::new(Arc::new(inconnue), None);
    assert!(!h
        .authenticate_publickey("sftptest", k)
        .await
        .unwrap()
        .success());
}

#[tokio::test(flavor = "multi_thread")]
async fn operations_de_fichiers_et_dossiers() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let h = session_mdp(&i).await;
    let sftp = sftp(&h).await;
    assert_eq!(sftp.canonicalize(".").await.unwrap(), "/");
    sftp.create_dir("/d").await.unwrap();
    assert!(sftp.create_dir("/d").await.is_err());
    let contenu: Vec<u8> = (0..300_000u32).map(|n| (n % 241) as u8).collect();
    ecrire(&sftp, "/d/a.bin", &contenu).await.unwrap();
    assert_eq!(
        std::fs::read(i.racine_sftp.join("d/a.bin")).unwrap(),
        contenu
    );
    assert_eq!(sftp.read("/d/a.bin").await.unwrap(), contenu);
    let m = sftp.metadata("/d/a.bin").await.unwrap();
    assert_eq!(m.size, Some(300_000));
    assert!(!m.is_dir());
    assert!(sftp.metadata("/d").await.unwrap().is_dir());
    // Lecture à une position et écriture à une position.
    let mut f = sftp.open("/d/a.bin").await.unwrap();
    use tokio::io::AsyncSeekExt;
    f.seek(std::io::SeekFrom::Start(299_000)).await.unwrap();
    let mut fin = Vec::new();
    f.read_to_end(&mut fin).await.unwrap();
    assert_eq!(fin, contenu[299_000..]);
    drop(f);
    let mut f = sftp
        .open_with_flags("/d/a.bin", OpenFlags::WRITE)
        .await
        .unwrap();
    f.seek(std::io::SeekFrom::Start(10)).await.unwrap();
    f.write_all(b"XYZ").await.unwrap();
    f.shutdown().await.unwrap();
    let relu = std::fs::read(i.racine_sftp.join("d/a.bin")).unwrap();
    assert_eq!(&relu[10..13], b"XYZ");
    assert_eq!(relu.len(), 300_000);
    // Listing : noms, tailles, pas de « . » ni « .. ».
    ecrire(&sftp, "/d/b.txt", b"b").await.unwrap();
    let noms: Vec<String> = sftp
        .read_dir("/d")
        .await
        .unwrap()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(noms, ["a.bin", "b.txt"]);
    // Renommage standard : refusé si la cible existe ; sinon accepté.
    assert!(sftp.rename("/d/b.txt", "/d/a.bin").await.is_err());
    sftp.rename("/d/b.txt", "/d/c.txt").await.unwrap();
    assert!(sftp.try_exists("/d/c.txt").await.unwrap());
    assert!(!sftp.try_exists("/d/b.txt").await.unwrap());
    // Suppression.
    assert!(sftp.remove_dir("/d").await.is_err());
    sftp.remove_file("/d/c.txt").await.unwrap();
    sftp.remove_file("/d/a.bin").await.unwrap();
    sftp.remove_dir("/d").await.unwrap();
    assert!(sftp.remove_file("/d/a.bin").await.is_err());
    // Ni SYMLINK ni READLINK.
    assert!(sftp.symlink("/l", "/x").await.is_err());
    assert!(sftp.read_link("/l").await.is_err());
    let _ = h.disconnect(Disconnect::ByApplication, "", "fr").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn confinement() {
    let (t, s) = demarrer();
    let i = s.infos();
    std::fs::write(t.path().join("secret.txt"), b"secret").unwrap();
    let h = session_mdp(&i).await;
    let sftp = sftp(&h).await;
    for mauvais in [
        "..",
        "../secret.txt",
        "/../secret.txt",
        "a/../../secret.txt",
        "a\\b",
    ] {
        assert!(sftp.read(mauvais).await.is_err(), "{mauvais}");
        assert!(ecrire(&sftp, mauvais, b"x").await.is_err(), "{mauvais}");
        assert!(sftp.create_dir(mauvais).await.is_err(), "{mauvais}");
        assert!(sftp.canonicalize(mauvais).await.is_err(), "{mauvais}");
    }
    // Un chemin absolu s'entend depuis la racine du serveur.
    ecrire(&sftp, "/abs.txt", b"x").await.unwrap();
    assert!(i.racine_sftp.join("abs.txt").exists());
    assert_eq!(
        std::fs::read(t.path().join("secret.txt")).unwrap(),
        b"secret"
    );
    assert!(!t.path().join("x").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.path(), i.racine_sftp.join("lien")).unwrap();
        assert!(sftp.read("/lien/secret.txt").await.is_err());
        assert!(sftp.read_dir("/lien").await.is_err());
        assert!(sftp.metadata("/lien").await.is_err());
        // lstat : le lien lui-même.
        let m = sftp.symlink_metadata("/lien").await.unwrap();
        assert!(m.is_symlink());
        let noms: Vec<String> = sftp
            .read_dir("/")
            .await
            .unwrap()
            .map(|e| e.file_name())
            .collect();
        assert!(noms.contains(&"lien".to_string()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn setstat_posix_rename_et_variantes() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let h = session_mdp(&i).await;
    let sftp = sftp(&h).await;
    ecrire(&sftp, "/f.txt", b"contenu").await.unwrap();
    ecrire(&sftp, "/g.txt", b"autre").await.unwrap();
    // SETSTAT : date de modification (secondes).
    let attrs = FileAttributes {
        mtime: Some(1_577_836_800),
        atime: Some(1_577_836_800),
        ..Default::default()
    };
    sftp.set_metadata("/f.txt", attrs.clone()).await.unwrap();
    let m = std::fs::metadata(i.racine_sftp.join("f.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        m.duration_since(UNIX_EPOCH).unwrap().as_secs(),
        1_577_836_800
    );
    assert_eq!(
        sftp.metadata("/f.txt").await.unwrap().mtime,
        Some(1_577_836_800)
    );

    // Session brute : extension posix-rename annoncée et fonctionnelle.
    let raw = RawSftpSession::new(flux_sftp(&h).await);
    let v = raw.init().await.unwrap();
    assert_eq!(
        v.extensions
            .get("posix-rename@openssh.com")
            .map(String::as_str),
        Some("1")
    );
    let donnees = |a: &str, b: &str| {
        let mut v = Vec::new();
        for x in [a, b] {
            v.extend_from_slice(&(x.len() as u32).to_be_bytes());
            v.extend_from_slice(x.as_bytes());
        }
        v
    };
    let r = raw
        .extended("posix-rename@openssh.com", donnees("/f.txt", "/g.txt"))
        .await
        .unwrap();
    assert!(matches!(r, Packet::Status(s) if s.status_code == StatusCode::Ok));
    assert_eq!(
        std::fs::read(i.racine_sftp.join("g.txt")).unwrap(),
        b"contenu"
    );
    assert!(!i.racine_sftp.join("f.txt").exists());
    drop(raw);

    // Renommage écrasant refusé, même en posix-rename.
    ecrire(&sftp, "/h.txt", b"h").await.unwrap();
    s.configurer(
        Protocoles::Sftp,
        pannes(|p| p.refuser_renommage_ecrasant = true),
    );
    let raw = RawSftpSession::new(flux_sftp(&h).await);
    raw.init().await.unwrap();
    assert!(!extended_ok(&raw, donnees("/h.txt", "/g.txt")).await);
    drop(raw);

    // Sans SETSTAT ni posix-rename.
    s.configurer(
        Protocoles::Sftp,
        pannes(|p| {
            p.sans_setstat = true;
            p.sans_posix_rename = true;
        }),
    );
    let sftp2 = SftpSession::new(flux_sftp(&h).await).await.unwrap();
    assert!(sftp2.set_metadata("/g.txt", attrs).await.is_err());
    let raw = RawSftpSession::new(flux_sftp(&h).await);
    let v = raw.init().await.unwrap();
    assert!(!v.extensions.contains_key("posix-rename@openssh.com"));
    assert!(!extended_ok(&raw, donnees("/h.txt", "/z.txt")).await);
    // Décalage des dates.
    s.configurer(Protocoles::Sftp, pannes(|p| p.decalage_dates_s = 3600));
    let sftp3 = SftpSession::new(flux_sftp(&h).await).await.unwrap();
    let reelle = std::fs::metadata(i.racine_sftp.join("g.txt"))
        .unwrap()
        .modified()
        .unwrap();
    let vue = sftp3.metadata("/g.txt").await.unwrap().mtime.unwrap() as u64;
    assert_eq!(
        vue,
        reelle.duration_since(UNIX_EPOCH).unwrap().as_secs() + 3600
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn coupure_apres_n_octets_ecriture_et_lecture() {
    let (_t, s) = demarrer();
    let i = s.infos();
    let contenu: Vec<u8> = (0..400_000u32).map(|n| (n % 239) as u8).collect();
    s.configurer(
        Protocoles::Sftp,
        pannes(|p| {
            p.couper_apres_octets = Some(100_000);
            p.une_fois = true;
        }),
    );
    let h = session_mdp(&i).await;
    let sftp = sftp(&h).await;
    // Le client ne voit pas la perte de la connexion avant son délai : on le raccourcit.
    sftp.set_timeout(1);
    assert!(ecrire(&sftp, "/gros.bin", &contenu).await.is_err());
    let t = std::fs::metadata(i.racine_sftp.join("gros.bin"))
        .unwrap()
        .len();
    assert_eq!(t, 100_000);
    assert_eq!(s.pannes(Protocoles::Sftp).couper_apres_octets, None);
    // La session est tombée ; une nouvelle connexion reprend à la position.
    let h2 = session_mdp(&i).await;
    let sftp2 = sftp_de(&h2).await;
    let mut f = sftp2
        .open_with_flags("/gros.bin", OpenFlags::WRITE)
        .await
        .unwrap();
    use tokio::io::AsyncSeekExt;
    f.seek(std::io::SeekFrom::Start(100_000)).await.unwrap();
    f.write_all(&contenu[100_000..]).await.unwrap();
    f.shutdown().await.unwrap();
    assert_eq!(
        std::fs::read(i.racine_sftp.join("gros.bin")).unwrap(),
        contenu
    );

    // Lecture coupée : seuls N octets arrivent, puis la session tombe.
    s.configurer(
        Protocoles::Sftp,
        pannes(|p| {
            p.couper_apres_octets = Some(50_000);
            p.refuser_connexions_apres_coupure = true;
        }),
    );
    let h3 = session_mdp(&i).await;
    let sftp3 = sftp_de(&h3).await;
    sftp3.set_timeout(1);
    let r = tokio::time::timeout(Duration::from_secs(5), sftp3.read("/gros.bin")).await;
    assert!(!matches!(r, Ok(Ok(_))));
    // Nouvelles connexions refusées après la coupure.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = ouvrir(i.sftp, &i.empreinte_cle_hote).await;
    match r {
        Err(_) => {}
        Ok(mut h) => assert!(h.authenticate_password("sftptest", "x").await.is_err()),
    }
    s.configurer(Protocoles::Tous, Pannes::default());
    let h4 = session_mdp(&i).await;
    assert_eq!(sftp_de(&h4).await.read("/gros.bin").await.unwrap(), contenu);
}

/// `posix-rename@openssh.com` : vrai si le serveur répond « Ok ».
async fn extended_ok(raw: &RawSftpSession, donnees: Vec<u8>) -> bool {
    matches!(
        raw.extended("posix-rename@openssh.com", donnees).await,
        Ok(Packet::Status(s)) if s.status_code == StatusCode::Ok
    )
}

/// Crée (ou tronque) un fichier et y écrit tout le contenu ; un client qui ne
/// voit pas la perte de connexion est arrêté après 5 s (erreur).
async fn ecrire(
    sftp: &SftpSession,
    chemin: &str,
    donnees: &[u8],
) -> Result<(), russh_sftp::client::error::Error> {
    let travail = async {
        let mut f = sftp.create(chemin).await?;
        f.write_all(donnees).await?;
        f.shutdown().await?;
        Ok(())
    };
    match tokio::time::timeout(Duration::from_secs(5), travail).await {
        Ok(r) => r,
        Err(_) => Err(russh_sftp::client::error::Error::Timeout),
    }
}

async fn sftp_de(h: &Handle<Epingle>) -> SftpSession {
    sftp(h).await
}

#[tokio::test(flavor = "multi_thread")]
async fn refus_de_connexion_corruption_et_regeneration() {
    let (_t, mut s) = demarrer();
    let i = s.infos();
    s.configurer(Protocoles::Sftp, pannes(|p| p.refuser_connexions = true));
    assert!(ouvrir(i.sftp, &i.empreinte_cle_hote).await.is_err());
    s.configurer(
        Protocoles::Sftp,
        pannes(|p| p.corrompre_une_ecriture = true),
    );
    let h = session_mdp(&i).await;
    let sftp = sftp(&h).await;
    ecrire(&sftp, "/c1.bin", b"ABCDEF").await.unwrap();
    ecrire(&sftp, "/c2.bin", b"ABCDEF").await.unwrap();
    assert_ne!(
        std::fs::read(i.racine_sftp.join("c1.bin")).unwrap(),
        b"ABCDEF"
    );
    assert_eq!(
        std::fs::read(i.racine_sftp.join("c2.bin")).unwrap(),
        b"ABCDEF"
    );
    // Régénération de la clé d'hôte : l'ancienne empreinte est refusée.
    s.regenerer(Regeneration::CleHote).unwrap();
    let j = s.infos();
    assert_ne!(i.empreinte_cle_hote, j.empreinte_cle_hote);
    assert!(ouvrir(i.sftp, &i.empreinte_cle_hote).await.is_err());
    assert!(ouvrir(i.sftp, &j.empreinte_cle_hote).await.is_ok());
}
