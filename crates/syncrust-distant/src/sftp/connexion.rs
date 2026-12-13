//! Connexion SSH et session SFTP derrière une API synchrone.
//!
//! - Un runtime tokio `current_thread` par connexion : chaque opération est
//!   un `block_on`. Un appel depuis un contexte tokio est refusé avec une
//!   erreur claire (le moteur doit être appelé hors de tout runtime, par
//!   exemple dans `spawn_blocking`), jamais une panique.
//! - Clé d'hôte contrôlée dans `check_server_key`, AVANT toute
//!   authentification : décision [`decider_cle_hote`] à la première connexion,
//!   comparaison exacte avec la clé acceptée lors des reconnexions.
//! - Authentification par clé (phrase éventuelle) puis, si le serveur le
//!   demande (succès partiel) ou si un mot de passe est donné, par mot de passe.
//! - Délai des requêtes SFTP : `delai_operation_s` (`set_timeout`). Après une
//!   coupure, russh-sftp ne fait pas échouer les requêtes en attente avant ce
//!   délai : [`attendre`] surveille aussi la fermeture de la session SSH.

use russh::client::{self, Handle};
use russh::keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{MethodKind, Preferred};
use russh_sftp::client::error::Error as ErreurSftp;
use russh_sftp::client::RawSftpSession;
use std::borrow::Cow;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_core::distant::hotes_connus::{decider_cle_hote, DecisionCle, HoteConnu};
use syncrust_core::distant::CibleDistante;
use syncrust_core::PremierContact;
use zeroize::Zeroizing;

/// Extension SFTP du renommage écrasant atomique.
pub(crate) const POSIX_RENAME: &str = "posix-rename@openssh.com";

/// Réglages d'une connexion, gardés pour les reconnexions.
pub(crate) struct Parametres {
    pub cible: CibleDistante,
    pub utilisateur: String,
    pub mot_de_passe: Zeroizing<String>,
    pub phrase: Zeroizing<String>,
    pub cle: Option<Arc<PrivateKey>>,
    pub delai_connexion: Duration,
    pub delai_operation_s: u64,
    pub essais: u32,
    pub pause: Duration,
}

impl Parametres {
    /// Masque le mot de passe et la phrase de passe dans un message.
    pub fn masquer(&self, texte: &str) -> String {
        crate::masque::masquer(texte, &[self.mot_de_passe.as_str(), self.phrase.as_str()])
    }
}

/// Ce que le contrôle de la clé d'hôte doit appliquer.
#[derive(Clone)]
pub(crate) enum Attente {
    /// Première connexion : décision du §6.1.
    Decision {
        connue: Option<HoteConnu>,
        imposee: Option<String>,
        premier_contact: PremierContact,
        sans_ecriture: bool,
    },
    /// Reconnexion : la clé doit être exactement celle déjà acceptée.
    Exacte(HoteConnu),
    /// Lecture de la clé seulement : la connexion est refusée après la
    /// réception de la clé (aucune authentification).
    Lecture,
}

/// Clé reçue et décision prise.
#[derive(Clone)]
pub(crate) struct Constat {
    pub recue: HoteConnu,
    pub decision: DecisionCle,
}

pub(crate) struct Verificateur {
    hote: String,
    attente: Attente,
    constat: Arc<Mutex<Option<Constat>>>,
}

impl client::Handler for Verificateur {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        cle: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (recue, decision) = match cle {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let blob = key.to_bytes().unwrap_or_default();
                let recue = HoteConnu::depuis_cle(
                    &self.hote,
                    key.algorithm().as_str(),
                    &blob,
                    &date_du_jour(),
                );
                let decision = match &self.attente {
                    Attente::Decision {
                        connue,
                        imposee,
                        premier_contact,
                        sans_ecriture,
                    } => decider_cle_hote(
                        &recue,
                        connue.as_ref(),
                        imposee.as_deref(),
                        *premier_contact,
                        *sans_ecriture,
                    ),
                    Attente::Exacte(c) if c.meme_cle(&recue) => DecisionCle::Accepter,
                    Attente::Exacte(c) => DecisionCle::Refuser(format!(
                        "LA CLÉ D'HÔTE DE {} A CHANGÉ pendant l'exécution (acceptée : {} {}, \
                         reçue : {} {})",
                        self.hote, c.algorithme, c.empreinte, recue.algorithme, recue.empreinte
                    )),
                    Attente::Lecture => DecisionCle::Refuser(String::new()),
                };
                (recue, decision)
            }
            PublicKeyOrCertificate::Certificate(_) => (
                HoteConnu::depuis_cle(&self.hote, "certificat", &[], ""),
                DecisionCle::Refuser(format!(
                    "{} présente un certificat d'hôte : non pris en charge",
                    self.hote
                )),
            ),
        };
        let accepte = !matches!(decision, DecisionCle::Refuser(_));
        *self.constat.lock().unwrap_or_else(|e| e.into_inner()) = Some(Constat { recue, decision });
        Ok(accepte)
    }
}

/// Date du jour (UTC), `AAAA-MM-JJ`.
pub(crate) fn date_du_jour() -> String {
    let jours = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    // Algorithme « civil from days » (H. Hinnant).
    let z = jours + 719_468;
    let ere = z.div_euclid(146_097);
    let doe = z - ere * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let jour = doy - (153 * mp + 2) / 5 + 1;
    let mois = if mp < 10 { mp + 3 } else { mp - 9 };
    let annee = yoe + ere * 400 + i64::from(mois <= 2);
    format!("{annee:04}-{mois:02}-{jour:02}")
}

/// Algorithmes de clé d'hôte, celui déjà connu en tête (pas de fausse alerte
/// avec un serveur qui offre plusieurs clés).
pub(crate) fn ordre_algorithmes(connu: Option<&str>) -> Vec<Algorithm> {
    let famille = |a: &Algorithm| match a {
        Algorithm::Rsa { .. } => "ssh-rsa".to_string(),
        autre => autre.as_str().to_string(),
    };
    let mut tous: Vec<Algorithm> = Preferred::DEFAULT.key.to_vec();
    if let Some(c) = connu {
        let c = if c.starts_with("rsa-sha2") {
            "ssh-rsa"
        } else {
            c
        };
        tous.sort_by_key(|a| famille(a) != c);
    }
    tous
}

/// Échec d'une connexion.
#[derive(Debug)]
pub(crate) enum Echec {
    /// Clé d'hôte refusée (aucune authentification envoyée).
    Cle(String),
    /// Identifiants refusés.
    Authentification(String),
    /// Réseau, délai, négociation : une nouvelle tentative peut réussir.
    Reseau(String),
}

impl Echec {
    pub fn message(&self) -> &str {
        match self {
            Echec::Cle(m) | Echec::Authentification(m) | Echec::Reseau(m) => m,
        }
    }
}

/// Connexion établie et authentifiée, avec sa session SFTP.
pub(crate) struct Connexion {
    pub rt: tokio::runtime::Runtime,
    pub ssh: Handle<Verificateur>,
    pub sftp: Arc<RawSftpSession>,
    /// Le serveur annonce `posix-rename@openssh.com`.
    pub posix_rename: bool,
}

impl Connexion {
    /// Exécute `f` (requête SFTP) et attend sa réponse, en surveillant la
    /// fermeture de la session.
    pub fn executer<T, F, Fut>(&self, f: F) -> Result<T, ErreurSftp>
    where
        F: FnOnce(Arc<RawSftpSession>) -> Fut,
        Fut: Future<Output = Result<T, ErreurSftp>>,
    {
        let fut = f(self.sftp.clone());
        self.rt.block_on(attendre(&self.ssh, fut))
    }
}

impl Drop for Connexion {
    fn drop(&mut self) {
        let _ = self.sftp.close_session();
        let ssh = &self.ssh;
        let _ = self.rt.block_on(async {
            tokio::time::timeout(
                Duration::from_millis(500),
                ssh.disconnect(russh::Disconnect::ByApplication, "", "fr"),
            )
            .await
        });
    }
}

/// Attend `fut` ; échoue dès que la session SSH est fermée (coupure), sans
/// attendre le délai des requêtes.
pub(crate) async fn attendre<T, Fut>(ssh: &Handle<Verificateur>, fut: Fut) -> Result<T, ErreurSftp>
where
    Fut: Future<Output = Result<T, ErreurSftp>>,
{
    let mut fut = std::pin::pin!(fut);
    loop {
        match tokio::time::timeout(Duration::from_millis(200), &mut fut).await {
            Ok(r) => return r,
            Err(_) if ssh.is_closed() => {
                return Err(ErreurSftp::UnexpectedBehavior(
                    "session SSH fermée".to_string(),
                ))
            }
            Err(_) => {}
        }
    }
}

/// Erreur de connexion (et non réponse du serveur) : une reconnexion peut aider.
pub(crate) fn est_coupure(e: &ErreurSftp) -> bool {
    !matches!(e, ErreurSftp::Status(_) | ErreurSftp::Limited(_))
}

/// Refuse un appel depuis un runtime tokio (le `block_on` paniquerait).
pub(crate) fn verifier_hors_tokio() -> Result<(), String> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(
            "le client SFTP est synchrone : il ne peut pas être appelé depuis un \
                    contexte tokio (appeler le moteur dans `spawn_blocking`)"
                .to_string(),
        );
    }
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime, Echec> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Echec::Reseau(format!("démarrage du client SFTP impossible : {e}")))
}

fn config(ordre: Vec<Algorithm>) -> Arc<client::Config> {
    Arc::new(client::Config {
        preferred: Preferred {
            key: Cow::Owned(ordre),
            ..Preferred::DEFAULT
        },
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    })
}

/// Établit une connexion complète. Renvoie aussi la clé reçue et la décision.
pub(crate) fn etablir(
    p: &Parametres,
    attente: Attente,
    ordre: Vec<Algorithm>,
) -> Result<(Connexion, Constat), Echec> {
    let rt = runtime()?;
    let constat = Arc::new(Mutex::new(None));
    let verif = Verificateur {
        hote: p.cible.cle_hote(),
        attente,
        constat: constat.clone(),
    };
    let lire_constat = || constat.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let desc = p.cible.description();
    let adresse = (p.cible.hote.clone(), p.cible.port);
    let resultat = rt.block_on(async {
        let etape = async {
            let mut ssh = client::connect(config(ordre), adresse, verif)
                .await
                .map_err(|e| Echec::Reseau(format!("connexion à {desc} impossible : {e}")))?;
            authentifier(&mut ssh, p).await?;
            let canal = ssh
                .channel_open_session()
                .await
                .map_err(|e| Echec::Reseau(format!("ouverture du canal SFTP : {e}")))?;
            canal
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| Echec::Reseau(format!("sous-système SFTP refusé : {e}")))?;
            let sftp = RawSftpSession::new(canal.into_stream());
            sftp.set_timeout(p.delai_operation_s.max(1));
            let version = attendre(&ssh, sftp.init())
                .await
                .map_err(|e| Echec::Reseau(format!("initialisation SFTP : {e}")))?;
            let posix_rename = version.extensions.contains_key(POSIX_RENAME);
            Ok::<_, Echec>((ssh, Arc::new(sftp), posix_rename))
        };
        match tokio::time::timeout(p.delai_connexion, etape).await {
            Ok(r) => r,
            Err(_) => Err(Echec::Reseau(format!(
                "connexion à {desc} : délai de {} s dépassé",
                p.delai_connexion.as_secs()
            ))),
        }
    });
    let constat_final = lire_constat();
    match (resultat, constat_final) {
        (Ok((ssh, sftp, posix_rename)), Some(c)) => Ok((
            Connexion {
                rt,
                ssh,
                sftp,
                posix_rename,
            },
            c,
        )),
        (Ok(_), None) => Err(Echec::Cle(format!(
            "{desc} : clé d'hôte non contrôlée (connexion refusée)"
        ))),
        (
            Err(_),
            Some(Constat {
                decision: DecisionCle::Refuser(m),
                ..
            }),
        ) => Err(Echec::Cle(m)),
        (Err(Echec::Reseau(m)), _) => Err(Echec::Reseau(p.masquer(&m))),
        (Err(Echec::Authentification(m)), _) => Err(Echec::Authentification(p.masquer(&m))),
        (Err(Echec::Cle(m)), _) => Err(Echec::Cle(p.masquer(&m))),
    }
}

/// Lit la clé d'hôte d'un serveur sans s'authentifier (`syncrust hote verifier`).
/// `connu` : algorithme de la clé déjà mémorisée, demandé en tête (sinon un
/// serveur qui offre plusieurs clés en donnerait une autre, signalée à tort
/// comme changée).
pub(crate) fn lire_cle(
    cible: &CibleDistante,
    delai: Duration,
    connu: Option<&str>,
) -> Result<HoteConnu, String> {
    verifier_hors_tokio()?;
    let rt = runtime().map_err(|e| e.message().to_string())?;
    let constat = Arc::new(Mutex::new(None));
    let verif = Verificateur {
        hote: cible.cle_hote(),
        attente: Attente::Lecture,
        constat: constat.clone(),
    };
    let adresse = (cible.hote.clone(), cible.port);
    let _ = rt.block_on(async {
        tokio::time::timeout(
            delai,
            client::connect(config(ordre_algorithmes(connu)), adresse, verif),
        )
        .await
    });
    let c = constat.lock().unwrap_or_else(|e| e.into_inner()).clone();
    c.map(|c| c.recue)
        .ok_or_else(|| format!("{} : clé d'hôte non reçue", cible.description()))
}

async fn authentifier(ssh: &mut Handle<Verificateur>, p: &Parametres) -> Result<(), Echec> {
    let refus = || {
        Echec::Authentification(format!(
            "authentification refusée par {} pour l'utilisateur « {} »",
            p.cible.description(),
            p.utilisateur
        ))
    };
    let reseau = |e: russh::Error| Echec::Reseau(format!("authentification : {e}"));
    let mut mot_de_passe_permis = !p.mot_de_passe.is_empty();
    if let Some(cle) = &p.cle {
        let hachage = if cle.algorithm().is_rsa() {
            ssh.best_supported_rsa_hash().await.ok().flatten().flatten()
        } else {
            None
        };
        let r = ssh
            .authenticate_publickey(
                p.utilisateur.clone(),
                PrivateKeyWithHashAlg::new(cle.clone(), hachage),
            )
            .await
            .map_err(reseau)?;
        match r {
            client::AuthResult::Success => return Ok(()),
            client::AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => {
                let propose = remaining_methods.contains(&MethodKind::Password);
                mot_de_passe_permis = mot_de_passe_permis && (propose || partial_success);
            }
        }
    }
    if !mot_de_passe_permis && p.cle.is_some() {
        return Err(refus());
    }
    let r = ssh
        .authenticate_password(p.utilisateur.clone(), p.mot_de_passe.as_str())
        .await
        .map_err(reseau)?;
    if r.success() {
        Ok(())
    } else {
        Err(refus())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordre_des_algorithmes_connu_en_tete() {
        let o = ordre_algorithmes(Some("ssh-rsa"));
        assert!(matches!(o[0], Algorithm::Rsa { .. }));
        let o = ordre_algorithmes(Some("ecdsa-sha2-nistp256"));
        assert_eq!(o[0].as_str(), "ecdsa-sha2-nistp256");
        let o = ordre_algorithmes(None);
        assert_eq!(o[0], Algorithm::Ed25519);
        assert_eq!(o.len(), Preferred::DEFAULT.key.len());
    }

    #[test]
    fn date_au_bon_format() {
        let d = date_du_jour();
        assert_eq!(d.len(), 10);
        assert!(d.starts_with("20"));
    }

    #[test]
    fn appel_depuis_tokio_refuse() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let r = rt.block_on(async { verifier_hors_tokio() });
        assert!(r.unwrap_err().contains("spawn_blocking"));
        assert!(verifier_hors_tokio().is_ok());
    }
}
