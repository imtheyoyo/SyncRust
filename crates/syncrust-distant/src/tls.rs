//! Configuration TLS des clients FTPS (lot C, `docs/PLAN_v0.4.md` §6.2).
//!
//! - **Sans épinglage** : vérificateur du système (`rustls-platform-verifier` :
//!   magasin de Windows, nom d'hôte de l'URL, validité). Un certificat
//!   auto-signé est refusé ; l'erreur cite l'empreinte reçue pour aider à
//!   l'épingler.
//! - **Avec `empreinte_certificat`** : accepté si et seulement si le SHA-256
//!   du certificat final est celui attendu (ni nom d'hôte, ni chaîne) ; un
//!   certificat expiré donne un avertissement. Une autre empreinte est
//!   refusée, même si la chaîne est valide.
//! - Les signatures de la négociation sont vérifiées dans les deux cas.
//! - Aucun vérificateur complaisant, nulle part (les tests épinglent).

use crate::ftp::liste::civil_vers_unix;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

/// Fournisseur cryptographique de toutes les configurations rustls de
/// SyncRust : `ring` (aucune bibliothèque système, aucun cmake ni NASM sous
/// Windows).
///
/// rustls est épinglé en 0.23.47 (`Cargo.toml` du workspace) : à partir de
/// 0.23.48, `crypto::ring::default_provider()` est déclaré obsolète sans
/// remplaçant non obsolète pour ring, ce qui casserait `clippy -D warnings`.
/// Toute configuration doit être construite avec
/// `ClientConfig::builder_with_provider(fournisseur_crypto())` (jamais avec le
/// fournisseur « par défaut du processus », qui dépend des fonctions activées).
pub fn fournisseur_crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// SHA-256 d'un certificat, en hexadécimal minuscule sans séparateur (forme
/// acceptée telle quelle par `empreinte_certificat`).
pub fn empreinte_hex(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|o| format!("{o:02x}"))
        .collect()
}

/// Analyse `empreinte_certificat` : hexadécimal, avec ou sans `:` (ou
/// espaces), casse indifférente, 32 octets exactement.
pub fn analyser_empreinte(texte: &str) -> Result<[u8; 32], String> {
    let hex: String = texte
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '-'))
        .collect();
    let invalide = || {
        "empreinte_certificat invalide : 64 chiffres hexadécimaux attendus (SHA-256, « : » \
         permis)"
            .to_string()
    };
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalide());
    }
    let mut sortie = [0u8; 32];
    for (i, o) in sortie.iter_mut().enumerate() {
        *o = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| invalide())?;
    }
    Ok(sortie)
}

/// Lit un élément DER (étiquette, contenu, reste).
fn tlv(d: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&etiquette, d) = d.split_first()?;
    let (&l0, mut d) = d.split_first()?;
    let longueur = if l0 < 0x80 {
        usize::from(l0)
    } else {
        let n = usize::from(l0 & 0x7f);
        if n == 0 || n > 4 || d.len() < n {
            return None;
        }
        let l = d[..n]
            .iter()
            .fold(0usize, |a, &b| (a << 8) | usize::from(b));
        d = &d[n..];
        l
    };
    (d.len() >= longueur).then(|| (etiquette, &d[..longueur], &d[longueur..]))
}

/// Fin de validité (`notAfter`, secondes Unix) d'un certificat X.509 DER.
pub(crate) fn fin_validite(der: &[u8]) -> Option<i64> {
    let (_, cert, _) = tlv(der)?;
    let (_, mut tbs, _) = tlv(cert)?;
    let (e, _, r) = tlv(tbs)?;
    if e == 0xa0 {
        tbs = r; // version
    }
    for _ in 0..3 {
        tbs = tlv(tbs)?.2; // numéro de série, algorithme, émetteur
    }
    let (_, validite, _) = tlv(tbs)?;
    let (_, _, r) = tlv(validite)?;
    let (e, apres, _) = tlv(r)?;
    let texte = std::str::from_utf8(apres).ok()?.trim_end_matches('Z');
    let (an, reste) = match e {
        0x17 => {
            let a: i64 = texte.get(..2)?.parse().ok()?;
            (if a < 50 { 2000 + a } else { 1900 + a }, texte.get(2..)?)
        }
        0x18 => (texte.get(..4)?.parse().ok()?, texte.get(4..)?),
        _ => return None,
    };
    let n = |a: usize| reste.get(a..a + 2).and_then(|x| x.parse::<i64>().ok());
    civil_vers_unix(an, n(0)?, n(2)?, n(4)?, n(6)?, n(8).unwrap_or(0))
}

/// Ce que le vérificateur a constaté pendant la dernière négociation.
#[derive(Debug, Default, Clone)]
pub struct Constat {
    /// Empreinte du dernier certificat reçu.
    pub recue: Option<String>,
    /// Raison du dernier refus (message prêt pour l'utilisateur).
    pub refus: Option<String>,
    /// Certificat épinglé expiré (avertissement).
    pub expire: bool,
}

enum Mode {
    Systeme(Arc<dyn ServerCertVerifier>),
    Epingle([u8; 32]),
}

/// Vérificateur de SyncRust : système ou épinglage, avec constat.
struct Verificateur {
    mode: Mode,
    fournisseur: Arc<rustls::crypto::CryptoProvider>,
    constat: Mutex<Constat>,
}

impl std::fmt::Debug for Verificateur {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.mode {
            Mode::Systeme(_) => "Verificateur(systeme)",
            Mode::Epingle(_) => "Verificateur(epingle)",
        })
    }
}

impl Verificateur {
    fn noter(&self, f: impl FnOnce(&mut Constat)) {
        let mut c = self.constat.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut c);
    }
}

impl ServerCertVerifier for Verificateur {
    fn verify_server_cert(
        &self,
        fin: &CertificateDer<'_>,
        intermediaires: &[CertificateDer<'_>],
        nom: &ServerName<'_>,
        ocsp: &[u8],
        maintenant: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let recue = empreinte_hex(fin.as_ref());
        self.noter(|c| {
            c.recue = Some(recue.clone());
            c.refus = None;
            c.expire = false;
        });
        match &self.mode {
            Mode::Epingle(attendue) => {
                if Sha256::digest(fin.as_ref()).as_slice() == attendue.as_slice() {
                    let expire =
                        fin_validite(fin.as_ref()).is_some_and(|t| t < maintenant.as_secs() as i64);
                    self.noter(|c| c.expire = expire);
                    Ok(ServerCertVerified::assertion())
                } else {
                    let attendue: String = attendue.iter().map(|o| format!("{o:02x}")).collect();
                    let msg = format!(
                        "empreinte du certificat différente de celle épinglée (attendue : \
                         {attendue}, reçue : {recue}) : connexion refusée"
                    );
                    self.noter(|c| c.refus = Some(msg.clone()));
                    Err(rustls::Error::General(msg))
                }
            }
            Mode::Systeme(interne) => interne
                .verify_server_cert(fin, intermediaires, nom, ocsp, maintenant)
                .inspect_err(|e| {
                    let msg = format!(
                        "certificat non approuvé par le système ({e}) ; pour un certificat \
                         auto-signé, épinglez son empreinte : empreinte_certificat = \
                         \"{recue}\" (après l'avoir vérifiée sur le serveur)"
                    );
                    self.noter(|c| c.refus = Some(msg));
                }),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        match &self.mode {
            Mode::Systeme(i) => i.verify_tls12_signature(message, cert, dss),
            Mode::Epingle(_) => rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.fournisseur.signature_verification_algorithms,
            ),
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        match &self.mode {
            Mode::Systeme(i) => i.verify_tls13_signature(message, cert, dss),
            Mode::Epingle(_) => rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.fournisseur.signature_verification_algorithms,
            ),
        }
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        match &self.mode {
            Mode::Systeme(i) => i.supported_verify_schemes(),
            Mode::Epingle(_) => self
                .fournisseur
                .signature_verification_algorithms
                .supported_schemes(),
        }
    }
}

/// Configuration cliente rustls (contrôle et données : même configuration,
/// donc reprise de session TLS sur le canal de données) et son constat.
#[derive(Clone)]
pub struct ConfigTls {
    pub config: Arc<ClientConfig>,
    verificateur: Arc<Verificateur>,
}

impl std::fmt::Debug for ConfigTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigTls")
            .field("verificateur", &self.verificateur)
            .finish()
    }
}

impl ConfigTls {
    /// Configuration selon `empreinte_certificat` (vide : système).
    pub fn nouvelle(empreinte_certificat: &str) -> Result<ConfigTls, String> {
        let fournisseur = fournisseur_crypto();
        let mode = if empreinte_certificat.trim().is_empty() {
            let v = rustls_platform_verifier::Verifier::new(fournisseur.clone())
                .map_err(|e| format!("magasin de certificats du système indisponible : {e}"))?;
            Mode::Systeme(Arc::new(v))
        } else {
            Mode::Epingle(analyser_empreinte(empreinte_certificat)?)
        };
        Self::construire(mode, fournisseur)
    }

    /// Validation « normale » avec des racines supplémentaires : réservé aux
    /// tests (aucune API publique pour ajouter des racines).
    #[cfg(test)]
    pub(crate) fn avec_racines(racines: Vec<CertificateDer<'static>>) -> Result<ConfigTls, String> {
        let fournisseur = fournisseur_crypto();
        let v =
            rustls_platform_verifier::Verifier::new_with_extra_roots(racines, fournisseur.clone())
                .map_err(|e| e.to_string())?;
        Self::construire(Mode::Systeme(Arc::new(v)), fournisseur)
    }

    fn construire(
        mode: Mode,
        fournisseur: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<ConfigTls, String> {
        let verificateur = Arc::new(Verificateur {
            mode,
            fournisseur: fournisseur.clone(),
            constat: Mutex::new(Constat::default()),
        });
        let config = ClientConfig::builder_with_provider(fournisseur)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|e| format!("configuration TLS : {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(verificateur.clone())
            .with_no_client_auth();
        Ok(ConfigTls {
            config: Arc::new(config),
            verificateur,
        })
    }

    /// Constat de la dernière négociation.
    pub fn constat(&self) -> Constat {
        self.verificateur
            .constat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AC: &[u8] = include_bytes!("../tests/donnees/ac_test.der");
    const FEUILLE: &[u8] = include_bytes!("../tests/donnees/feuille_test.der");

    fn maintenant() -> UnixTime {
        UnixTime::since_unix_epoch(std::time::Duration::from_secs(
            civil_vers_unix(2027, 6, 1, 0, 0, 0).unwrap() as u64,
        ))
    }

    fn verifier(
        c: &ConfigTls,
        nom: &str,
        t: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let nom = ServerName::try_from(nom.to_string()).unwrap();
        c.verificateur.verify_server_cert(
            &CertificateDer::from(FEUILLE.to_vec()),
            &[],
            &nom,
            &[],
            t,
        )
    }

    #[test]
    fn le_fournisseur_ring_permet_tls12_et_tls13() {
        let f = fournisseur_crypto();
        assert!(!f.cipher_suites.is_empty() && !f.kx_groups.is_empty());
        let config = rustls::ClientConfig::builder_with_provider(f)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12]);
        assert!(config.is_ok());
    }

    #[test]
    fn empreintes() {
        let h = empreinte_hex(FEUILLE);
        assert_eq!(h.len(), 64);
        let avec_deux_points: String = h
            .to_uppercase()
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(
            analyser_empreinte(&avec_deux_points).unwrap(),
            analyser_empreinte(&h).unwrap()
        );
        assert!(analyser_empreinte("abcd").is_err());
        assert!(analyser_empreinte(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn fin_de_validite_lue_dans_le_certificat() {
        // Feuille : GeneralizedTime (2126) ; AC : idem. Bornes cohérentes.
        let t = fin_validite(FEUILLE).unwrap();
        assert!(t > civil_vers_unix(2120, 1, 1, 0, 0, 0).unwrap(), "{t}");
        assert!(fin_validite(AC).is_some());
        assert_eq!(fin_validite(b"\x30\x00"), None);
    }

    #[test]
    fn validation_normale_par_une_ac_de_test() {
        let c = ConfigTls::avec_racines(vec![CertificateDer::from(AC.to_vec())]).unwrap();
        verifier(&c, "localhost", maintenant()).unwrap();
        verifier(&c, "127.0.0.1", maintenant()).unwrap();
        // Mauvais nom d'hôte : refusé, avec l'empreinte reçue dans le constat.
        assert!(verifier(&c, "autre.example", maintenant()).is_err());
        let constat = c.constat();
        assert_eq!(
            constat.recue.as_deref(),
            Some(empreinte_hex(FEUILLE).as_str())
        );
        let refus = constat.refus.unwrap();
        assert!(refus.contains("non approuvé") && refus.contains(&empreinte_hex(FEUILLE)));
    }

    #[test]
    fn epinglage() {
        let bonne = ConfigTls::nouvelle(&empreinte_hex(FEUILLE)).unwrap();
        // Le nom d'hôte n'est pas vérifié.
        verifier(&bonne, "nimporte.quoi", maintenant()).unwrap();
        assert!(!bonne.constat().expire);
        // Expiré (date future) : accepté, signalé.
        let tard = UnixTime::since_unix_epoch(std::time::Duration::from_secs(
            civil_vers_unix(2200, 1, 1, 0, 0, 0).unwrap() as u64,
        ));
        verifier(&bonne, "localhost", tard).unwrap();
        assert!(bonne.constat().expire);
        let fausse = ConfigTls::nouvelle(&"ab".repeat(32)).unwrap();
        assert!(verifier(&fausse, "localhost", maintenant()).is_err());
        assert!(fausse.constat().refus.unwrap().contains("différente"));
    }
}
