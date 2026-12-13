//! Client SFTP (lot D, `docs/PLAN_v0.4.md` §4 à §6 et §15).
//!
//! - Runtime tokio `current_thread` propre à chaque connexion (appels
//!   `block_on`, jamais depuis un contexte tokio : erreur claire).
//! - Clé d'hôte : [`decider_cle_hote`](syncrust_core::distant::hotes_connus::decider_cle_hote)
//!   avant toute authentification. Premier contact : mémorisé dans
//!   `hotes_connus` en exécution réelle seulement, accepté sans mémorisation en
//!   simulation et pour un plan (une ligne au journal) ; clé changée toujours
//!   refusée ; empreinte imposée (`cle_hote`) : comparaison stricte, rien n'est
//!   mémorisé. Les reconnexions exigent exactement la clé acceptée.
//! - Authentification par mot de passe, par clé (+ phrase du coffre), succès
//!   partiel suivi du mot de passe.
//! - Lecture et écriture en pipeline (16 requêtes de 32 Kio en vol), reprise
//!   à la position confirmée après une coupure (au plus `essais` reconnexions).
//! - Écriture atomique (§5.1) : `<nom>.syncrust.tmp` complet, date posée par
//!   `SETSTAT` et relue, puis version, `posix-rename@openssh.com` ou mise de
//!   côté `<nom>.ancien.syncrust.tmp`, renommage final. Le fichier final n'est
//!   jamais tronqué.
//! - [`Capacites::dates_exactes`] est vrai à l'ouverture (`SETSTAT`, `stat` à
//!   la seconde), sauf `pose_date = aucune` ; un refus de `SETSTAT` ou une
//!   relecture qui montre une autre date le rend faux pour le reste de la
//!   connexion (avertissement, table locale des dates).
//! - Noms traduits (`traduire_noms`, voir [`crate::noms`]) ; liens signalés, jamais
//!   suivis (`lstat`, attributs de `readdir`).

mod connexion;

use crate::noms;
use connexion::{est_coupure, Attente, Connexion, Echec, Parametres, POSIX_RENAME};
use russh_sftp::client::error::Error as ErreurSftp;
use russh_sftp::protocol::{FileAttributes, OpenFlags, Packet, StatusCode};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_core::distant::hotes_connus::{DecisionCle, HoteConnu, HotesConnus};
use syncrust_core::distant::scan::{SUFFIXE_MISE_DE_COTE, SUFFIXE_TEMPORAIRE};
use syncrust_core::distant::{CibleDistante, ContexteDistant, Ouverture};
use syncrust_core::emplacement::{
    Capacites, Ecriture, ElementDistant, Emplacement, ErreurEmplacement, MetaSource, NatureElement,
    OptionsEcriture, Source,
};
use syncrust_core::scan::ResultatScan;
use syncrust_core::{Erreur, Filtre, Journal, OptionsDistant, PoseDate, Result};
use zeroize::Zeroizing;

/// Taille d'une requête de lecture ou d'écriture.
const BLOC: usize = 32 * 1024;
/// Requêtes en vol.
const EN_VOL: usize = 16;
/// Taille maximale comparée par le contrôle de recouvrement d'une reprise.
const RECOUVREMENT_MAX: u64 = 1024 * 1024;
/// Écart toléré entre la date posée et la date relue (secondes).
const TOLERANCE_DATE_S: i64 = 2;

/// Lit la clé d'hôte d'un serveur SFTP sans s'authentifier (pour
/// `syncrust hote verifier`, lot F). Rien n'est écrit. `algorithme_connu` :
/// celui de la clé déjà mémorisée pour cet hôte, demandé en tête (pas de
/// fausse alerte avec un serveur qui offre plusieurs clés).
pub fn lire_cle_hote(
    cible: &CibleDistante,
    delai_connexion_s: u32,
    algorithme_connu: Option<&str>,
) -> Result<HoteConnu> {
    connexion::lire_cle(
        cible,
        Duration::from_secs(u64::from(delai_connexion_s.max(1))),
        algorithme_connu,
    )
    .map_err(Erreur::Distant)
}

/// Ouvre un emplacement SFTP : connexion, clé d'hôte, authentification.
pub fn ouvrir(
    cible: &CibleDistante,
    options: &OptionsDistant,
    ctx: &ContexteDistant,
    journal: &mut Journal,
) -> Result<Ouverture> {
    connexion::verifier_hors_tokio().map_err(Erreur::Distant)?;
    let desc = cible.description();
    if options.identifiant.trim().is_empty() {
        return Err(Erreur::Distant(format!(
            "{desc} : identifiant vide (nom d'une entrée du coffre requis en SFTP)"
        )));
    }
    let coffre = ctx
        .coffre
        .ok_or_else(|| Erreur::Distant(format!("{desc} : coffre de secrets indisponible")))?;
    let secret = coffre.lire(&options.identifiant)?;
    let phrase = if options.phrase_cle.is_empty() {
        Zeroizing::new(String::new())
    } else {
        Zeroizing::new(coffre.lire(&options.phrase_cle)?.mot_de_passe().to_string())
    };
    let mut params = Parametres {
        cible: cible.clone(),
        utilisateur: secret.utilisateur().to_string(),
        mot_de_passe: Zeroizing::new(secret.mot_de_passe().to_string()),
        phrase,
        cle: None,
        delai_connexion: Duration::from_secs(u64::from(options.delai_connexion_s.max(1))),
        delai_operation_s: u64::from(options.delai_operation_s.max(1)),
        essais: options.essais,
        pause: Duration::from_secs(u64::from(options.pause_s)),
    };
    if let Some(chemin) = &options.cle_privee {
        let chemin = resoudre_cle(chemin, ctx.confinement)?;
        params.cle = Some(Arc::new(charger_cle(&chemin, &params)?));
    }

    // Hôtes connus : la clé déjà mémorisée (et son algorithme, mis en tête).
    let connus = match ctx.dossier_donnees {
        Some(d) => HotesConnus::charger(d)?,
        None => HotesConnus::default(),
    };
    for a in &connus.avertissements {
        journal.avertissement(a);
    }
    let cle_hote = cible.cle_hote();
    let connue = connus.chercher(&cle_hote).cloned();
    let ordre = connexion::ordre_algorithmes(connue.as_ref().map(|c| c.algorithme.as_str()));
    let attente = Attente::Decision {
        connue,
        imposee: Some(options.cle_hote.clone()).filter(|c| !c.trim().is_empty()),
        premier_contact: options.premier_contact,
        sans_ecriture: ctx.sans_ecriture(),
    };
    let (cnx, constat) = connexion::etablir(&params, attente, ordre)
        .map_err(|e| Erreur::Distant(params.masquer(e.message())))?;

    let mut avertissements = Vec::new();
    let mut cle_hote_memorisee = false;
    let empreinte = &constat.recue.empreinte;
    match &constat.decision {
        DecisionCle::AccepterEtMemoriser => match ctx.dossier_donnees {
            Some(d) => {
                let mut h = HotesConnus::charger(d)?;
                h.ajouter(constat.recue.clone());
                h.enregistrer(d)?;
                cle_hote_memorisee = true;
                let m = format!("clé d'hôte de {cle_hote} mémorisée : {empreinte}");
                journal.avertissement(&m);
                avertissements.push(m);
            }
            None => {
                let m = format!(
                    "clé d'hôte de {cle_hote} acceptée sans être mémorisée (dossier data \
                     introuvable) : {empreinte}"
                );
                journal.avertissement(&m);
                avertissements.push(m);
            }
        },
        DecisionCle::AccepterSansMemoriser => journal.info(&format!(
            "clé d'hôte de {cle_hote} acceptée pour cette exécution, non mémorisée \
             (simulation) : {empreinte}"
        )),
        DecisionCle::Accepter | DecisionCle::Refuser(_) => {}
    }
    journal.info(&format!(
        "Connexion {desc} (utilisateur {}), clé d'hôte {} {empreinte}",
        params.utilisateur, constat.recue.algorithme
    ));

    let base = calculer_base(&cnx, cible);
    // SFTP : SETSTAT et `stat` à la seconde ; dates exactes jusqu'à preuve du
    // contraire (décision de l'Orchestrateur), sauf pose désactivée.
    let pose_permise = options.pose_date != PoseDate::Aucune;
    let e = EmplacementSftp {
        posix_rename: cnx.posix_rename,
        cnx: Some(cnx),
        cle_acceptee: constat.recue,
        params,
        base,
        traduire: options.traduire_noms,
        reprise: options.reprise,
        dates_exactes: pose_permise,
        dates_refusees: !pose_permise,
        natures: HashMap::new(),
        messages: Vec::new(),
        signalements: Vec::new(),
        reconnexions: 0,
        perdue: false,
        sans_ecriture: ctx.sans_ecriture(),
    };
    Ok(Ouverture {
        emplacement: Box::new(e),
        avertissements,
        cle_hote_memorisee,
    })
}

/// Chemin de la clé privée : relatif au dossier de confinement (MCP) ou au
/// dossier courant ; sous MCP, il doit rester sous la racine.
fn resoudre_cle(chemin: &Path, confinement: Option<&Path>) -> Result<PathBuf> {
    let Some(racine) = confinement else {
        return Ok(chemin.to_path_buf());
    };
    let complet = if chemin.is_absolute() {
        chemin.to_path_buf()
    } else {
        racine.join(chemin)
    };
    let refus = || {
        Erreur::Distant(format!(
            "clé privée hors de la racine de test : {}",
            chemin.display()
        ))
    };
    let r = racine.canonicalize().map_err(|e| Erreur::io(racine, e))?;
    let c = complet
        .canonicalize()
        .map_err(|e| Erreur::io(&complet, e))?;
    if c.starts_with(&r) {
        Ok(c)
    } else {
        Err(refus())
    }
}

fn charger_cle(chemin: &Path, p: &Parametres) -> Result<russh::keys::PrivateKey> {
    let texte = std::fs::read_to_string(chemin).map_err(|e| Erreur::io(chemin, e))?;
    let phrase = (!p.phrase.is_empty()).then_some(p.phrase.as_str());
    russh::keys::decode_secret_key(&texte, phrase).map_err(|e| {
        let chiffree = russh::keys::PrivateKey::from_openssh(texte.as_bytes())
            .is_ok_and(|k| k.is_encrypted())
            || texte.contains("ENCRYPTED")
            || texte.contains("Encryption: aes");
        let detail = if phrase.is_none() && chiffree {
            "clé chiffrée : indiquez phrase_cle".to_string()
        } else {
            p.masquer(&e.to_string())
        };
        Erreur::Distant(format!(
            "clé privée {} illisible ou phrase de passe incorrecte ({detail})",
            chemin.display()
        ))
    })
}

/// Chemin de la racine sur le serveur (`~` : dossier de connexion).
fn calculer_base(cnx: &Connexion, cible: &CibleDistante) -> String {
    let Some(reste) = cible.chemin.strip_prefix('~') else {
        return cible.chemin.clone();
    };
    let reste = reste.trim_start_matches('/');
    let maison = cnx
        .executer(|s| async move { s.realpath(".").await })
        .ok()
        .and_then(|n| n.files.into_iter().next())
        .map(|f| f.filename)
        .unwrap_or_else(|| ".".to_string());
    joindre(&maison, reste)
}

fn joindre(base: &str, relatif: &str) -> String {
    if relatif.is_empty() {
        base.to_string()
    } else if base.ends_with('/') {
        format!("{base}{relatif}")
    } else {
        format!("{base}/{relatif}")
    }
}

fn parent(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or("", |(p, _)| p)
}

fn secondes(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// Nature d'après le mode Unix. Sans bits de type (mode absent ou sans
/// `S_IFMT`), un élément qui a une taille est un fichier (serveurs qui
/// n'envoient que les permissions) ; sinon : inconnue.
fn nature(attrs: &FileAttributes) -> Option<NatureElement> {
    let mode = attrs.permissions.map(|p| p & 0o170_000).unwrap_or(0);
    Some(match mode {
        0 => return attrs.size.map(|_| NatureElement::Fichier),
        0o040_000 => NatureElement::Dossier,
        0o100_000 => NatureElement::Fichier,
        0o120_000 => NatureElement::Lien,
        _ => NatureElement::Autre,
    })
}

fn code(e: &ErreurSftp) -> Option<StatusCode> {
    match e {
        ErreurSftp::Status(s) => Some(s.status_code),
        _ => None,
    }
}

fn introuvable(e: &ErreurSftp) -> bool {
    code(e) == Some(StatusCode::NoSuchFile)
}

/// Chaîne SSH (longueur sur 4 octets puis octets).
fn chaine_ssh(sortie: &mut Vec<u8>, texte: &str) {
    sortie.extend_from_slice(&(texte.len() as u32).to_be_bytes());
    sortie.extend_from_slice(texte.as_bytes());
}

/// Emplacement SFTP connecté.
pub struct EmplacementSftp {
    params: Parametres,
    cnx: Option<Connexion>,
    cle_acceptee: HoteConnu,
    /// Racine sur le serveur.
    base: String,
    traduire: bool,
    reprise: bool,
    dates_exactes: bool,
    /// `SETSTAT` refusé ou date non conservée : plus de pose de date.
    dates_refusees: bool,
    posix_rename: bool,
    /// Nature des éléments vus par la dernière liste (chemins du moteur).
    natures: HashMap<String, bool>,
    /// Détails à écrire au journal par `finaliser`.
    messages: Vec<String>,
    /// Avertissements qui comptent (rapport et code de retour), vidés par
    /// `prendre_avertissements`. Les détails de dates restent dans `messages` :
    /// le rapport n'en a que l'agrégat de l'exécuteur.
    signalements: Vec<String>,
    reconnexions: u32,
    perdue: bool,
    /// Simulation ou plan : toute écriture est refusée (défense en
    /// profondeur, comme `refuser_si_simulation` en FTP).
    sans_ecriture: bool,
}

/// Résultat d'une requête après reconnexions éventuelles.
type Reponse<T> = std::result::Result<std::result::Result<T, ErreurSftp>, ErreurEmplacement>;

impl EmplacementSftp {
    fn perte(&self) -> ErreurEmplacement {
        ErreurEmplacement::fatale(format!(
            "connexion perdue avec {} : exécution interrompue",
            self.params.cible.description()
        ))
    }

    fn masquer(&self, t: &str) -> String {
        self.params.masquer(t)
    }

    fn refuser_si_simulation(&self, operation: &str) -> std::result::Result<(), ErreurEmplacement> {
        if self.sans_ecriture {
            return Err(ErreurEmplacement::simple(format!(
                "{operation} refusé : simulation ou plan, aucune écriture sur {}",
                self.params.cible.description()
            )));
        }
        Ok(())
    }

    fn erreur(&self, quoi: &str, e: &ErreurSftp) -> ErreurEmplacement {
        ErreurEmplacement::simple(self.masquer(&format!("{quoi} : {e}")))
    }

    /// Reconnexion après une coupure (au plus `essais` tentatives, pause entre
    /// deux). Échec : emplacement hors d'usage (erreur fatale).
    fn reconnecter(&mut self) -> std::result::Result<(), ErreurEmplacement> {
        self.cnx = None;
        if self.perdue {
            return Err(self.perte());
        }
        for tentative in 0..self.params.essais {
            if tentative > 0 && !self.params.pause.is_zero() {
                std::thread::sleep(self.params.pause);
            }
            let ordre = connexion::ordre_algorithmes(Some(&self.cle_acceptee.algorithme));
            match connexion::etablir(
                &self.params,
                Attente::Exacte(self.cle_acceptee.clone()),
                ordre,
            ) {
                Ok((cnx, _)) => {
                    self.posix_rename = self.posix_rename && cnx.posix_rename;
                    self.cnx = Some(cnx);
                    self.reconnexions += 1;
                    return Ok(());
                }
                Err(Echec::Reseau(_)) => continue,
                Err(e) => {
                    self.perdue = true;
                    return Err(ErreurEmplacement::fatale(format!(
                        "connexion perdue avec {} : {} : exécution interrompue",
                        self.params.cible.description(),
                        self.masquer(e.message())
                    )));
                }
            }
        }
        self.perdue = true;
        Err(self.perte())
    }

    /// Exécute une requête ; une coupure (délai dépassé compris) déclenche
    /// une reconnexion puis une nouvelle tentative, au plus `essais` fois :
    /// au-delà, l'emplacement est hors d'usage (erreur fatale), même si le
    /// serveur accepte encore les connexions. Une réponse du serveur (même un
    /// refus) est rendue.
    fn requete<T, F, Fut>(&mut self, f: F) -> Reponse<T>
    where
        F: Fn(Arc<russh_sftp::client::RawSftpSession>) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, ErreurSftp>>,
    {
        let mut coupures = 0u32;
        loop {
            let cnx = match &self.cnx {
                Some(c) => c,
                None => {
                    self.reconnecter()?;
                    continue;
                }
            };
            match cnx.executer(&f) {
                Err(e) if est_coupure(&e) => {
                    coupures += 1;
                    self.coupure_de_trop(coupures, &e)?;
                    self.reconnecter()?;
                }
                r => return Ok(r),
            }
        }
    }

    /// Erreur fatale quand une même opération a été coupée plus de `essais`
    /// fois (la connexion est alors abandonnée).
    fn coupure_de_trop(
        &mut self,
        coupures: u32,
        e: &ErreurSftp,
    ) -> std::result::Result<(), ErreurEmplacement> {
        if coupures <= self.params.essais {
            return Ok(());
        }
        self.cnx = None;
        self.perdue = true;
        Err(ErreurEmplacement::fatale(format!(
            "connexion perdue avec {} : {} : exécution interrompue",
            self.params.cible.description(),
            self.masquer(&e.to_string())
        )))
    }

    /// Chemin sur le serveur d'un chemin du moteur (noms retraduits).
    fn chemin(&self, relatif: &str) -> std::result::Result<String, ErreurEmplacement> {
        let mut composants = Vec::new();
        for c in relatif.split('/').filter(|c| !c.is_empty()) {
            if c == "." || c == ".." || c.chars().any(|x| x.is_control() || x == '\\') {
                return Err(ErreurEmplacement::simple(format!(
                    "chemin invalide : {relatif:?}"
                )));
            }
            if self.traduire {
                composants
                    .push(noms::composant_vers_serveur(c).map_err(ErreurEmplacement::simple)?);
            } else {
                composants.push(c.to_string());
            }
        }
        Ok(joindre(&self.base, &composants.join("/")))
    }

    fn lstat(&mut self, p: &str) -> std::result::Result<Option<FileAttributes>, ErreurEmplacement> {
        let q = p.to_string();
        match self.requete(|s| {
            let q = q.clone();
            async move { s.lstat(q).await }
        })? {
            Ok(a) => Ok(Some(a.attrs)),
            Err(e) if introuvable(&e) => Ok(None),
            Err(e) => Err(self.erreur(&format!("lecture des attributs de {p}"), &e)),
        }
    }

    fn renommer_brut(
        &mut self,
        de: &str,
        vers: &str,
    ) -> std::result::Result<(), ErreurEmplacement> {
        let (a, b) = (de.to_string(), vers.to_string());
        match self.requete(|s| {
            let (a, b) = (a.clone(), b.clone());
            async move { s.rename(a, b).await }
        })? {
            Ok(_) => Ok(()),
            Err(e) => {
                // Renommage déjà fait avant une coupure ?
                if introuvable(&e) && self.lstat(de)?.is_none() && self.lstat(vers)?.is_some() {
                    return Ok(());
                }
                Err(self.erreur(&format!("renommage de {de} en {vers}"), &e))
            }
        }
    }

    /// Renommage écrasant atomique (`posix-rename@openssh.com`). `Ok(false)` :
    /// refusé par le serveur (le remplacement passera par la mise de côté).
    fn renommer_ecrasant(
        &mut self,
        de: &str,
        vers: &str,
        taille: u64,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        let mut donnees = Vec::new();
        chaine_ssh(&mut donnees, de);
        chaine_ssh(&mut donnees, vers);
        let reconnexions_avant = self.reconnexions;
        let r = self.requete(|s| {
            let d = donnees.clone();
            async move { s.extended(POSIX_RENAME, d).await }
        })?;
        Ok(match r {
            Ok(Packet::Status(s)) if s.status_code == StatusCode::Ok => true,
            _ => {
                // Coupure pendant la requête : le renommage a pu être fait
                // avant (la nouvelle requête échoue alors, le temporaire
                // ayant disparu). Temporaire absent et fichier final de la
                // taille envoyée : réussi.
                if self.reconnexions != reconnexions_avant
                    && self.lstat(de)?.is_none()
                    && self.lstat(vers)?.is_some_and(|a| {
                        nature(&a) == Some(NatureElement::Fichier) && a.size == Some(taille)
                    })
                {
                    return Ok(true);
                }
                self.posix_rename = false;
                false
            }
        })
    }

    fn supprimer_fichier(&mut self, p: &str) -> std::result::Result<(), ErreurEmplacement> {
        let q = p.to_string();
        match self.requete(|s| {
            let q = q.clone();
            async move { s.remove(q).await }
        })? {
            Ok(_) => Ok(()),
            Err(e) if introuvable(&e) => Ok(()),
            Err(e) => Err(self.erreur(&format!("suppression de {p}"), &e)),
        }
    }

    /// `mkdir -p` d'un chemin du serveur.
    fn creer_dossiers_serveur(
        &mut self,
        cible: &str,
    ) -> std::result::Result<(), ErreurEmplacement> {
        if let Some(a) = self.lstat_suivi(cible)? {
            return if nature(&a) == Some(NatureElement::Dossier) {
                Ok(())
            } else {
                Err(ErreurEmplacement::simple(format!(
                    "{cible} existe et n'est pas un dossier"
                )))
            };
        }
        let mut courant = String::new();
        if cible.starts_with('/') {
            courant.push('/');
        }
        for c in cible.split('/').filter(|c| !c.is_empty()) {
            courant = joindre(&courant, c);
            match self.lstat_suivi(&courant)? {
                Some(a) if nature(&a) == Some(NatureElement::Dossier) => {}
                Some(_) => {
                    return Err(ErreurEmplacement::simple(format!(
                        "{courant} existe et n'est pas un dossier"
                    )))
                }
                None => {
                    let q = courant.clone();
                    let r = self.requete(|s| {
                        let q = q.clone();
                        async move { s.mkdir(q, FileAttributes::empty()).await }
                    })?;
                    if let Err(e) = r {
                        // Créé entre-temps (ou avant une coupure) ?
                        if !matches!(self.lstat_suivi(&courant)?, Some(a) if nature(&a) == Some(NatureElement::Dossier))
                        {
                            return Err(self.erreur(&format!("création du dossier {courant}"), &e));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `stat` (suit les liens : la racine peut en être un).
    fn lstat_suivi(
        &mut self,
        p: &str,
    ) -> std::result::Result<Option<FileAttributes>, ErreurEmplacement> {
        let q = p.to_string();
        match self.requete(|s| {
            let q = q.clone();
            async move { s.stat(q).await }
        })? {
            Ok(a) => Ok(Some(a.attrs)),
            Err(e) if introuvable(&e) => Ok(None),
            Err(e) => Err(self.erreur(&format!("lecture des attributs de {p}"), &e)),
        }
    }

    /// Ouvre un fichier du serveur ; renvoie le descripteur.
    fn ouvrir_fichier(
        &mut self,
        p: &str,
        drapeaux: OpenFlags,
    ) -> std::result::Result<String, ErreurEmplacement> {
        let q = p.to_string();
        match self.requete(|s| {
            let q = q.clone();
            async move { s.open(q, drapeaux, FileAttributes::empty()).await }
        })? {
            Ok(h) => Ok(h.handle),
            Err(e) => Err(self.erreur(&format!("ouverture de {p}"), &e)),
        }
    }

    fn fermer(&mut self, handle: &str) -> std::result::Result<(), ErreurSftp> {
        let h = handle.to_string();
        match &self.cnx {
            Some(c) => c.executer(|s| async move { s.close(h).await }).map(|_| ()),
            None => Ok(()),
        }
    }

    /// Envoie `source` dans le temporaire `p` à partir de `depart`, avec
    /// reprise après coupure. Renvoie la taille finale, les reconnexions et
    /// la position de la première reprise (0 : aucune).
    fn envoyer(
        &mut self,
        p: &str,
        source: &mut dyn Source,
        depart: u64,
    ) -> std::result::Result<(u64, u32, u64), ErreurEmplacement> {
        let mut position = depart;
        let mut reconnexions = 0u32;
        let mut premiere_reprise = 0u64;
        loop {
            let drapeaux = if position == 0 {
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE
            } else {
                OpenFlags::WRITE | OpenFlags::CREATE
            };
            let handle = self.ouvrir_fichier(p, drapeaux)?;
            let resultat = match &self.cnx {
                Some(c) => envoyer_pipeline(c, &handle, source, position),
                None => Err(Envoi::Coupure(0)),
            };
            match resultat {
                Ok(fin) => {
                    if let Err(e) = self.fermer(&handle) {
                        if est_coupure(&e) {
                            self.reconnecter()?;
                        } else {
                            return Err(self.erreur(&format!("fermeture de {p}"), &e));
                        }
                    }
                    return Ok((fin, reconnexions, premiere_reprise));
                }
                Err(Envoi::Source(m)) => {
                    let _ = self.fermer(&handle);
                    return Err(ErreurEmplacement::simple(format!(
                        "lecture de la source : {m}"
                    )));
                }
                Err(Envoi::Serveur(e)) => {
                    let _ = self.fermer(&handle);
                    return Err(self.erreur(&format!("écriture de {p}"), &e));
                }
                Err(Envoi::Coupure(envoye)) => {
                    // Reconnexion (fatale si impossible), puis position
                    // confirmée par la taille du temporaire.
                    self.reconnecter()?;
                    if !self.reprise || reconnexions >= self.params.essais {
                        return Err(ErreurEmplacement::simple(format!(
                            "{p} : transfert coupé après {envoye} octets, {reconnexions} \
                             reprise(s)"
                        )));
                    }
                    reconnexions += 1;
                    let taille = self.lstat(p)?.and_then(|a| a.size).unwrap_or(0);
                    position = taille.min(envoye);
                    if premiere_reprise == 0 {
                        premiere_reprise = position.max(1);
                    }
                    source.repositionner(position).map_err(|x| {
                        ErreurEmplacement::simple(format!("reprise de la source : {x}"))
                    })?;
                }
            }
        }
    }

    /// Position de reprise d'un temporaire laissé par une exécution
    /// précédente (contrôle de recouvrement) ; 0 : on recommence.
    fn position_reprise(
        &mut self,
        tmp: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        autorisee: bool,
    ) -> std::result::Result<u64, ErreurEmplacement> {
        let lu =
            |x: std::io::Error| ErreurEmplacement::simple(format!("lecture de la source : {x}"));
        if !(autorisee && self.reprise) {
            return Ok(0);
        }
        let Some(n) = self
            .lstat(tmp)?
            .filter(|a| nature(a) == Some(NatureElement::Fichier))
            .and_then(|a| a.size)
        else {
            return Ok(0);
        };
        if n == 0 || n >= meta.taille {
            return Ok(0);
        }
        let k = n.min(RECOUVREMENT_MAX);
        let mut attendu = vec![0u8; k as usize];
        source.repositionner(n - k).map_err(lu)?;
        source.read_exact(&mut attendu).map_err(lu)?;
        let mut serveur = Vec::with_capacity(k as usize);
        {
            let mut l = self.lecture_serveur(tmp, n - k)?;
            l.by_ref()
                .take(k)
                .read_to_end(&mut serveur)
                .map_err(|x| ErreurEmplacement::simple(format!("relecture de {tmp} : {x}")))?;
        }
        Ok(if serveur == attendu { n } else { 0 })
    }

    fn lecture_serveur(
        &mut self,
        p: &str,
        position: u64,
    ) -> std::result::Result<LectureSftp<'_>, ErreurEmplacement> {
        let handle = self.ouvrir_fichier(p, OpenFlags::READ)?;
        Ok(LectureSftp {
            e: self,
            chemin: p.to_string(),
            handle: Some(handle),
            position,
            tampon: VecDeque::new(),
            fin: false,
            reprises: 0,
        })
    }

    /// Pose la date `mtime` sur `p` (`SETSTAT`). `Ok(false)` : refusé
    /// (désormais plus tenté).
    fn setstat_date(
        &mut self,
        p: &str,
        mtime: i64,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        if self.dates_refusees {
            return Ok(false);
        }
        let Ok(t) = u32::try_from(mtime) else {
            return Ok(false);
        };
        let q = p.to_string();
        let attrs = FileAttributes {
            atime: Some(t),
            mtime: Some(t),
            ..FileAttributes::empty()
        };
        match self.requete(|s| {
            let (q, a) = (q.clone(), attrs.clone());
            async move { s.setstat(q, a).await }
        })? {
            Ok(_) => Ok(true),
            Err(e) => {
                self.refuser_dates(format!(
                    "le serveur refuse la pose des dates ({}) : comparaison par la table des dates",
                    self.masquer(&e.to_string())
                ));
                Ok(false)
            }
        }
    }

    fn refuser_dates(&mut self, message: String) {
        if !self.dates_refusees {
            self.messages.push(message);
        }
        self.dates_refusees = true;
        self.dates_exactes = false;
    }

    /// Contrôle par relecture de la date posée.
    fn controler_date(&mut self, relue: Option<u32>, voulue: i64) -> bool {
        let Some(r) = relue else {
            self.refuser_dates(
                "le serveur ne donne pas la date des fichiers : comparaison par la table des dates"
                    .into(),
            );
            return false;
        };
        let ecart = i64::from(r) - voulue;
        if ecart.abs() <= TOLERANCE_DATE_S {
            if !self.dates_refusees {
                self.dates_exactes = true;
            }
            true
        } else {
            let mut m = format!(
                "le serveur n'a pas conservé la date posée (écart de {ecart} s) : comparaison \
                 par la table des dates"
            );
            if ecart.abs() >= 3600 - TOLERANCE_DATE_S
                && (ecart.abs() + TOLERANCE_DATE_S) % 3600 <= 2 * TOLERANCE_DATE_S
            {
                m.push_str(" ; serveur en heure locale ?");
            }
            self.refuser_dates(m);
            false
        }
    }

    /// Liste d'un dossier ; `coupures` : coupures déjà subies par cette liste
    /// (bornées par `essais`, voir [`Self::coupure_de_trop`]).
    fn lister_dossier_essai(
        &mut self,
        chemin: &str,
        coupures: u32,
    ) -> std::result::Result<Vec<ElementDistant>, ErreurEmplacement> {
        let relatif = chemin.trim_matches('/').to_string();
        let p = self.chemin(&relatif)?;
        let q = p.clone();
        let handle = match self.requete(|s| {
            let q = q.clone();
            async move { s.opendir(q).await }
        })? {
            Ok(h) => h.handle,
            Err(e) if introuvable(&e) && relatif.is_empty() => return Ok(Vec::new()),
            Err(e) => return Err(self.erreur(&format!("liste de {p}"), &e)),
        };
        let mut brutes = Vec::new();
        loop {
            let Some(c) = &self.cnx else {
                return Err(self.perte());
            };
            let h = handle.clone();
            match c.executer(|s| async move { s.readdir(h).await }) {
                Ok(n) => brutes.extend(n.files),
                Err(e) if code(&e) == Some(StatusCode::Eof) => break,
                Err(e) if est_coupure(&e) => {
                    // Liste recommencée après la reconnexion (bornée).
                    self.coupure_de_trop(coupures + 1, &e)?;
                    self.reconnecter()?;
                    return self.lister_dossier_essai(chemin, coupures + 1);
                }
                Err(e) => {
                    let _ = self.fermer(&handle);
                    return Err(self.erreur(&format!("liste de {p}"), &e));
                }
            }
        }
        let _ = self.fermer(&handle);
        let mut elements = Vec::with_capacity(brutes.len());
        for f in brutes {
            if f.filename == "." || f.filename == ".." {
                continue;
            }
            let mut attrs = f.attrs;
            if attrs.permissions.is_none() {
                if let Some(a) = self.lstat(&joindre(&p, &f.filename))? {
                    attrs = a;
                }
            }
            let nature = nature(&attrs).unwrap_or(NatureElement::Autre);
            let nom = if self.traduire {
                noms::traduire(&f.filename)
            } else {
                f.filename
            };
            let rel = joindre(&relatif, &nom);
            match nature {
                NatureElement::Dossier => {
                    self.noter_nature(rel.trim_start_matches('/'), Some(true))
                }
                NatureElement::Fichier => {
                    self.noter_nature(rel.trim_start_matches('/'), Some(false))
                }
                _ => {}
            }
            elements.push(ElementDistant {
                nom,
                nature,
                taille: if nature == NatureElement::Fichier {
                    attrs.size.unwrap_or(0)
                } else {
                    0
                },
                mtime: attrs.mtime.map(i64::from),
                date_approx: false,
                date_au_jour: false,
            });
        }
        Ok(elements)
    }

    fn noter_nature(&mut self, relatif: &str, dossier: Option<bool>) {
        let k = relatif.trim_matches('/').to_string();
        match dossier {
            Some(d) => {
                self.natures.insert(k, d);
            }
            None => {
                let prefixe = format!("{k}/");
                self.natures
                    .retain(|c, _| *c != k && !c.starts_with(&prefixe));
            }
        }
    }
}

/// Échec d'un envoi en pipeline.
enum Envoi {
    /// Coupure : octets envoyés jusque-là (position atteinte par la source).
    Coupure(u64),
    Serveur(ErreurSftp),
    Source(String),
}

/// Écrit la source à partir de `depart`, 16 requêtes de 32 Kio en vol.
///
/// La source est lue HORS du `block_on` : elle peut être elle-même une lecture
/// SFTP (copie d'un serveur SFTP à un autre), qui fait son propre `block_on`
/// sur un autre runtime ; l'imbriquer paniquerait (« Cannot start a runtime
/// from within a runtime »). Les écritures sont lancées sur le runtime de la
/// connexion (`Runtime::spawn`) et progressent pendant chaque attente : le
/// pipeline est conservé.
fn envoyer_pipeline(
    c: &Connexion,
    handle: &str,
    source: &mut dyn Source,
    depart: u64,
) -> std::result::Result<u64, Envoi> {
    type Tache = tokio::task::JoinHandle<std::result::Result<(), ErreurSftp>>;
    let abandonner = |en_vol: &VecDeque<Tache>| {
        for t in en_vol {
            t.abort();
        }
    };
    let mut position = depart;
    let mut en_vol: VecDeque<Tache> = VecDeque::new();
    let mut fin_source = false;
    loop {
        // Lecture synchrone des blocs suivants (aucun runtime actif ici).
        while !fin_source && en_vol.len() < EN_VOL {
            let mut bloc = vec![0u8; BLOC];
            let mut n = 0;
            while n < BLOC {
                match source.read(&mut bloc[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => {
                        abandonner(&en_vol);
                        return Err(Envoi::Source(e.to_string()));
                    }
                }
            }
            if n < BLOC {
                fin_source = true;
            }
            if n == 0 {
                break;
            }
            bloc.truncate(n);
            let (s, h, off) = (c.sftp.clone(), handle.to_string(), position);
            position += n as u64;
            en_vol.push_back(c.rt.spawn(async move { s.write(h, off, bloc).await.map(|_| ()) }));
        }
        let Some(t) = en_vol.pop_front() else {
            return Ok(position);
        };
        // Attente de la plus ancienne écriture ; les autres avancent.
        let r = c.rt.block_on(connexion::attendre(&c.ssh, async {
            t.await
                .unwrap_or_else(|_| Err(ErreurSftp::UnexpectedBehavior("tâche".into())))
        }));
        if let Err(e) = r {
            abandonner(&en_vol);
            return Err(if est_coupure(&e) {
                Envoi::Coupure(position)
            } else {
                Envoi::Serveur(e)
            });
        }
    }
}

/// Lecture d'un fichier du serveur en pipeline, avec reprise après coupure.
struct LectureSftp<'a> {
    e: &'a mut EmplacementSftp,
    chemin: String,
    handle: Option<String>,
    /// Position du prochain octet à lire sur le serveur.
    position: u64,
    tampon: VecDeque<u8>,
    fin: bool,
    reprises: u32,
}

impl LectureSftp<'_> {
    fn remplir(&mut self) -> std::io::Result<()> {
        loop {
            let handle = match &self.handle {
                Some(h) => h.clone(),
                None => {
                    let h = self
                        .e
                        .ouvrir_fichier(&self.chemin, OpenFlags::READ)
                        .map_err(|x| std::io::Error::other(x.message))?;
                    self.handle = Some(h.clone());
                    h
                }
            };
            let Some(c) = &self.e.cnx else {
                return Err(std::io::Error::other(self.e.perte().message));
            };
            match lire_pipeline(c, &handle, self.position) {
                Ok((donnees, fin)) => {
                    self.position += donnees.len() as u64;
                    self.tampon.extend(donnees);
                    self.fin = fin;
                    return Ok(());
                }
                Err(e) if est_coupure(&e) => {
                    self.handle = None;
                    if self.reprises >= self.e.params.essais {
                        let _ = self.e.reconnecter();
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            format!("{} : lecture coupée", self.chemin),
                        ));
                    }
                    self.reprises += 1;
                    self.e
                        .reconnecter()
                        .map_err(|x| std::io::Error::other(x.message))?;
                }
                Err(e) => {
                    return Err(std::io::Error::other(
                        self.e.masquer(&format!("lecture de {} : {e}", self.chemin)),
                    ))
                }
            }
        }
    }
}

/// Lit jusqu'à 16 blocs à partir de `position` ; renvoie les octets
/// contigus reçus et la fin de fichier.
fn lire_pipeline(
    c: &Connexion,
    handle: &str,
    position: u64,
) -> std::result::Result<(Vec<u8>, bool), ErreurSftp> {
    let ssh = &c.ssh;
    let sftp = c.sftp.clone();
    c.rt.block_on(async {
        let taches: Vec<_> = (0..EN_VOL)
            .map(|k| {
                let (s, h) = (sftp.clone(), handle.to_string());
                let off = position + (k * BLOC) as u64;
                tokio::spawn(async move { s.read(h, off, BLOC as u32).await })
            })
            .collect();
        let mut sortie = Vec::new();
        let mut arret = false;
        let mut fin = false;
        let mut erreur = None;
        for t in taches {
            let r = connexion::attendre(ssh, async {
                t.await
                    .unwrap_or_else(|_| Err(ErreurSftp::UnexpectedBehavior("tâche".into())))
            })
            .await;
            if arret {
                continue;
            }
            match r {
                Ok(d) => {
                    let court = d.data.len() < BLOC;
                    sortie.extend_from_slice(&d.data);
                    if court {
                        // Lecture courte : la suite n'est plus contiguë.
                        arret = true;
                        fin = d.data.is_empty();
                    }
                }
                Err(e) if code(&e) == Some(StatusCode::Eof) => {
                    arret = true;
                    fin = true;
                }
                Err(e) => {
                    arret = true;
                    if est_coupure(&e) {
                        // Les octets déjà reçus sont gardés ; la coupure sera
                        // vue à l'appel suivant.
                        if sortie.is_empty() {
                            erreur = Some(e);
                        }
                    } else {
                        erreur = Some(e);
                    }
                }
            }
        }
        match erreur {
            Some(e) => Err(e),
            None => Ok((sortie, fin)),
        }
    })
}

impl Read for LectureSftp<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.tampon.is_empty() && !self.fin {
            self.remplir()?;
        }
        let n = buf.len().min(self.tampon.len());
        for (b, o) in buf.iter_mut().zip(self.tampon.drain(..n)) {
            *b = o;
        }
        Ok(n)
    }
}

impl Source for LectureSftp<'_> {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        self.position = position;
        self.tampon.clear();
        self.fin = false;
        Ok(())
    }
}

impl Drop for LectureSftp<'_> {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = self.e.fermer(&h);
        }
    }
}

impl Emplacement for EmplacementSftp {
    fn description(&self) -> String {
        self.params.cible.description()
    }

    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan> {
        syncrust_core::distant::scan::parcourir_arborescence(self, filtre)
    }

    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        self.refuser_si_simulation("création de dossier")?;
        let p = self.chemin(chemin)?;
        self.creer_dossiers_serveur(&p)?;
        self.noter_nature(chemin, Some(true));
        Ok(())
    }

    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        self.refuser_si_simulation("écriture")?;
        let chemin = chemin.trim_matches('/');
        if chemin.is_empty() {
            return Err(ErreurEmplacement::simple(
                "écriture de la racine impossible",
            ));
        }
        let final_ = self.chemin(chemin)?;
        let tmp_rel = format!("{chemin}{SUFFIXE_TEMPORAIRE}");
        let tmp = self.chemin(&tmp_rel)?;
        let version = match &options.version {
            Some(v) => Some((v.trim_matches('/').to_string(), self.chemin(v)?)),
            None => None,
        };
        let reconnexions_avant = self.reconnexions;
        // Parents créés au besoin.
        let parent_serveur = self.chemin(parent(chemin))?;
        self.creer_dossiers_serveur(&parent_serveur)?;
        let existe = match self.lstat(&final_)? {
            None => false,
            Some(a) if nature(&a) == Some(NatureElement::Fichier) => true,
            Some(_) => {
                return Err(ErreurEmplacement::simple(format!(
                    "{chemin} existe et n'est pas un fichier"
                )))
            }
        };
        // 1. Temporaire complet (repris si autorisé et recouvrement juste).
        let depart = self.position_reprise(&tmp, source, meta, options.reprise_autorisee)?;
        source
            .repositionner(depart)
            .map_err(|x| ErreurEmplacement::simple(format!("lecture de la source : {x}")))?;
        let (octets, _, reprise_interne) = self.envoyer(&tmp, source, depart)?;
        let repris_depuis = if depart > 0 { depart } else { reprise_interne };
        // 2. Date posée sur le temporaire, puis relue avec la taille.
        let voulue = secondes(meta.mtime);
        let tentee = self.setstat_date(&tmp, voulue)?;
        let attrs = self.lstat(&tmp)?.ok_or_else(|| {
            ErreurEmplacement::simple(format!("{tmp_rel} : temporaire disparu après l'envoi"))
        })?;
        if attrs.size != Some(octets) {
            let _ = self.supprimer_fichier(&tmp);
            return Err(ErreurEmplacement::simple(format!(
                "{tmp_rel} : taille sur le serveur ({:?}) différente des {octets} octets envoyés",
                attrs.size
            )));
        }
        let date_posee = tentee && self.controler_date(attrs.mtime, voulue);
        // 3. Version, renommage écrasant ou mise de côté.
        let mut ancien: Option<String> = None;
        let mut mise_de_cote = false;
        if existe {
            if let Some((v_rel, v)) = &version {
                let pv = self.chemin(parent(v_rel))?;
                let r = self
                    .creer_dossiers_serveur(&pv)
                    .and_then(|_| match self.lstat(v)? {
                        Some(_) => Err(ErreurEmplacement::simple(format!(
                            "{v_rel} existe déjà : version non créée"
                        ))),
                        None => self.renommer_brut(&final_, v),
                    });
                if let Err(x) = r {
                    let _ = self.supprimer_fichier(&tmp);
                    return Err(x);
                }
                ancien = Some(v.clone());
            } else if !(self.posix_rename && self.renommer_ecrasant(&tmp, &final_, octets)?) {
                let m = self.chemin(&format!("{chemin}{SUFFIXE_MISE_DE_COTE}"))?;
                if self.lstat(&m)?.is_some() {
                    self.supprimer_fichier(&m)?;
                }
                self.renommer_brut(&final_, &m)?;
                ancien = Some(m);
                mise_de_cote = true;
            } else {
                // Remplacé atomiquement : rien d'autre à faire.
                self.noter_nature(chemin, Some(false));
                return Ok(Ecriture {
                    octets,
                    version: None,
                    repris_depuis,
                    reconnexions: self.reconnexions - reconnexions_avant,
                    date_posee,
                });
            }
        }
        // 4. Renommage final ; en cas d'échec, l'ancien contenu revient.
        if let Err(x) = self.renommer_brut(&tmp, &final_) {
            if x.fatale {
                return Err(x);
            }
            let _ = self.supprimer_fichier(&tmp);
            if let Some(a) = &ancien {
                if let Err(y) = self.renommer_brut(a, &final_) {
                    return Err(ErreurEmplacement {
                        fatale: y.fatale,
                        message: format!(
                            "{chemin} : renommage final impossible ({x}), et l'ancien contenu \
                             n'a pas pu être remis en place : il est dans {a} ({y})"
                        ),
                    });
                }
            }
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : renommage final impossible ({x}), ancien contenu conservé"
            )));
        }
        // 5. Suppression de la mise de côté.
        if mise_de_cote {
            if let Some(m) = &ancien {
                if let Err(e) = self.supprimer_fichier(m) {
                    // Le nouveau contenu est en place : la mise de côté
                    // restante sera supprimée au prochain passage.
                    if e.fatale {
                        return Err(e);
                    }
                    let desc = self.params.cible.description();
                    self.signalements.push(format!(
                        "{desc} : mise de côté de {chemin} non supprimée : {e}"
                    ));
                }
            }
        }
        self.noter_nature(chemin, Some(false));
        Ok(Ecriture {
            octets,
            // Version demandée mais fichier final absent : rien de déplacé.
            version: version.filter(|_| existe).map(|(v, _)| PathBuf::from(v)),
            repris_depuis,
            reconnexions: self.reconnexions - reconnexions_avant,
            date_posee,
        })
    }

    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        self.refuser_si_simulation("suppression")?;
        let p = self.chemin(chemin)?;
        let attrs = self
            .lstat(&p)?
            .ok_or_else(|| ErreurEmplacement::simple(format!("{chemin} : introuvable")))?;
        let dossier = nature(&attrs) == Some(NatureElement::Dossier);
        if est_dossier && !dossier {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} n'est pas un dossier"
            )));
        }
        if dossier {
            let q = p.clone();
            if let Err(e) = self.requete(|s| {
                let q = q.clone();
                async move { s.rmdir(q).await }
            })? {
                if !(introuvable(&e) && self.lstat(&p)?.is_none()) {
                    return Err(self.erreur(
                        &format!("suppression du dossier {chemin} (dossier non vide ?)"),
                        &e,
                    ));
                }
            }
        } else {
            self.supprimer_fichier(&p)?;
        }
        self.noter_nature(chemin, None);
        Ok(None)
    }

    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String> {
        for m in self.messages.drain(..) {
            journal.avertissement(&m);
        }
        Ok(())
    }

    fn abandonner(&mut self) {}

    fn prendre_avertissements(&mut self) -> Vec<String> {
        std::mem::take(&mut self.signalements)
    }

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        self.natures.get(chemin.trim_matches('/')).copied()
    }

    fn capacites(&self) -> Capacites {
        Capacites {
            lecture: true,
            dates_exactes: self.dates_exactes,
            renommage_ecrasant: self.posix_rename,
            reprise: self.reprise,
            versions_internes: false,
        }
    }

    fn lister_dossier(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Vec<ElementDistant>, ErreurEmplacement> {
        self.lister_dossier_essai(chemin, 0)
    }

    fn lire_element(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Option<ElementDistant>, ErreurEmplacement> {
        let relatif = chemin.trim_matches('/');
        if relatif.is_empty() {
            return Ok(None);
        }
        let p = self.chemin(relatif)?;
        let Some(attrs) = self.lstat(&p)? else {
            return Ok(None);
        };
        let nature = nature(&attrs).unwrap_or(NatureElement::Autre);
        Ok(Some(ElementDistant {
            nom: relatif
                .rsplit_once('/')
                .map_or(relatif, |(_, n)| n)
                .to_string(),
            nature,
            taille: if nature == NatureElement::Fichier {
                attrs.size.unwrap_or(0)
            } else {
                0
            },
            mtime: attrs.mtime.map(i64::from),
            date_approx: false,
            date_au_jour: false,
        }))
    }

    fn nom_intransposable(&self, nom: &str) -> Option<(String, String)> {
        (self.traduire && noms::retraduire(nom).is_none())
            .then(|| (noms::refus(nom), noms::traduire(nom)))
    }

    fn racine_absente(&mut self) -> std::result::Result<bool, ErreurEmplacement> {
        // `stat` : la racine peut être un lien ; seul `NoSuchFile` prouve
        // l'absence (une autre erreur est rendue telle quelle).
        let base = self.base.clone();
        Ok(self.lstat_suivi(&base)?.is_none())
    }

    fn ouvrir_lecture(
        &mut self,
        chemin: &str,
        position: u64,
    ) -> std::result::Result<Box<dyn Source + '_>, ErreurEmplacement> {
        let p = self.chemin(chemin)?;
        Ok(Box::new(self.lecture_serveur(&p, position)?))
    }

    fn renommer(&mut self, de: &str, vers: &str) -> std::result::Result<(), ErreurEmplacement> {
        self.refuser_si_simulation("renommage")?;
        let (a, b) = (self.chemin(de)?, self.chemin(vers)?);
        if self.lstat(&b)?.is_some() {
            return Err(ErreurEmplacement::simple(format!(
                "{vers} existe déjà : renommage refusé (jamais d'écrasement)"
            )));
        }
        // SSH_FXP_RENAME n'écrase pas (protocole v3) ; jamais posix-rename ici.
        self.renommer_brut(&a, &b)?;
        let nature = self.natures.get(de.trim_matches('/')).copied();
        self.noter_nature(de, None);
        if let Some(n) = nature {
            self.noter_nature(vers, Some(n));
        }
        Ok(())
    }

    fn poser_date(
        &mut self,
        chemin: &str,
        mtime: SystemTime,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        self.refuser_si_simulation("pose de date")?;
        let p = self.chemin(chemin)?;
        let voulue = secondes(mtime);
        if !self.setstat_date(&p, voulue)? {
            return Ok(false);
        }
        let relue = self.lstat(&p)?.and_then(|a| a.mtime);
        Ok(self.controler_date(relue, voulue))
    }

    fn taille(&mut self, chemin: &str) -> std::result::Result<Option<u64>, ErreurEmplacement> {
        let p = self.chemin(chemin)?;
        match self.lstat(&p)? {
            None => Ok(None),
            Some(a) if nature(&a) == Some(NatureElement::Fichier) => Ok(Some(a.size.unwrap_or(0))),
            Some(_) => Err(ErreurEmplacement::simple(format!(
                "{chemin} n'est pas un fichier"
            ))),
        }
    }

    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        let mut messages = Vec::new();
        if self.sans_ecriture {
            return messages;
        }
        for m in chemins {
            let m = m.trim_matches('/');
            let Some(x) = m.strip_suffix(SUFFIXE_MISE_DE_COTE) else {
                continue;
            };
            let resultat = (|| -> std::result::Result<String, ErreurEmplacement> {
                let (pm, px) = (self.chemin(m)?, self.chemin(x)?);
                if self.lstat(&px)?.is_some() {
                    self.supprimer_fichier(&pm)?;
                    Ok(format!("reste d'une exécution interrompue supprimé : {m}"))
                } else {
                    self.renommer_brut(&pm, &px)?;
                    Ok(format!(
                        "ancien contenu de {x} restauré (exécution interrompue)"
                    ))
                }
            })();
            let message = match resultat {
                Ok(t) => t,
                Err(e) if e.fatale => {
                    messages.push(e.message);
                    break;
                }
                Err(e) => format!("restauration de {x} impossible : {e}"),
            };
            j.avertissement(&message);
            messages.push(message);
        }
        messages
    }
}
