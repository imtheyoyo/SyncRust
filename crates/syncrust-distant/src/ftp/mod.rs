//! Client FTP et FTPS (lot C, `docs/PLAN_v0.4.md` §3 à §6 et §15).
//!
//! - **Connexion** : `ftp://` en clair (ligne d'information au journal :
//!   identifiants en clair), `ftpes://` TLS explicite (`AUTH TLS`, `PBSZ 0`,
//!   `PROT P`), `ftps://` TLS implicite (`PBSZ 0`, `PROT P` aussi demandés).
//!   Un échec de la négociation TLS ou un refus de `PROT P` est une erreur :
//!   **jamais de repli en clair**. Certificat : [`crate::tls`].
//! - **Modes** : passif (`EPSV` si annoncé, sinon `PASV`, adresse du serveur
//!   de contrôle imposée), ou actif (`PORT`/`EPRT`, port choisi par le système).
//! - **Listes** : `MLSD` si `FEAT` annonce `MLST` (ou si demandé), sinon `LIST`
//!   (date à la minute : `date_approx`), complété par `MDTM` par fichier.
//!   `decalage_dates_s` corrige un serveur en heure locale (lecture et pose).
//! - **Noms** : traduits pour Windows ([`noms`]), désactivable.
//! - **Dates** : chaîne `MFMT`, `SITE UTIME`, `MDTM` en écriture ; contrôle par
//!   relecture `MDTM` à la première pose de l'exécution. `Capacites::dates_exactes`
//!   (décision de l'Orchestrateur) est vrai dès l'ouverture si `FEAT` annonce
//!   `MFMT` et que les dates se lisent à la seconde (`MLSD`, ou `MDTM`), sauf
//!   `pose_date = aucune` ; il devient vrai aussi quand une autre méthode
//!   (`SITE UTIME`, `MDTM`) est confirmée par la relecture. Il passe à faux
//!   pour le reste de la connexion dès qu'une pose échoue ou que la relecture
//!   diffère (avertissement) : la table des dates du moteur prend le relais.
//! - **Écriture atomique** (§5.1) : `<nom>.syncrust.tmp`, contrôle de taille,
//!   date, version ou mise de côté `<nom>.ancien.syncrust.tmp`, renommage.
//!   FTP ne garantit pas de renommage écrasant atomique : mise de côté
//!   systématique.
//! - **Reprise** : `APPE` à la position confirmée par `SIZE` (envoi), `REST` +
//!   `RETR` (téléchargement) ; reconnexion transparente (`essais`, `pause_s`) ;
//!   `NOOP` avant une opération après une longue inactivité. Après tous les
//!   essais de reconnexion : erreur **fatale** (« connexion perdue avec … :
//!   exécution interrompue »).
//! - **Secrets** : toute réponse ou erreur passe par [`crate::masque::masquer`].

mod emplacement;
pub mod liste;
pub mod noms;

pub use emplacement::EmplacementFtp;

use crate::masque::masquer;
use crate::tls::ConfigTls;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, RustlsConnector, RustlsFtpStream, Status};
use syncrust_core::distant::{CibleDistante, ContexteDistant, Ouverture};
use syncrust_core::{Encodage, Erreur, Journal, ModeFtp, OptionsDistant, Protocole, Result};
use zeroize::Zeroizing;

/// Flux de contrôle (le même type en clair et en TLS : sans `into_secure`, la
/// connexion reste en clair).
pub(crate) type Flux = RustlsFtpStream;

/// Encodage Latin-1 des noms (option `encodage = "latin1"`).
#[derive(Debug)]
struct Latin1;

impl suppaftp::Encoding for Latin1 {
    fn decode(&self, octets: &[u8]) -> String {
        octets.iter().map(|o| char::from(*o)).collect()
    }

    fn encode(&self, texte: &str) -> std::io::Result<Vec<u8>> {
        texte
            .chars()
            .map(|c| {
                u8::try_from(u32::from(c)).map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "nom non représentable en Latin-1",
                    )
                })
            })
            .collect()
    }
}

/// Ce que le serveur annonce par `FEAT`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Fonctions {
    pub mlsd: bool,
    pub mfmt: bool,
    pub utf8: bool,
    pub epsv: bool,
    pub mdtm: bool,
}

/// Paramètres de connexion (secrets compris : jamais affichés).
pub(crate) struct Parametres {
    pub cible: CibleDistante,
    pub options: OptionsDistant,
    pub utilisateur: String,
    pub mot_de_passe: Zeroizing<String>,
    pub tls: Option<ConfigTls>,
}

impl std::fmt::Debug for Parametres {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parametres")
            .field("cible", &self.cible.description())
            .field("utilisateur", &self.utilisateur)
            .field("mot_de_passe", &"***")
            .finish()
    }
}

impl Parametres {
    /// Masque le mot de passe dans un texte venant du client ou du serveur.
    pub fn masquer(&self, texte: &str) -> String {
        masquer(texte, &[self.mot_de_passe.as_str()])
    }

    fn delai_connexion(&self) -> Duration {
        Duration::from_secs(u64::from(self.options.delai_connexion_s.max(1)))
    }

    fn delai_operation(&self) -> Duration {
        Duration::from_secs(u64::from(self.options.delai_operation_s.max(1)))
    }
}

/// Erreur de connexion : `fatale_auth` vrai pour un refus d'authentification
/// ou de certificat (inutile de réessayer).
#[derive(Debug)]
pub(crate) struct EchecConnexion {
    pub message: String,
    pub definitif: bool,
}

/// Erreur de bibliothèque qui signale une connexion perdue (et non un refus
/// du serveur sur un élément).
pub(crate) fn est_coupure(e: &FtpError) -> bool {
    match e {
        FtpError::ConnectionError(_)
        | FtpError::SecureError(_)
        | FtpError::BadResponse
        | FtpError::DataConnectionAlreadyOpen => true,
        FtpError::UnexpectedResponse(r) => matches!(r.status.code(), 421 | 426),
        _ => false,
    }
}

/// Code de réponse d'une erreur de refus du serveur.
pub(crate) fn code(e: &FtpError) -> Option<u32> {
    match e {
        FtpError::UnexpectedResponse(r) => Some(r.status.code()),
        _ => None,
    }
}

/// Ouvre la connexion de contrôle, négocie TLS, s'authentifie et prépare la
/// session. Renvoie le flux, les fonctions du serveur et le dossier courant
/// après connexion (`PWD`).
pub(crate) fn connecter(
    p: &Parametres,
) -> std::result::Result<(Flux, Fonctions, String), EchecConnexion> {
    let desc = p.cible.description();
    let reseau = |e: String| EchecConnexion {
        message: p.masquer(&e),
        definitif: false,
    };
    let adresses: Vec<_> = (p.cible.hote.as_str(), p.cible.port)
        .to_socket_addrs()
        .map_err(|e| reseau(format!("{desc} : adresse introuvable ({e})")))?
        .collect();
    let mut derniere = None;
    let mut tcp = None;
    for a in &adresses {
        match TcpStream::connect_timeout(a, p.delai_connexion()) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => derniere = Some(e),
        }
    }
    let tcp = tcp.ok_or_else(|| {
        reseau(format!(
            "{desc} : connexion impossible ({})",
            derniere
                .map(|e| e.to_string())
                .unwrap_or_else(|| "aucune adresse".into())
        ))
    })?;
    let _ = tcp.set_read_timeout(Some(p.delai_connexion()));
    let _ = tcp.set_write_timeout(Some(p.delai_connexion()));
    let _ = tcp.set_nodelay(true);

    // Échec de la négociation TLS : message du vérificateur s'il a refusé le
    // certificat (définitif), sinon erreur réseau.
    let tls_echec = |e: FtpError| -> EchecConnexion {
        match p.tls.as_ref().and_then(|t| t.constat().refus) {
            Some(refus) => EchecConnexion {
                message: format!("{desc} : {refus}"),
                definitif: true,
            },
            None => EchecConnexion {
                message: p.masquer(&format!("{desc} : négociation TLS impossible ({e})")),
                definitif: !est_coupure(&e),
            },
        }
    };
    let domaine = p.cible.hote.clone();
    let mut flux = match (p.cible.protocole, &p.tls) {
        (Protocole::FtpsImplicite, Some(t)) => {
            let mut f = Flux::connect_secure_implicit_with_stream(
                tcp,
                RustlsConnector::from(t.config.clone()),
                &domaine,
            )
            .map_err(tls_echec)?;
            for commande in ["PBSZ 0", "PROT P"] {
                f.custom_command(commande, &[Status::CommandOk])
                    .map_err(|e| EchecConnexion {
                        message: p.masquer(&format!(
                            "{desc} : « {commande} » refusé ({e}) : jamais de transfert en clair"
                        )),
                        definitif: true,
                    })?;
            }
            f
        }
        (Protocole::FtpsExplicite, Some(t)) => Flux::connect_with_stream(tcp)
            .map_err(|e| reseau(format!("{desc} : {e}")))?
            .into_secure(RustlsConnector::from(t.config.clone()), &domaine)
            .map_err(tls_echec)?,
        (Protocole::Ftp, _) => {
            Flux::connect_with_stream(tcp).map_err(|e| reseau(format!("{desc} : {e}")))?
        }
        _ => {
            return Err(EchecConnexion {
                message: format!("{desc} : protocole non pris en charge par le client FTP"),
                definitif: true,
            })
        }
    };

    if p.options.mode_ftp == ModeFtp::Actif {
        flux = flux.active_mode(p.delai_connexion());
    } else {
        let (dc, op) = (p.delai_connexion(), p.delai_operation());
        flux = flux.passive_stream_builder(move |adresse| {
            let s = TcpStream::connect_timeout(&adresse, dc).map_err(FtpError::ConnectionError)?;
            let _ = s.set_read_timeout(Some(op));
            let _ = s.set_write_timeout(Some(op));
            let _ = s.set_nodelay(true);
            Ok(s)
        });
        // L'adresse annoncée par PASV est ignorée au profit de celle du
        // serveur de contrôle (NAT, et pas de « rebond » vers un tiers).
        flux.set_passive_nat_workaround(true);
    }

    flux.login(p.utilisateur.as_str(), p.mot_de_passe.as_str())
        .map_err(|e| match code(&e) {
            Some(c) if (500..600).contains(&c) || c == 430 => EchecConnexion {
                message: format!(
                    "{desc} : authentification refusée pour l'utilisateur « {} » ({})",
                    p.utilisateur,
                    p.masquer(&e.to_string())
                ),
                definitif: true,
            },
            _ => match p.tls.as_ref().and_then(|t| t.constat().refus) {
                Some(_) => tls_echec(e),
                None => reseau(format!(
                    "{desc} : connexion perdue pendant l'authentification ({e})"
                )),
            },
        })?;
    {
        let s = flux.get_ref();
        let _ = s.set_read_timeout(Some(p.delai_operation()));
        let _ = s.set_write_timeout(Some(p.delai_operation()));
    }

    let mut fonctions = Fonctions::default();
    match flux.feat() {
        Ok(f) => {
            for cle in f.keys() {
                match cle.to_ascii_uppercase().as_str() {
                    "MLST" => fonctions.mlsd = true,
                    "MFMT" => fonctions.mfmt = true,
                    "UTF8" => fonctions.utf8 = true,
                    "EPSV" => fonctions.epsv = true,
                    "MDTM" => fonctions.mdtm = true,
                    _ => {}
                }
            }
        }
        Err(e) if est_coupure(&e) => {
            return Err(reseau(format!("{desc} : connexion perdue ({e})")));
        }
        Err(_) => {}
    }
    match p.options.encodage {
        Encodage::Latin1 => flux.set_encoding(Latin1),
        Encodage::Utf8 | Encodage::Auto => {
            if fonctions.utf8 || p.options.encodage == Encodage::Utf8 {
                // Refus sans conséquence : le serveur reste dans son encodage.
                let _ = flux.custom_command(
                    "OPTS UTF8 ON",
                    &[Status::CommandOk, Status::CommandNotImplemented],
                );
            }
        }
    }
    flux.transfer_type(FileType::Binary)
        .map_err(|e| reseau(format!("{desc} : TYPE I refusé ({e})")))?;
    if p.options.mode_ftp == ModeFtp::Passif {
        flux.set_mode(if fonctions.epsv {
            Mode::ExtendedPassive
        } else {
            Mode::Passive
        });
    }
    let courant = if p.cible.chemin.starts_with('~') {
        flux.pwd()
            .map_err(|e| reseau(format!("{desc} : PWD impossible ({e})")))?
    } else {
        String::new()
    };
    Ok((flux, fonctions, courant))
}

/// Point d'entrée de la fabrique : connexion, authentification, emplacement.
pub fn ouvrir(
    cible: &CibleDistante,
    options: &OptionsDistant,
    ctx: &ContexteDistant,
    journal: &mut Journal,
) -> Result<Ouverture> {
    let desc = cible.description();
    let (utilisateur, mot_de_passe) = if options.identifiant.trim().is_empty() {
        (
            "anonymous".to_string(),
            Zeroizing::new("anonymous@".to_string()),
        )
    } else {
        let coffre = ctx.coffre.ok_or_else(|| {
            Erreur::Distant(format!(
                "{desc} : le secret « {} » est cité, mais aucun coffre n'est disponible",
                options.identifiant
            ))
        })?;
        let s = coffre.lire(&options.identifiant)?;
        (
            s.utilisateur().to_string(),
            Zeroizing::new(s.mot_de_passe().to_string()),
        )
    };
    let tls = if cible.protocole.est_tls() {
        Some(
            ConfigTls::nouvelle(&options.empreinte_certificat)
                .map_err(|e| Erreur::Distant(format!("{desc} : {e}")))?,
        )
    } else {
        None
    };
    journal.info(&format!("Connexion {desc} (utilisateur {utilisateur})"));
    if cible.protocole == Protocole::Ftp {
        journal.info(&format!(
            "FTP non chiffré ({desc}) : identifiants envoyés en clair, données non chiffrées"
        ));
    }
    let p = Parametres {
        cible: cible.clone(),
        options: options.clone(),
        utilisateur,
        mot_de_passe,
        tls,
    };
    let mut avertissements = Vec::new();
    let e = EmplacementFtp::ouvrir(p, ctx.sans_ecriture()).map_err(Erreur::Distant)?;
    if let Some(t) = e.tls() {
        if t.constat().expire {
            let m =
                format!("{desc} : le certificat épinglé est expiré (accepté par son empreinte)");
            journal.avertissement(&m);
            avertissements.push(m);
        }
    }
    Ok(Ouverture {
        emplacement: Box::new(e),
        avertissements,
        cle_hote_memorisee: false,
    })
}
