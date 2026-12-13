//! Matériel persistant des serveurs de test, sous `<racine>/serveurs_test/` :
//!
//! - `etat/certificat.pem` : certificat FTPS auto-signé et sa clé ;
//! - `etat/cle_hote_ed25519` : clé d'hôte SFTP (format OpenSSH) ;
//! - `etat/comptes.txt` : utilisateurs et mots de passe générés ;
//! - `cles/client_ed25519` (chiffrée par la phrase du compte) et
//!   `cles/client_ecdsa` (non chiffrée) avec leurs clés publiques.
//!
//! Tout est créé au premier démarrage puis relu : les empreintes et les
//! comptes sont stables d'un démarrage à l'autre. Les secrets ne sont jamais
//! journalisés.

use crate::alea::{chaine_aleatoire, AleaSysteme};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PrivateKey, PublicKey};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) const UTILISATEUR_FTP: &str = "ftptest";
pub(crate) const UTILISATEUR_SFTP: &str = "sftptest";
pub(crate) const UTILISATEUR_SFTP_NUE: &str = "sftpnue";
pub(crate) const UTILISATEUR_SMTP: &str = "smtptest";

pub(crate) fn es(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Fournisseur cryptographique rustls : `ring`, comme le reste du projet.
pub(crate) fn fournisseur() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// SHA-256 hexadécimal (minuscules, sans séparateur) d'un contenu.
pub(crate) fn sha256_hex(octets: &[u8]) -> String {
    Sha256::digest(octets)
        .iter()
        .map(|o| format!("{o:02x}"))
        .collect()
}

/// Écrit un fichier privé (lisible par son propriétaire seulement sous Unix).
pub(crate) fn ecrire_prive(chemin: &Path, contenu: &[u8]) -> io::Result<()> {
    if let Some(p) = chemin.parent() {
        std::fs::create_dir_all(p)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(chemin)?;
        f.write_all(contenu)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(chemin, contenu)
    }
}

// ---------------------------------------------------------------------------
// Certificat FTPS
// ---------------------------------------------------------------------------

/// Configuration TLS serveur et empreinte du certificat.
pub(crate) struct MaterielTls {
    pub config: Arc<ServerConfig>,
    pub empreinte: String,
}

fn construire_tls(pem: &[u8]) -> io::Result<MaterielTls> {
    let cert = CertificateDer::from_pem_slice(pem).map_err(es)?;
    let cle = PrivateKeyDer::from_pem_slice(pem).map_err(es)?;
    let empreinte = sha256_hex(cert.as_ref());
    let config = ServerConfig::builder_with_provider(fournisseur())
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(es)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], cle)
        .map_err(es)?;
    Ok(MaterielTls {
        config: Arc::new(config),
        empreinte,
    })
}

fn generer_certificat(chemin: &Path) -> io::Result<()> {
    let ck =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()])
            .map_err(es)?;
    let mut pem = ck.cert.pem();
    pem.push_str(&ck.signing_key.serialize_pem());
    ecrire_prive(chemin, pem.as_bytes())
}

/// Relit le certificat persistant, ou le crée (aussi s'il est illisible).
pub(crate) fn certificat(dossier_etat: &Path, regenerer: bool) -> io::Result<MaterielTls> {
    let chemin = dossier_etat.join("certificat.pem");
    if !regenerer {
        if let Ok(pem) = std::fs::read(&chemin) {
            if let Ok(m) = construire_tls(&pem) {
                return Ok(m);
            }
        }
    }
    generer_certificat(&chemin)?;
    construire_tls(&std::fs::read(&chemin)?)
}

// ---------------------------------------------------------------------------
// Clé d'hôte SFTP
// ---------------------------------------------------------------------------

/// Clé d'hôte et son empreinte (`SHA256:…`, comme `ssh-keygen -lf`).
pub(crate) struct MaterielHote {
    pub cle: PrivateKey,
    pub empreinte: String,
}

fn empreinte_cle(cle: &PrivateKey) -> String {
    cle.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// Relit la clé d'hôte persistante, ou la crée.
pub(crate) fn cle_hote(dossier_etat: &Path, regenerer: bool) -> io::Result<MaterielHote> {
    cle_hote_de(
        dossier_etat,
        "cle_hote_ed25519",
        Algorithm::Ed25519,
        regenerer,
    )
}

/// Seconde clé d'hôte persistante (ECDSA P-256), offerte après l'Ed25519 :
/// exerce le choix de l'algorithme déjà mémorisé par les clients.
pub(crate) fn cle_hote_ecdsa(dossier_etat: &Path) -> io::Result<MaterielHote> {
    cle_hote_de(
        dossier_etat,
        "cle_hote_ecdsa",
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
        false,
    )
}

fn cle_hote_de(
    dossier_etat: &Path,
    nom: &str,
    algo: Algorithm,
    regenerer: bool,
) -> io::Result<MaterielHote> {
    let chemin = dossier_etat.join(nom);
    if !regenerer {
        if let Ok(texte) = std::fs::read_to_string(&chemin) {
            if let Ok(cle) = PrivateKey::from_openssh(texte.as_bytes()) {
                if !cle.is_encrypted() {
                    let empreinte = empreinte_cle(&cle);
                    return Ok(MaterielHote { cle, empreinte });
                }
            }
        }
    }
    let cle = PrivateKey::random(&mut AleaSysteme, algo).map_err(es)?;
    let pem = cle.to_openssh(LineEnding::LF).map_err(es)?;
    ecrire_prive(&chemin, pem.as_bytes())?;
    let empreinte = empreinte_cle(&cle);
    Ok(MaterielHote { cle, empreinte })
}

// ---------------------------------------------------------------------------
// Comptes et clés clientes
// ---------------------------------------------------------------------------

/// Secrets générés des comptes de test.
#[derive(Clone)]
pub(crate) struct Secrets {
    pub ftp: Zeroizing<String>,
    pub sftp: Zeroizing<String>,
    pub phrase: Zeroizing<String>,
    pub sftp_nue: Zeroizing<String>,
    pub smtp: Zeroizing<String>,
}

fn valeur<'a>(texte: &'a str, cle: &str) -> Option<&'a str> {
    texte
        .lines()
        .find_map(|l| l.strip_prefix(cle).and_then(|r| r.strip_prefix('=')))
        .filter(|v| v.len() >= 16)
}

/// Relit les secrets persistants, ou les génère (24 caractères aléatoires).
/// Le mot de passe SMTP, ajouté en v0.5, est complété seul dans un fichier
/// existant (les autres secrets ne changent pas).
pub(crate) fn secrets(dossier_etat: &Path) -> io::Result<Secrets> {
    let chemin = dossier_etat.join("comptes.txt");
    let mut base = None;
    if let Ok(texte) = std::fs::read_to_string(&chemin) {
        if let (Some(a), Some(b), Some(c), Some(d)) = (
            valeur(&texte, "ftp"),
            valeur(&texte, "sftp"),
            valeur(&texte, "phrase"),
            valeur(&texte, "sftp_nue"),
        ) {
            let smtp = valeur(&texte, "smtp").map(|v| Zeroizing::new(v.to_string()));
            let complet = smtp.is_some();
            let s = Secrets {
                ftp: Zeroizing::new(a.to_string()),
                sftp: Zeroizing::new(b.to_string()),
                phrase: Zeroizing::new(c.to_string()),
                sftp_nue: Zeroizing::new(d.to_string()),
                smtp: smtp.unwrap_or_else(|| chaine_aleatoire(24)),
            };
            if complet {
                return Ok(s);
            }
            base = Some(s);
        }
    }
    let s = base.unwrap_or_else(|| Secrets {
        ftp: chaine_aleatoire(24),
        sftp: chaine_aleatoire(24),
        phrase: chaine_aleatoire(24),
        sftp_nue: chaine_aleatoire(24),
        smtp: chaine_aleatoire(24),
    });
    let texte = Zeroizing::new(format!(
        "# Comptes des serveurs de test (127.0.0.1 seulement) : valeurs aléatoires.\n\
         ftp={}\nsftp={}\nphrase={}\nsftp_nue={}\nsmtp={}\n",
        *s.ftp, *s.sftp, *s.phrase, *s.sftp_nue, *s.smtp
    ));
    ecrire_prive(&chemin, texte.as_bytes())?;
    Ok(s)
}

/// Clés clientes : chemins et clés publiques autorisées.
pub(crate) struct Cles {
    pub ed25519: PathBuf,
    pub ecdsa: PathBuf,
    pub pub_ed25519: PublicKey,
    pub pub_ecdsa: PublicKey,
}

/// Relit ou génère les clés clientes sous `dossier_cles`.
pub(crate) fn cles_clientes(dossier_cles: &Path, phrase: &str) -> io::Result<Cles> {
    let ed = dossier_cles.join("client_ed25519");
    let ec = dossier_cles.join("client_ecdsa");
    let pub_ed = charger_ou_generer(&ed, Algorithm::Ed25519, Some(phrase))?;
    let pub_ec = charger_ou_generer(
        &ec,
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
        None,
    )?;
    Ok(Cles {
        ed25519: ed,
        ecdsa: ec,
        pub_ed25519: pub_ed,
        pub_ecdsa: pub_ec,
    })
}

fn charger_ou_generer(
    chemin: &Path,
    algo: Algorithm,
    phrase: Option<&str>,
) -> io::Result<PublicKey> {
    let attendu_chiffre = phrase.is_some();
    if let Ok(texte) = std::fs::read_to_string(chemin) {
        if let Ok(cle) = PrivateKey::from_openssh(texte.as_bytes()) {
            // Une clé chiffrée doit s'ouvrir avec la phrase actuelle.
            let ok = cle.is_encrypted() == attendu_chiffre
                && phrase.is_none_or(|p| cle.decrypt(p.as_bytes()).is_ok());
            if ok {
                return Ok(cle.public_key().clone());
            }
        }
    }
    let cle = PrivateKey::random(&mut AleaSysteme, algo).map_err(es)?;
    let publique = cle.public_key().clone();
    let a_ecrire = match phrase {
        Some(p) => cle.encrypt(&mut AleaSysteme, p.as_bytes()).map_err(es)?,
        None => cle,
    };
    let pem = a_ecrire.to_openssh(LineEnding::LF).map_err(es)?;
    ecrire_prive(chemin, pem.as_bytes())?;
    let mut nom_pub = chemin.as_os_str().to_os_string();
    nom_pub.push(".pub");
    std::fs::write(PathBuf::from(nom_pub), publique.to_openssh().map_err(es)?)?;
    Ok(publique)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materiel_stable_puis_regenere() {
        let t = tempfile::tempdir().unwrap();
        let etat = t.path().join("etat");
        let cles = t.path().join("cles");
        let c1 = certificat(&etat, false).unwrap().empreinte;
        let h1 = cle_hote(&etat, false).unwrap().empreinte;
        let s1 = secrets(&etat).unwrap();
        let k1 = cles_clientes(&cles, &s1.phrase).unwrap();
        // Deuxième passage : tout est relu à l'identique.
        assert_eq!(certificat(&etat, false).unwrap().empreinte, c1);
        assert_eq!(cle_hote(&etat, false).unwrap().empreinte, h1);
        let s2 = secrets(&etat).unwrap();
        assert_eq!(*s1.ftp, *s2.ftp);
        assert_eq!(*s1.phrase, *s2.phrase);
        let k2 = cles_clientes(&cles, &s2.phrase).unwrap();
        assert_eq!(k1.pub_ed25519, k2.pub_ed25519);
        // Régénération : valeurs nouvelles.
        assert_ne!(certificat(&etat, true).unwrap().empreinte, c1);
        let h2 = cle_hote(&etat, true).unwrap().empreinte;
        assert_ne!(h2, h1);
        assert!(h2.starts_with("SHA256:"));
        assert_eq!(c1.len(), 64);
    }
}
