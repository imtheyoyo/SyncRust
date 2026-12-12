//! Client FTP/FTPS minimal des tests (sockets bruts, TLS par épinglage SHA-256).
#![allow(dead_code)]

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

fn fournisseur() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Vérificateur par épinglage : seul le certificat d'empreinte donnée passe ;
/// les signatures de la négociation restent vérifiées.
#[derive(Debug)]
struct Epingle {
    empreinte: String,
    fournisseur: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Epingle {
    fn verify_server_cert(
        &self,
        fin: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let h: String = Sha256::digest(fin.as_ref())
            .iter()
            .map(|o| format!("{o:02x}"))
            .collect();
        if h == self.empreinte {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("empreinte différente".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            m,
            c,
            d,
            &self.fournisseur.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            m,
            c,
            d,
            &self.fournisseur.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.fournisseur
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Configuration cliente qui n'accepte que le certificat d'empreinte donnée.
pub fn config_epinglee(empreinte: &str) -> Arc<ClientConfig> {
    let f = fournisseur();
    let c = ClientConfig::builder_with_provider(f.clone())
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Epingle {
            empreinte: empreinte.to_string(),
            fournisseur: f,
        }))
        .with_no_client_auth();
    Arc::new(c)
}

pub enum Flux {
    Aucun,
    Clair(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Flux {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Flux::Aucun => Ok(0),
            Flux::Clair(s) => s.read(b),
            Flux::Tls(s) => s.read(b),
        }
    }
}

impl Write for Flux {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Flux::Aucun => Ok(b.len()),
            Flux::Clair(s) => s.write(b),
            Flux::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Flux::Aucun => Ok(()),
            Flux::Clair(s) => s.flush(),
            Flux::Tls(s) => s.flush(),
        }
    }
}

pub fn tls_sur(tcp: TcpStream, config: &Arc<ClientConfig>) -> Flux {
    let nom = ServerName::try_from("127.0.0.1").unwrap();
    let c = ClientConnection::new(config.clone(), nom).unwrap();
    Flux::Tls(Box::new(StreamOwned::new(c, tcp)))
}

pub fn connecter(port: u16) -> TcpStream {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
    s
}

/// Client de contrôle FTP.
pub struct Ftp {
    pub ctl: Flux,
    tampon: Vec<u8>,
    pub config_tls: Option<Arc<ClientConfig>>,
    pub prot_p: bool,
}

impl Ftp {
    /// Connexion en clair ; lit la bannière.
    pub fn ouvrir(port: u16) -> Ftp {
        let mut f = Ftp {
            ctl: Flux::Clair(connecter(port)),
            tampon: Vec::new(),
            config_tls: None,
            prot_p: false,
        };
        assert_eq!(f.reponse().0, 220);
        f
    }

    /// Connexion en clair sans lire la bannière.
    pub fn ouvrir_sans_banniere(port: u16) -> Ftp {
        Ftp {
            ctl: Flux::Clair(connecter(port)),
            tampon: Vec::new(),
            config_tls: None,
            prot_p: false,
        }
    }

    /// Connexion TLS implicite ; lit la bannière.
    pub fn ouvrir_implicite(port: u16, empreinte: &str) -> Ftp {
        let config = config_epinglee(empreinte);
        let mut f = Ftp {
            ctl: tls_sur(connecter(port), &config),
            tampon: Vec::new(),
            config_tls: Some(config),
            prot_p: false,
        };
        assert_eq!(f.reponse().0, 220);
        f
    }

    /// `AUTH TLS` puis passage en TLS du contrôle.
    pub fn auth_tls(&mut self, empreinte: &str) {
        let r = self.cmd("AUTH TLS");
        assert_eq!(r.0, 234, "{r:?}");
        let config = config_epinglee(empreinte);
        let ancien = std::mem::replace(&mut self.ctl, Flux::Aucun);
        let Flux::Clair(tcp) = ancien else { panic!() };
        self.ctl = tls_sur(tcp, &config);
        self.config_tls = Some(config);
    }

    pub fn ligne(&mut self) -> Option<String> {
        loop {
            if let Some(p) = self.tampon.iter().position(|&b| b == b'\n') {
                let l: Vec<u8> = self.tampon.drain(..=p).collect();
                return Some(String::from_utf8_lossy(&l).trim_end().to_string());
            }
            let mut b = [0u8; 1024];
            match self.ctl.read(&mut b) {
                Ok(0) => return None,
                Ok(n) => self.tampon.extend_from_slice(&b[..n]),
                Err(_) => return None,
            }
        }
    }

    /// Réponse complète (multi-lignes comprises) : code et texte joint.
    pub fn reponse(&mut self) -> (u16, String) {
        let Some(premiere) = self.ligne() else {
            return (0, "connexion fermée".into());
        };
        let code: u16 = premiere[..3].parse().unwrap_or(0);
        let mut texte = premiere.clone();
        if premiere.as_bytes().get(3) == Some(&b'-') {
            while let Some(l) = self.ligne() {
                texte.push('\n');
                texte.push_str(&l);
                if l.len() > 3 && l[..3] == premiere[..3] && l.as_bytes()[3] == b' ' {
                    break;
                }
            }
        }
        (code, texte)
    }

    pub fn envoyer(&mut self, c: &str) {
        let _ = write!(self.ctl, "{c}\r\n");
        let _ = self.ctl.flush();
    }

    pub fn cmd(&mut self, c: &str) -> (u16, String) {
        self.envoyer(c);
        self.reponse()
    }

    pub fn connecter(&mut self, u: &str, mdp: &str) {
        assert_eq!(self.cmd(&format!("USER {u}")).0, 331);
        let r = self.cmd(&format!("PASS {mdp}"));
        assert_eq!(r.0, 230, "{r:?}");
    }

    /// `PBSZ 0` et `PROT P`.
    pub fn proteger(&mut self) {
        assert_eq!(self.cmd("PBSZ 0").0, 200);
        assert_eq!(self.cmd("PROT P").0, 200);
        self.prot_p = true;
    }

    fn envelopper_donnees(&self, tcp: TcpStream) -> Flux {
        if self.prot_p {
            tls_sur(tcp, self.config_tls.as_ref().unwrap())
        } else {
            Flux::Clair(tcp)
        }
    }

    /// Ouvre une connexion de données passive (EPSV).
    pub fn passif(&mut self) -> Flux {
        let r = self.cmd("EPSV");
        assert_eq!(r.0, 229, "{r:?}");
        let port: u16 = r.1.split('|').nth(3).unwrap().parse().unwrap();
        let tcp = connecter(port);
        self.envelopper_donnees(tcp)
    }

    /// Télécharge : `(code de 150, contenu, réponse finale)`.
    pub fn telecharger(&mut self, commande: &str) -> (u16, Vec<u8>, (u16, String)) {
        let mut d = self.passif();
        let r = self.cmd(commande);
        if r.0 != 150 && r.0 != 125 {
            return (r.0, Vec::new(), r);
        }
        let mut donnees = Vec::new();
        let mut b = [0u8; 8192];
        loop {
            match d.read(&mut b) {
                Ok(0) => break,
                Ok(n) => donnees.extend_from_slice(&b[..n]),
                Err(_) => break,
            }
        }
        let fin = self.reponse();
        (150, donnees, fin)
    }

    /// Téléverse (STOR/APPE) : réponse finale ou `150` d'ouverture refusée.
    pub fn televerser(&mut self, commande: &str, donnees: &[u8]) -> (u16, String) {
        let mut d = self.passif();
        let r = self.cmd(commande);
        if r.0 != 150 && r.0 != 125 {
            return r;
        }
        let _ = d.write_all(donnees);
        let _ = d.flush();
        if let Flux::Tls(t) = &mut d {
            t.conn.send_close_notify();
            let _ = t.flush();
            // Fin d'émission puis lecture jusqu'à la fin : ni ticket TLS ni
            // `close_notify` du serveur ne restent non lus, sinon la fermeture
            // se fait par RST (sous Windows, les données en attente côté
            // serveur sont alors perdues).
            let _ = t.sock.shutdown(std::net::Shutdown::Write);
            let mut b = [0u8; 1024];
            while matches!(t.read(&mut b), Ok(n) if n > 0) {}
        } else if let Flux::Clair(t) = &mut d {
            let _ = t.shutdown(std::net::Shutdown::Write);
        }
        drop(d);
        self.reponse()
    }

    pub fn liste(&mut self, commande: &str) -> String {
        let (c, donnees, fin) = self.telecharger(commande);
        assert_eq!(c, 150);
        assert_eq!(fin.0, 226, "{fin:?}");
        String::from_utf8(donnees).unwrap()
    }
}
