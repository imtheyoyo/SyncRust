//! AC de test et certificat du récepteur SMTP.
//!
//! `etat/ac_test.pem` (certificat public de l'AC, à citer en `certificat_ac`)
//! et `etat/smtp.pem` (certificat serveur signé par l'AC, avec sa clé) sont
//! créés ensemble, puis relus. La clé de l'AC n'est jamais conservée : seule
//! une régénération complète produit un nouveau couple.

use crate::materiel::{ecrire_prive, es, fournisseur, sha256_hex};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// Configuration TLS du récepteur SMTP et empreinte de l'AC.
pub(crate) struct MaterielSmtp {
    pub config: Arc<ServerConfig>,
    /// SHA-256 hexadécimal du certificat de l'AC.
    pub empreinte_ac: String,
}

fn generer(dossier_etat: &Path) -> io::Result<()> {
    let cle_ac = KeyPair::generate().map_err(es)?;
    let mut p_ac = CertificateParams::new(Vec::<String>::new()).map_err(es)?;
    p_ac.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p_ac.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p_ac.distinguished_name
        .push(DnType::CommonName, "AC de test SyncRust");
    let cert_ac = p_ac.self_signed(&cle_ac).map_err(es)?;
    let emetteur = Issuer::new(p_ac, cle_ac);

    let cle = KeyPair::generate().map_err(es)?;
    let mut p = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
        .map_err(es)?;
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.distinguished_name
        .push(DnType::CommonName, "Récepteur SMTP de test");
    let cert = p.signed_by(&cle, &emetteur).map_err(es)?;

    let mut pem = cert.pem();
    pem.push_str(&cle.serialize_pem());
    ecrire_prive(&dossier_etat.join("smtp.pem"), pem.as_bytes())?;
    std::fs::write(dossier_etat.join("ac_test.pem"), cert_ac.pem())
}

fn construire(dossier_etat: &Path) -> io::Result<MaterielSmtp> {
    let ac = std::fs::read(dossier_etat.join("ac_test.pem"))?;
    let ac = CertificateDer::from_pem_slice(&ac).map_err(es)?;
    let pem = std::fs::read(dossier_etat.join("smtp.pem"))?;
    let cert = CertificateDer::from_pem_slice(&pem).map_err(es)?;
    let cle = PrivateKeyDer::from_pem_slice(&pem).map_err(es)?;
    let config = ServerConfig::builder_with_provider(fournisseur())
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(es)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], cle)
        .map_err(es)?;
    Ok(MaterielSmtp {
        config: Arc::new(config),
        empreinte_ac: sha256_hex(ac.as_ref()),
    })
}

/// Relit l'AC et le certificat persistants, ou les crée (aussi si l'un manque
/// ou est illisible).
pub(crate) fn materiel(dossier_etat: &Path, regenerer: bool) -> io::Result<MaterielSmtp> {
    if !regenerer {
        if let Ok(m) = construire(dossier_etat) {
            return Ok(m);
        }
    }
    generer(dossier_etat)?;
    construire(dossier_etat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn couple_stable_puis_regenere() {
        let t = tempfile::tempdir().unwrap();
        let a = materiel(t.path(), false).unwrap().empreinte_ac;
        assert_eq!(materiel(t.path(), false).unwrap().empreinte_ac, a);
        assert_ne!(materiel(t.path(), true).unwrap().empreinte_ac, a);
        assert!(t.path().join("ac_test.pem").exists());
    }
}
