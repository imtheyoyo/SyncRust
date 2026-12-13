//! Serveurs FTP, FTPS (explicite et implicite) et SFTP de test de SyncRust
//! (lot E, `docs/PLAN_v0.4.md` §7).
//!
//! - écoute sur `127.0.0.1` UNIQUEMENT (adresse codée en dur, sans option) ;
//! - racines confinées (`<racine>/serveurs_test/ftp/` et `…/sftp/`), `..` et
//!   antislash refusés, liens jamais suivis, aucun lien créé ;
//! - comptes générés (mots de passe aléatoires de 24 caractères, jamais
//!   journalisés), clé d'hôte, certificat et clés clientes persistants ;
//! - pannes injectables ([`Pannes`]) : coupure après N octets, refus de
//!   `MFMT`, de `MLSD`, de `SETSTAT`…
//!
//! Utilisé par les tests d'intégration et par `syncrust-mcp`
//! (`--serveurs-test`), JAMAIS par `syncrust-cli` (contrôle en CI).
//!
//! ```no_run
//! use syncrust_serveurs_test::{OptionsServeurs, Serveurs};
//! let dossier = std::env::temp_dir().join("essai");
//! let serveurs = Serveurs::demarrer(OptionsServeurs::nouvelles(dossier)).unwrap();
//! let infos = serveurs.infos();
//! println!("ftp://127.0.0.1:{}/", infos.ftp);
//! serveurs.arreter();
//! ```

mod ac;
mod alea;
mod confinement;
mod dates;
mod ftp;
mod http;
mod materiel;
mod mime;
mod sftp;
mod smtp;

pub use http::{PannesHttp, RequeteRecue};
pub use smtp::{MessageRecu, PannesSmtp, PartieRecue, StatsSmtp};

use confinement::Racine;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;
use zeroize::Zeroizing;

/// Adresse d'écoute unique de tous les serveurs.
pub(crate) const ADRESSE: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// Ports préférés de la recette MCP (FTP, FTPS implicite, SFTP).
pub const PORTS_RECETTE: PortsPreferes = PortsPreferes {
    ftp: 52121,
    ftps_implicite: 52990,
    sftp: 52222,
    http: 52080,
    smtp: 52025,
    smtps: 52465,
};

/// Ports demandés ; `0` : port libre choisi par le système. Un port préféré
/// déjà occupé est remplacé par un port libre (l'URL à utiliser est celle de
/// [`InfosServeurs`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PortsPreferes {
    pub ftp: u16,
    pub ftps_implicite: u16,
    pub sftp: u16,
    /// Récepteur HTTP (webhooks).
    pub http: u16,
    /// Récepteur SMTP (STARTTLS).
    pub smtp: u16,
    /// Récepteur SMTP à TLS implicite.
    pub smtps: u16,
}

/// Options de démarrage.
#[derive(Debug, Clone)]
pub struct OptionsServeurs {
    /// Dossier de test : tout vit sous `<racine>/serveurs_test/`.
    pub racine: PathBuf,
    pub ports: PortsPreferes,
}

impl OptionsServeurs {
    /// Ports libres choisis par le système (tests d'intégration).
    pub fn nouvelles(racine: PathBuf) -> OptionsServeurs {
        OptionsServeurs {
            racine,
            ports: PortsPreferes::default(),
        }
    }
}

/// Protocoles visés par [`Serveurs::configurer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocoles {
    /// FTP, FTPS explicite et FTPS implicite (mêmes racine et pannes).
    Ftp,
    Sftp,
    Tous,
}

/// Objet à régénérer : [`Serveurs::regenerer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regeneration {
    /// Clé d'hôte SFTP (nouvelle empreinte `SHA256:…`).
    CleHote,
    /// Certificat FTPS (nouvelle empreinte SHA-256).
    Certificat,
    /// AC de test et certificat du récepteur SMTP (nouvelle empreinte d'AC).
    AcSmtp,
}

/// Pannes et variantes injectables. `Pannes::default()` : serveur sans panne.
/// Sans objet pour un protocole : ignoré (ex. `sans_mfmt` pour SFTP).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pannes {
    /// Un transfert (téléversement ou téléchargement) est coupé quand `N`
    /// octets ont été échangés : les `N` premiers octets restent écrits, puis
    /// la connexion de contrôle (FTP) ou la session SSH (SFTP) est fermée sans
    /// réponse.
    pub couper_apres_octets: Option<u64>,
    /// La coupure ne se produit qu'une fois (puis `couper_apres_octets`
    /// repasse à `None`).
    pub une_fois: bool,
    /// Toute nouvelle connexion est refusée (FTP : `421`, SFTP : fermeture).
    pub refuser_connexions: bool,
    /// Les connexions sont refusées après la première coupure injectée
    /// (jusqu'au prochain [`Serveurs::configurer`]).
    pub refuser_connexions_apres_coupure: bool,
    /// FTP : `MFMT` absent de `FEAT` et refusé.
    pub sans_mfmt: bool,
    /// FTP : `SITE UTIME` refusé.
    pub sans_site_utime: bool,
    /// FTP : `MDTM <date> <fichier>` (écriture de la date) refusé.
    pub sans_mdtm_ecriture: bool,
    /// FTP : `MLST`/`MLSD` absents de `FEAT` et refusés (reste `LIST`).
    pub sans_mlsd: bool,
    /// SFTP : `SETSTAT`/`FSETSTAT` refusés.
    pub sans_setstat: bool,
    /// SFTP : extension `posix-rename@openssh.com` non annoncée et refusée.
    pub sans_posix_rename: bool,
    /// Renommage vers un nom existant refusé (FTP : `RNTO` en 550 ; SFTP :
    /// aussi pour `posix-rename`). `SSH_FXP_RENAME` le refuse toujours.
    pub refuser_renommage_ecrasant: bool,
    /// FTP : TLS exigé (`USER` refusé en clair, canal de données chiffré).
    pub exiger_tls: bool,
    /// Décalage (secondes) des dates annoncées : un serveur qui donne l'heure
    /// locale au lieu d'UTC. Les dates reçues (MFMT, SETSTAT) sont corrigées
    /// en sens inverse.
    pub decalage_dates_s: i64,
    /// La prochaine écriture est corrompue (premier octet inversé) : sert à
    /// la vérification après copie. Se désarme après usage.
    pub corrompre_une_ecriture: bool,
    /// Temporisation avant chaque réponse (FTP) ou requête (SFTP).
    pub latence_ms: u32,
    /// FTP : dates `MDTM` et `MLSD` avec millisecondes.
    pub dates_millisecondes: bool,
    /// FTP : `SIZE` répond toujours 502 (commande non disponible) : un refus
    /// qui ne prouve pas l'absence du fichier.
    pub refuser_size: bool,
    /// FTP : `LIST` donne les mois en allemand (`Mär`, `Mai`, `Okt`, `Dez`).
    pub list_mois_allemands: bool,
    /// FTP : un élément dont le nom contient « illisible » est listé sur une
    /// ligne non reconnue (`LIST` : type `?` ; `MLSD` : sans fait `type`).
    pub lignes_illisibles: bool,
    /// SFTP : le mode des fichiers ordinaires n'a pas de bits de type
    /// (permissions seules, la taille reste donnée).
    pub fichiers_sans_type: bool,
    /// SFTP : le prochain `posix-rename` est fait, puis la session est
    /// coupée sans réponse (une seule fois).
    pub couper_apres_renommage: bool,
}

/// Compte de test (mot de passe en clair, effacé à la destruction).
#[derive(Clone)]
pub struct CompteTest {
    /// `"ftp"` (aussi FTPS) ou `"sftp"`.
    pub protocole: &'static str,
    pub utilisateur: String,
    pub mot_de_passe: Zeroizing<String>,
    /// SFTP : clé privée OpenSSH acceptée pour cet utilisateur.
    pub cle_privee: Option<PathBuf>,
    /// SFTP : phrase de passe de la clé (`None` : clé non chiffrée).
    pub phrase: Option<Zeroizing<String>>,
}

impl std::fmt::Debug for CompteTest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompteTest")
            .field("protocole", &self.protocole)
            .field("utilisateur", &self.utilisateur)
            .field("mot_de_passe", &"***")
            .field("cle_privee", &self.cle_privee)
            .field("phrase", &self.phrase.as_ref().map(|_| "***"))
            .finish()
    }
}

/// État public des serveurs démarrés.
#[derive(Debug, Clone)]
pub struct InfosServeurs {
    /// FTP en clair et FTPS explicite (`AUTH TLS`).
    pub ftp: u16,
    /// FTPS implicite (TLS dès la connexion).
    pub ftps_implicite: u16,
    pub sftp: u16,
    /// Empreinte de la clé d'hôte SFTP : `SHA256:…` (comme `ssh-keygen -lf`).
    pub empreinte_cle_hote: String,
    /// Empreinte de la seconde clé d'hôte SFTP (ECDSA P-256), offerte après
    /// la principale : un client qui préfère l'ECDSA la reçoit.
    pub empreinte_cle_hote_ecdsa: String,
    /// SHA-256 du certificat FTPS, hexadécimal minuscule sans séparateur.
    pub empreinte_certificat: String,
    /// Comptes : `ftptest` (FTP), `sftptest` (mot de passe ou clé chiffrée),
    /// `sftpnue` (mot de passe ou clé non chiffrée).
    pub comptes: Vec<CompteTest>,
    pub racine_ftp: PathBuf,
    pub racine_sftp: PathBuf,
    /// Récepteur HTTP (`http://127.0.0.1:<port>/`).
    pub http: u16,
    /// Récepteur SMTP en clair, avec STARTTLS.
    pub smtp: u16,
    /// Récepteur SMTP à TLS implicite.
    pub smtps: u16,
    /// Certificat de l'AC de test (`serveurs_test/etat/ac_test.pem`), à citer
    /// en `certificat_ac`.
    pub ac_smtp: PathBuf,
    /// SHA-256 hexadécimal du certificat de l'AC de test.
    pub empreinte_ac_smtp: String,
    /// Compte SMTP de test (`protocole` : `"smtp"`, sans clé).
    pub compte_smtp: CompteTest,
}

/// Verrou tolérant à l'empoisonnement (un test qui panique ne bloque pas les autres).
pub(crate) fn verrou<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Compte interne (vérification des identifiants).
pub(crate) struct CompteInterne {
    pub utilisateur: String,
    pub mot_de_passe: Zeroizing<String>,
    pub cles_autorisees: Vec<russh::keys::PublicKey>,
}

/// État partagé entre les serveurs et le pilote.
pub(crate) struct Partage {
    pub arret: AtomicBool,
    pub sessions: AtomicUsize,
    /// Écoutes SFTP encore actives (l'arrêt attend la libération du port).
    pub accepteurs: AtomicUsize,
    pub racine_ftp: Racine,
    pub racine_sftp: Racine,
    pannes_ftp: Mutex<Pannes>,
    pannes_sftp: Mutex<Pannes>,
    coupure_ftp: AtomicBool,
    coupure_sftp: AtomicBool,
    pub compte_ftp: CompteInterne,
    pub comptes_sftp: Vec<CompteInterne>,
    pub tls: Mutex<Arc<rustls::ServerConfig>>,
    pub ssh: Mutex<Arc<russh::server::Config>>,
    pub http: http::EtatHttp,
    pub smtp: smtp::EtatSmtp,
}

impl Partage {
    pub(crate) fn pannes_ftp(&self) -> Pannes {
        verrou(&self.pannes_ftp).clone()
    }

    pub(crate) fn pannes_sftp(&self) -> Pannes {
        verrou(&self.pannes_sftp).clone()
    }

    /// Prend (et désarme) la corruption d'une écriture.
    pub(crate) fn prendre_corruption(&self, sftp: bool) -> bool {
        let m = if sftp {
            &self.pannes_sftp
        } else {
            &self.pannes_ftp
        };
        let mut p = verrou(m);
        std::mem::take(&mut p.corrompre_une_ecriture)
    }

    /// Prend (et désarme) la coupure après un renommage (SFTP).
    pub(crate) fn prendre_coupure_renommage(&self) -> bool {
        std::mem::take(&mut verrou(&self.pannes_sftp).couper_apres_renommage)
    }

    /// Enregistre qu'une coupure vient d'être injectée.
    pub(crate) fn coupure_declenchee(&self, sftp: bool) {
        let (m, f) = if sftp {
            (&self.pannes_sftp, &self.coupure_sftp)
        } else {
            (&self.pannes_ftp, &self.coupure_ftp)
        };
        f.store(true, Ordering::SeqCst);
        let mut p = verrou(m);
        if p.une_fois {
            p.couper_apres_octets = None;
        }
    }

    /// Une nouvelle connexion doit-elle être refusée ?
    pub(crate) fn connexion_refusee(&self, sftp: bool) -> bool {
        let (p, f) = if sftp {
            (self.pannes_sftp(), &self.coupure_sftp)
        } else {
            (self.pannes_ftp(), &self.coupure_ftp)
        };
        p.refuser_connexions || (p.refuser_connexions_apres_coupure && f.load(Ordering::SeqCst))
    }

    pub(crate) fn tls(&self) -> Arc<rustls::ServerConfig> {
        verrou(&self.tls).clone()
    }

    pub(crate) fn ssh(&self) -> Arc<russh::server::Config> {
        verrou(&self.ssh).clone()
    }

    pub(crate) fn arretee(&self) -> bool {
        self.arret.load(Ordering::SeqCst)
    }
}

/// Garde de comptage des sessions actives (l'arrêt les attend).
pub(crate) struct GardeSession(pub Arc<Partage>);

impl GardeSession {
    pub(crate) fn nouvelle(p: &Arc<Partage>) -> GardeSession {
        p.sessions.fetch_add(1, Ordering::SeqCst);
        GardeSession(p.clone())
    }
}

impl Drop for GardeSession {
    fn drop(&mut self) {
        self.0.sessions.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Serveurs de test démarrés. L'arrêt se fait par [`Serveurs::arreter`] ou à
/// la destruction.
pub struct Serveurs {
    partage: Arc<Partage>,
    infos: InfosServeurs,
    dossier_etat: PathBuf,
    runtime: Option<tokio::runtime::Runtime>,
    fils: Vec<JoinHandle<()>>,
}

/// Ouvre un port d'écoute sur 127.0.0.1 : le port préféré s'il est libre,
/// sinon un port libre choisi par le système.
fn ecouter(prefere: u16) -> std::io::Result<TcpListener> {
    if prefere != 0 {
        if let Ok(l) = TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(ADRESSE, prefere))) {
            return Ok(l);
        }
    }
    TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(ADRESSE, 0)))
}

impl Serveurs {
    /// Démarre les trois écoutes (FTP/FTPES, FTPS implicite, SFTP) sur
    /// 127.0.0.1 uniquement.
    pub fn demarrer(o: OptionsServeurs) -> std::io::Result<Serveurs> {
        let base = o.racine.join("serveurs_test");
        let dossier_etat = base.join("etat");
        std::fs::create_dir_all(&dossier_etat)?;
        let racine_ftp = Racine::nouvelle(&base.join("ftp"))?;
        let racine_sftp = Racine::nouvelle(&base.join("sftp"))?;

        let tls = materiel::certificat(&dossier_etat, false)?;
        let hote = materiel::cle_hote(&dossier_etat, false)?;
        let hote_ecdsa = materiel::cle_hote_ecdsa(&dossier_etat)?;
        let secrets = materiel::secrets(&dossier_etat)?;
        let cles = materiel::cles_clientes(&base.join("cles"), &secrets.phrase)?;

        let compte_ftp = CompteInterne {
            utilisateur: materiel::UTILISATEUR_FTP.to_string(),
            mot_de_passe: secrets.ftp.clone(),
            cles_autorisees: Vec::new(),
        };
        let comptes_sftp = vec![
            CompteInterne {
                utilisateur: materiel::UTILISATEUR_SFTP.to_string(),
                mot_de_passe: secrets.sftp.clone(),
                cles_autorisees: vec![cles.pub_ed25519.clone()],
            },
            CompteInterne {
                utilisateur: materiel::UTILISATEUR_SFTP_NUE.to_string(),
                mot_de_passe: secrets.sftp_nue.clone(),
                cles_autorisees: vec![cles.pub_ecdsa.clone()],
            },
        ];

        let l_ftp = ecouter(o.ports.ftp)?;
        let l_implicite = ecouter(o.ports.ftps_implicite)?;
        let l_sftp = ecouter(o.ports.sftp)?;
        let l_http = ecouter(o.ports.http)?;
        let l_smtp = ecouter(o.ports.smtp)?;
        let l_smtps = ecouter(o.ports.smtps)?;
        let port = |l: &TcpListener| l.local_addr().map(|a| a.port());
        let (p_ftp, p_impl, p_sftp) = (port(&l_ftp)?, port(&l_implicite)?, port(&l_sftp)?);

        let (p_http, p_smtp, p_smtps) = (port(&l_http)?, port(&l_smtp)?, port(&l_smtps)?);
        let smtp_tls = ac::materiel(&dossier_etat, false)?;
        let etat_smtp = smtp::EtatSmtp::nouveau(
            base.join("smtp"),
            smtp_tls.config,
            materiel::UTILISATEUR_SMTP,
            secrets.smtp.clone(),
        )?;

        let partage = Arc::new(Partage {
            arret: AtomicBool::new(false),
            sessions: AtomicUsize::new(0),
            accepteurs: AtomicUsize::new(0),
            racine_ftp: racine_ftp.clone(),
            racine_sftp: racine_sftp.clone(),
            pannes_ftp: Mutex::new(Pannes::default()),
            pannes_sftp: Mutex::new(Pannes::default()),
            coupure_ftp: AtomicBool::new(false),
            coupure_sftp: AtomicBool::new(false),
            compte_ftp,
            comptes_sftp,
            tls: Mutex::new(tls.config),
            ssh: Mutex::new(sftp::config_ssh(hote.cle, hote_ecdsa.cle)),
            http: http::EtatHttp::nouveau(),
            smtp: etat_smtp,
        });

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("serveur-sftp-test")
            .enable_all()
            .build()?;
        sftp::lancer(&runtime, partage.clone(), l_sftp)?;
        let fils = vec![
            ftp::lancer(partage.clone(), l_ftp, false),
            ftp::lancer(partage.clone(), l_implicite, true),
            http::lancer(partage.clone(), l_http),
            smtp::lancer(partage.clone(), l_smtp, false),
            smtp::lancer(partage.clone(), l_smtps, true),
        ];

        let compte = |protocole: &'static str,
                      utilisateur: &str,
                      mdp: &Zeroizing<String>,
                      cle: Option<PathBuf>,
                      phrase: Option<&Zeroizing<String>>| CompteTest {
            protocole,
            utilisateur: utilisateur.to_string(),
            mot_de_passe: mdp.clone(),
            cle_privee: cle,
            phrase: phrase.cloned(),
        };
        let infos = InfosServeurs {
            ftp: p_ftp,
            ftps_implicite: p_impl,
            sftp: p_sftp,
            empreinte_cle_hote: hote.empreinte,
            empreinte_cle_hote_ecdsa: hote_ecdsa.empreinte,
            empreinte_certificat: tls.empreinte,
            comptes: vec![
                compte("ftp", materiel::UTILISATEUR_FTP, &secrets.ftp, None, None),
                compte(
                    "sftp",
                    materiel::UTILISATEUR_SFTP,
                    &secrets.sftp,
                    Some(cles.ed25519.clone()),
                    Some(&secrets.phrase),
                ),
                compte(
                    "sftp",
                    materiel::UTILISATEUR_SFTP_NUE,
                    &secrets.sftp_nue,
                    Some(cles.ecdsa.clone()),
                    None,
                ),
            ],
            racine_ftp: racine_ftp.base().to_path_buf(),
            racine_sftp: racine_sftp.base().to_path_buf(),
            http: p_http,
            smtp: p_smtp,
            smtps: p_smtps,
            ac_smtp: dossier_etat.join("ac_test.pem"),
            empreinte_ac_smtp: smtp_tls.empreinte_ac,
            compte_smtp: compte(
                "smtp",
                materiel::UTILISATEUR_SMTP,
                &secrets.smtp,
                None,
                None,
            ),
        };
        Ok(Serveurs {
            partage,
            infos,
            dossier_etat,
            runtime: Some(runtime),
            fils,
        })
    }

    /// Ports, empreintes, comptes et racines.
    pub fn infos(&self) -> InfosServeurs {
        self.infos.clone()
    }

    /// Pannes en cours pour un protocole (`Tous` : celles du FTP).
    pub fn pannes(&self, p: Protocoles) -> Pannes {
        match p {
            Protocoles::Sftp => self.partage.pannes_sftp(),
            _ => self.partage.pannes_ftp(),
        }
    }

    /// Remplace les pannes du ou des protocoles (`Pannes::default()` remet à
    /// zéro) et réarme les compteurs de coupure.
    pub fn configurer(&self, p: Protocoles, pannes: Pannes) {
        if matches!(p, Protocoles::Ftp | Protocoles::Tous) {
            *verrou(&self.partage.pannes_ftp) = pannes.clone();
            self.partage.coupure_ftp.store(false, Ordering::SeqCst);
        }
        if matches!(p, Protocoles::Sftp | Protocoles::Tous) {
            *verrou(&self.partage.pannes_sftp) = pannes;
            self.partage.coupure_sftp.store(false, Ordering::SeqCst);
        }
    }

    /// Pannes en cours du récepteur HTTP.
    pub fn pannes_http(&self) -> PannesHttp {
        self.partage.http.pannes()
    }

    /// Remplace les pannes du récepteur HTTP (remet à zéro le compteur
    /// `echecs_avant_succes`).
    pub fn configurer_http(&self, p: PannesHttp) {
        self.partage.http.configurer(p);
    }

    /// Pannes en cours du récepteur SMTP.
    pub fn pannes_smtp(&self) -> PannesSmtp {
        self.partage.smtp.pannes()
    }

    pub fn configurer_smtp(&self, p: PannesSmtp) {
        self.partage.smtp.configurer(p);
    }

    /// Requêtes HTTP reçues, de la plus ancienne à la plus récente (500 au
    /// plus) ; `vider` les oublie. `Authorization` est masqué.
    pub fn requetes_recues(&self, vider: bool) -> Vec<RequeteRecue> {
        self.partage.http.requetes(vider)
    }

    /// Messages SMTP acceptés (200 au plus en mémoire). `vider` les oublie ;
    /// les `.eml` et les pièces extraites restent sur disque.
    pub fn messages_recus(&self, vider: bool) -> Vec<MessageRecu> {
        self.partage.smtp.messages(vider)
    }

    /// Compteurs d'activité du récepteur SMTP.
    pub fn stats_smtp(&self) -> StatsSmtp {
        self.partage.smtp.stats()
    }

    /// Nouvelle clé d'hôte ou nouveau certificat, persistés et pris en compte
    /// par les NOUVELLES connexions ; les empreintes de [`Serveurs::infos`]
    /// changent.
    pub fn regenerer(&mut self, objet: Regeneration) -> std::io::Result<()> {
        match objet {
            Regeneration::CleHote => {
                let h = materiel::cle_hote(&self.dossier_etat, true)?;
                self.infos.empreinte_cle_hote = h.empreinte;
                let ecdsa = materiel::cle_hote_ecdsa(&self.dossier_etat)?;
                *verrou(&self.partage.ssh) = sftp::config_ssh(h.cle, ecdsa.cle);
            }
            Regeneration::Certificat => {
                let t = materiel::certificat(&self.dossier_etat, true)?;
                self.infos.empreinte_certificat = t.empreinte;
                *verrou(&self.partage.tls) = t.config;
            }
            Regeneration::AcSmtp => {
                let m = ac::materiel(&self.dossier_etat, true)?;
                self.infos.empreinte_ac_smtp = m.empreinte_ac;
                *verrou(&self.partage.smtp.tls) = m.config;
            }
        }
        Ok(())
    }

    /// Arrête les serveurs et attend la fin des sessions (au plus 3 s).
    pub fn arreter(mut self) {
        self.arreter_interne();
    }

    fn arreter_interne(&mut self) {
        self.partage.arret.store(true, Ordering::SeqCst);
        for f in self.fils.drain(..) {
            let _ = f.join();
        }
        let attendre = |compteur: &AtomicUsize, limite: Duration| {
            let fin = std::time::Instant::now() + limite;
            while compteur.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < fin {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // L'écoute SFTP voit l'arrêt en moins de 100 ms et libère son port.
        attendre(&self.partage.accepteurs, Duration::from_secs(1));
        if let Some(rt) = self.runtime.take() {
            // Sans attente : valable aussi depuis un contexte asynchrone.
            rt.shutdown_background();
        }
        attendre(&self.partage.sessions, Duration::from_secs(3));
    }
}

impl Drop for Serveurs {
    fn drop(&mut self) {
        self.arreter_interne();
    }
}

impl std::fmt::Debug for Serveurs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Serveurs")
            .field("ftp", &self.infos.ftp)
            .field("ftps_implicite", &self.infos.ftps_implicite)
            .field("sftp", &self.infos.sftp)
            .field("http", &self.infos.http)
            .field("smtp", &self.infos.smtp)
            .field("smtps", &self.infos.smtps)
            .finish()
    }
}
