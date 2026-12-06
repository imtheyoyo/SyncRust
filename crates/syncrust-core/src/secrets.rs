//! Secrets (identifiants réseau, mots de passe d'archive) et coffre chiffré.
//!
//! # Deux protections, au choix par profil (`secrets.protection`)
//!
//! - [`Protection::FichierCle`] (défaut) : coffre `coffre.toml` déverrouillé par
//!   un fichier-clé `coffre.cle` (32 octets aléatoires) rangé à côté, dans
//!   `data\secrets\`. Le fichier-clé est créé au premier enregistrement d'un
//!   secret (jamais à la simple ouverture : une simulation n'écrit rien).
//!   Portable, et les tâches planifiées tournent sans saisie. Qui copie tout le
//!   dossier obtient aussi les mots de passe ; sous Unix le fichier-clé est en
//!   mode 0600, sous Windows il hérite des droits du dossier `data\`.
//! - [`Protection::MotDePasse`] : coffre `coffre-maitre.toml`, clé dérivée d'un
//!   mot de passe maître par Argon2id (sel aléatoire de 16 octets stocké dans
//!   l'en-tête ; paramètres par défaut : 64 Mio, 3 passes, 1 voie, supérieurs au
//!   minimum recommandé de 19 Mio / 2 passes). Le mot de passe maître n'est
//!   jamais écrit : il vient de la variable d'environnement
//!   [`VARIABLE_MOT_DE_PASSE_MAITRE`] ou d'une saisie (CLI).
//!
//! # Format (version 1)
//!
//! Fichier TOML : en-tête (`format`, `version`, `protection`, `[kdf]` pour le
//! mot de passe maître), un bloc `[verification]` (valeur connue chiffrée, qui
//! distingue « mauvaise clé » d'« entrée altérée ») puis une table `[entrees]`.
//! Chaque entrée est chiffrée en AES-256-GCM avec un nonce aléatoire de 12
//! octets qui lui est propre ; le texte clair est `utilisateur\0mot_de_passe` ;
//! les données authentifiées (AAD) lient l'entrée à la version et à son nom (une
//! entrée recopiée sous un autre nom est refusée). Nonces et chiffrés sont en
//! hexadécimal. L'écriture est atomique (fichier temporaire, synchronisation,
//! renommage). Une version supérieure à 1 est refusée avec un message clair.
//!
//! Invariants : un mot de passe n'apparaît JAMAIS dans un journal, un rapport,
//! un message d'erreur ni la sortie MCP ; [`Secret`] n'implémente ni
//! `Serialize` ni un `Debug` qui le montre, et son mot de passe est effacé de
//! la mémoire à la destruction (`zeroize`) ; aucune erreur ne cite de valeur.

use crate::erreur::{Erreur, Result};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
pub use zeroize::Zeroizing;

/// Variable d'environnement qui porte le mot de passe maître (mode
/// [`Protection::MotDePasse`]). Retirée de l'environnement des programmes
/// « avant » et « après ».
pub const VARIABLE_MOT_DE_PASSE_MAITRE: &str = "SYNCRUST_MOT_DE_PASSE_MAITRE";
/// Coffre en mode fichier-clé.
pub const FICHIER_COFFRE: &str = "coffre.toml";
/// Fichier-clé (32 octets aléatoires) du mode fichier-clé.
pub const FICHIER_CLE: &str = "coffre.cle";
/// Coffre en mode mot de passe maître.
pub const FICHIER_COFFRE_MAITRE: &str = "coffre-maitre.toml";
/// Sous-dossier de `data\` qui contient les coffres.
pub const SOUS_DOSSIER_SECRETS: &str = "secrets";

const FORMAT: &str = "syncrust-coffre";
const VERSION: u32 = 1;
/// Taille maximale acceptée pour un fichier de coffre (protège la mémoire).
const TAILLE_MAX_COFFRE: u64 = 4 * 1024 * 1024;
const TAILLE_CLE: usize = 32;
const TAILLE_NONCE: usize = 12;
const TAILLE_SEL: usize = 16;
const TAILLE_MAX_NOM: usize = 256;
const TEXTE_VERIFICATION: &[u8] = b"syncrust-coffre-ok";

/// Identifiant et mot de passe.
pub struct Secret {
    utilisateur: String,
    mot_de_passe: Zeroizing<String>,
}

impl Secret {
    pub fn nouveau(u: &str, mdp: &str) -> Secret {
        Secret {
            utilisateur: u.to_string(),
            mot_de_passe: Zeroizing::new(mdp.to_string()),
        }
    }

    /// Nom d'utilisateur (non secret : il peut être journalisé).
    pub fn utilisateur(&self) -> &str {
        &self.utilisateur
    }

    /// Mot de passe : à ne transmettre qu'à l'API qui en a besoin, jamais à un
    /// message ni à un journal.
    pub fn mot_de_passe(&self) -> &str {
        &self.mot_de_passe
    }
}

impl Clone for Secret {
    fn clone(&self) -> Self {
        Secret::nouveau(&self.utilisateur, &self.mot_de_passe)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secret")
            .field("utilisateur", &self.utilisateur)
            .field("mot_de_passe", &"<masqué>")
            .finish()
    }
}

/// Protection d'un coffre sur disque.
pub enum Protection {
    /// Clé aléatoire de 32 octets rangée à côté du coffre (`coffre.cle`).
    FichierCle,
    /// Clé dérivée (Argon2id) d'un mot de passe maître.
    MotDePasse(Zeroizing<String>),
}

impl fmt::Debug for Protection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Protection::FichierCle => f.write_str("FichierCle"),
            Protection::MotDePasse(_) => f.write_str("MotDePasse(<masqué>)"),
        }
    }
}

/// Paramètres Argon2id du mode mot de passe maître. Ils sont écrits dans
/// l'en-tête du coffre : un coffre existant garde les siens, ce qui permet de
/// renforcer les valeurs par défaut sans rendre un coffre illisible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParametresKdf {
    /// Mémoire, en Kio.
    pub m_kib: u32,
    /// Nombre de passes.
    pub t: u32,
    /// Degré de parallélisme.
    pub p: u32,
}

impl Default for ParametresKdf {
    /// Argon2id version 0x13, 64 Mio, 3 passes, 1 voie (environ 0,2 s sur un
    /// poste récent) : au-dessus du minimum recommandé (19 Mio, 2 passes).
    fn default() -> Self {
        ParametresKdf {
            m_kib: 64 * 1024,
            t: 3,
            p: 1,
        }
    }
}

impl ParametresKdf {
    /// Refuse les valeurs qu'un fichier altéré pourrait imposer pour épuiser la
    /// mémoire ou le temps (1 Gio, 64 passes, 16 voies au plus).
    fn verifier(&self) -> Result<()> {
        let ok = (1..=16).contains(&self.p)
            && self.m_kib >= 8 * self.p
            && self.m_kib <= 1024 * 1024
            && (1..=64).contains(&self.t);
        if ok {
            Ok(())
        } else {
            Err(Erreur::Secret(
                "paramètres de dérivation de clé du coffre hors limites (coffre altéré ?)".into(),
            ))
        }
    }
}

/// Entrée chiffrée telle qu'elle est écrite dans le fichier.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EntreeChiffree {
    /// Nonce de 12 octets, en hexadécimal.
    nonce: String,
    /// Texte chiffré suivi de l'étiquette d'authentification, en hexadécimal.
    donnees: String,
}

/// En-tête de dérivation de clé (mode mot de passe maître).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EnteteKdf {
    algorithme: String,
    /// Sel aléatoire, en hexadécimal.
    sel: String,
    #[serde(flatten)]
    parametres: ParametresKdf,
}

/// Contenu d'un fichier de coffre (format version 1).
#[derive(Debug, Serialize, Deserialize)]
struct FichierCoffre {
    format: String,
    version: u32,
    /// `fichier_cle` ou `mot_de_passe`.
    protection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kdf: Option<EnteteKdf>,
    verification: EntreeChiffree,
    #[serde(default)]
    entrees: BTreeMap<String, EntreeChiffree>,
}

const PROTECTION_FICHIER_CLE: &str = "fichier_cle";
const PROTECTION_MOT_DE_PASSE: &str = "mot_de_passe";

/// Comment la clé du coffre est obtenue (et réécrite à l'enregistrement).
enum ModeCle {
    FichierCle {
        /// Le fichier-clé n'existe pas encore : il sera créé au premier enregistrement.
        a_creer: bool,
    },
    MotDePasse {
        sel: [u8; TAILLE_SEL],
        kdf: ParametresKdf,
    },
}

/// Persistance d'un coffre ouvert sur disque.
struct Persistance {
    dossier: PathBuf,
    cle: Zeroizing<[u8; TAILLE_CLE]>,
    mode: ModeCle,
}

impl Persistance {
    fn fichier_coffre(&self) -> PathBuf {
        match self.mode {
            ModeCle::FichierCle { .. } => self.dossier.join(FICHIER_COFFRE),
            ModeCle::MotDePasse { .. } => self.dossier.join(FICHIER_COFFRE_MAITRE),
        }
    }
}

/// Ensemble de secrets nommés, éventuellement adossé à un coffre chiffré.
pub struct Coffre {
    secrets: BTreeMap<String, Secret>,
    persistance: Option<Persistance>,
}

impl Default for Coffre {
    fn default() -> Self {
        Coffre::en_memoire()
    }
}

impl fmt::Debug for Coffre {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Coffre")
            .field("noms", &self.secrets.keys().collect::<Vec<_>>())
            .field("sur_disque", &self.persistance.is_some())
            .finish()
    }
}

impl Coffre {
    /// Coffre vide, jamais écrit sur disque (tests, serveur MCP sans coffre).
    pub fn en_memoire() -> Coffre {
        Coffre {
            secrets: BTreeMap::new(),
            persistance: None,
        }
    }

    /// Ouvre (ou prépare) le coffre chiffré du `dossier` (`data\secrets\`).
    ///
    /// L'ouverture n'écrit JAMAIS rien : si le coffre n'existe pas, un coffre
    /// vide est renvoyé, et le fichier-clé et le coffre ne sont créés qu'au
    /// premier [`Coffre::definir`]. Erreurs claires : fichier-clé manquant ou
    /// invalide, mauvais mot de passe maître, coffre altéré, coffre d'une
    /// autre protection, version inconnue.
    pub fn ouvrir(dossier: &Path, p: Protection) -> Result<Coffre> {
        Coffre::ouvrir_avec(dossier, p, ParametresKdf::default())
    }

    /// Comme [`Coffre::ouvrir`], avec les paramètres Argon2id à employer pour
    /// un NOUVEAU coffre en mot de passe maître (un coffre existant garde ceux
    /// de son en-tête). Sert aux tests, qui n'ont pas besoin de 64 Mio.
    pub fn ouvrir_avec(
        dossier: &Path,
        p: Protection,
        kdf_nouveau: ParametresKdf,
    ) -> Result<Coffre> {
        match p {
            Protection::FichierCle => ouvrir_fichier_cle(dossier),
            Protection::MotDePasse(mdp) => ouvrir_mot_de_passe(dossier, &mdp, kdf_nouveau),
        }
    }

    /// Secret nommé. Erreur « introuvable » sans jamais citer de valeur.
    pub fn lire(&self, nom: &str) -> Result<&Secret> {
        self.secrets
            .get(nom)
            .ok_or_else(|| Erreur::Secret(format!("secret « {nom} » introuvable dans le coffre")))
    }

    /// Crée ou remplace un secret ; sur un coffre ouvert sur disque, il est
    /// enregistré tout de suite (écriture atomique). En cas d'échec
    /// d'enregistrement, le coffre en mémoire revient à son état précédent.
    /// Le nom ne peut être ni vide, ni contenir de caractère de contrôle, ni
    /// dépasser 256 octets ; l'identifiant ne peut pas contenir de NUL.
    pub fn definir(&mut self, nom: &str, s: Secret) -> Result<()> {
        valider_nom(nom)?;
        if s.utilisateur().contains('\0') {
            return Err(Erreur::Secret(
                "l'identifiant d'un secret ne peut pas contenir de caractère nul".into(),
            ));
        }
        let ancien = self.secrets.insert(nom.to_string(), s);
        if let Err(e) = self.enregistrer() {
            match ancien {
                Some(a) => self.secrets.insert(nom.to_string(), a),
                None => self.secrets.remove(nom),
            };
            return Err(e);
        }
        Ok(())
    }

    /// Supprime un secret ; vrai s'il existait. Enregistré tout de suite sur disque.
    pub fn supprimer(&mut self, nom: &str) -> Result<bool> {
        let Some(ancien) = self.secrets.remove(nom) else {
            return Ok(false);
        };
        if let Err(e) = self.enregistrer() {
            self.secrets.insert(nom.to_string(), ancien);
            return Err(e);
        }
        Ok(true)
    }

    /// Noms des secrets, triés (jamais leurs valeurs).
    pub fn noms(&self) -> Vec<String> {
        self.secrets.keys().cloned().collect()
    }

    /// Le coffre est-il adossé à un fichier ?
    pub fn est_sur_disque(&self) -> bool {
        self.persistance.is_some()
    }

    /// Écrit le coffre (fichier-clé d'abord s'il est à créer, puis le coffre,
    /// de façon atomique). Sans effet pour un coffre en mémoire.
    fn enregistrer(&mut self) -> Result<()> {
        let Some(pers) = self.persistance.as_mut() else {
            return Ok(());
        };
        creer_dossier_prive(&pers.dossier)?;
        if let ModeCle::FichierCle { a_creer } = &mut pers.mode {
            if *a_creer {
                ecrire_nouveau_prive(&pers.dossier.join(FICHIER_CLE), pers.cle.as_slice())
                    .map_err(|e| {
                        Erreur::Secret(format!(
                            "impossible de créer le fichier-clé du coffre ({FICHIER_CLE}) : {e}"
                        ))
                    })?;
                *a_creer = false;
            }
        }
        let (protection, kdf) = match &pers.mode {
            ModeCle::FichierCle { .. } => (PROTECTION_FICHIER_CLE, None),
            ModeCle::MotDePasse { sel, kdf } => (
                PROTECTION_MOT_DE_PASSE,
                Some(EnteteKdf {
                    algorithme: "argon2id".into(),
                    sel: hex(sel),
                    parametres: *kdf,
                }),
            ),
        };
        let mut entrees = BTreeMap::new();
        for (nom, s) in &self.secrets {
            let mut clair = Zeroizing::new(Vec::with_capacity(
                s.utilisateur().len() + 1 + s.mot_de_passe().len(),
            ));
            clair.extend_from_slice(s.utilisateur().as_bytes());
            clair.push(0);
            clair.extend_from_slice(s.mot_de_passe().as_bytes());
            entrees.insert(nom.clone(), chiffrer(&pers.cle, &aad_entree(nom), &clair)?);
        }
        let fichier = FichierCoffre {
            format: FORMAT.into(),
            version: VERSION,
            protection: protection.into(),
            kdf,
            verification: chiffrer(&pers.cle, AAD_VERIFICATION, TEXTE_VERIFICATION)?,
            entrees,
        };
        let texte = toml::to_string_pretty(&fichier)?;
        ecrire_atomique_prive(&pers.fichier_coffre(), texte.as_bytes())
    }
}

fn valider_nom(nom: &str) -> Result<()> {
    if nom.trim().is_empty() {
        return Err(Erreur::Secret(
            "le nom d'un secret ne peut pas être vide".into(),
        ));
    }
    if nom.len() > TAILLE_MAX_NOM || nom.chars().any(char::is_control) {
        return Err(Erreur::Secret(format!(
            "nom de secret invalide (au plus {TAILLE_MAX_NOM} octets, sans caractère de contrôle)"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Ouverture
// ---------------------------------------------------------------------------

fn ouvrir_fichier_cle(dossier: &Path) -> Result<Coffre> {
    let chemin_coffre = dossier.join(FICHIER_COFFRE);
    let chemin_cle = dossier.join(FICHIER_CLE);
    let cle_existante = lire_cle(&chemin_cle)?;
    let fichier = lire_fichier_coffre(&chemin_coffre)?;
    let (cle, a_creer, secrets) = match (cle_existante, fichier) {
        (Some(cle), Some(f)) => {
            exiger_protection(&f, PROTECTION_FICHIER_CLE)?;
            let secrets = dechiffrer_tout(&cle, &f, MSG_MAUVAISE_CLE_FICHIER)?;
            (cle, false, secrets)
        }
        (None, Some(_)) => {
            return Err(Erreur::Secret(format!(
                "fichier-clé introuvable : {} ; le coffre {FICHIER_COFFRE} ne peut pas être \
                 déchiffré sans lui (restaurez-le depuis une copie de data\\secrets\\)",
                chemin_cle.display()
            )))
        }
        (Some(cle), None) => (cle, false, BTreeMap::new()),
        (None, None) => {
            let mut cle = Zeroizing::new([0u8; TAILLE_CLE]);
            aleatoire(cle.as_mut_slice())?;
            (cle, true, BTreeMap::new())
        }
    };
    Ok(Coffre {
        secrets,
        persistance: Some(Persistance {
            dossier: dossier.to_path_buf(),
            cle,
            mode: ModeCle::FichierCle { a_creer },
        }),
    })
}

fn ouvrir_mot_de_passe(
    dossier: &Path,
    mdp: &Zeroizing<String>,
    kdf_nouveau: ParametresKdf,
) -> Result<Coffre> {
    if mdp.is_empty() {
        return Err(Erreur::Secret(
            "le mot de passe maître ne peut pas être vide".into(),
        ));
    }
    let chemin = dossier.join(FICHIER_COFFRE_MAITRE);
    let (cle, secrets, sel, kdf) = match lire_fichier_coffre(&chemin)? {
        Some(f) => {
            exiger_protection(&f, PROTECTION_MOT_DE_PASSE)?;
            let entete = f.kdf.as_ref().ok_or_else(|| {
                Erreur::Secret(
                    "en-tête de dérivation de clé absent du coffre (coffre altéré ?)".into(),
                )
            })?;
            if entete.algorithme != "argon2id" {
                return Err(Erreur::Secret(format!(
                    "algorithme de dérivation « {} » non pris en charge",
                    entete.algorithme
                )));
            }
            let sel_octets = de_hex(&entete.sel)
                .filter(|s| s.len() == TAILLE_SEL)
                .ok_or_else(|| {
                    Erreur::Secret("sel du coffre illisible (coffre altéré ?)".into())
                })?;
            entete.parametres.verifier()?;
            let cle = deriver(mdp.as_bytes(), &sel_octets, entete.parametres)?;
            let secrets = dechiffrer_tout(&cle, &f, MSG_MAUVAIS_MOT_DE_PASSE)?;
            let mut sel = [0u8; TAILLE_SEL];
            sel.copy_from_slice(&sel_octets);
            (cle, secrets, sel, entete.parametres)
        }
        None => {
            kdf_nouveau.verifier()?;
            let mut sel = [0u8; TAILLE_SEL];
            aleatoire(&mut sel)?;
            let cle = deriver(mdp.as_bytes(), &sel, kdf_nouveau)?;
            (cle, BTreeMap::new(), sel, kdf_nouveau)
        }
    };
    Ok(Coffre {
        secrets,
        persistance: Some(Persistance {
            dossier: dossier.to_path_buf(),
            cle,
            mode: ModeCle::MotDePasse { sel, kdf },
        }),
    })
}

const MSG_MAUVAISE_CLE_FICHIER: &str =
    "le fichier-clé ne correspond pas à ce coffre (ou le coffre a été altéré)";
const MSG_MAUVAIS_MOT_DE_PASSE: &str = "mot de passe maître incorrect (ou coffre altéré)";

fn exiger_protection(f: &FichierCoffre, attendue: &str) -> Result<()> {
    if f.protection == attendue {
        return Ok(());
    }
    let (lui, nous) = match attendue {
        PROTECTION_FICHIER_CLE => ("un mot de passe maître", "un fichier-clé"),
        _ => ("un fichier-clé", "un mot de passe maître"),
    };
    Err(Erreur::Secret(format!(
        "ce coffre est protégé par {lui}, alors que {nous} est demandé"
    )))
}

fn lire_cle(chemin: &Path) -> Result<Option<Zeroizing<[u8; TAILLE_CLE]>>> {
    let f = match File::open(chemin) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Erreur::io(chemin, e)),
    };
    let mut octets = Zeroizing::new(Vec::with_capacity(TAILLE_CLE + 1));
    f.take(TAILLE_CLE as u64 + 1)
        .read_to_end(&mut octets)
        .map_err(|e| Erreur::io(chemin, e))?;
    if octets.len() != TAILLE_CLE {
        return Err(Erreur::Secret(format!(
            "fichier-clé invalide : {TAILLE_CLE} octets attendus ({})",
            chemin.display()
        )));
    }
    let mut cle = Zeroizing::new([0u8; TAILLE_CLE]);
    cle.copy_from_slice(&octets);
    Ok(Some(cle))
}

fn lire_fichier_coffre(chemin: &Path) -> Result<Option<FichierCoffre>> {
    let f = match File::open(chemin) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Erreur::io(chemin, e)),
    };
    let mut octets = Vec::new();
    f.take(TAILLE_MAX_COFFRE + 1)
        .read_to_end(&mut octets)
        .map_err(|e| Erreur::io(chemin, e))?;
    if octets.len() as u64 > TAILLE_MAX_COFFRE {
        return Err(Erreur::Secret(format!(
            "fichier de coffre trop volumineux ({})",
            chemin.display()
        )));
    }
    let illisible = || {
        Erreur::Secret(format!(
            "fichier de coffre illisible ou altéré : {}",
            chemin.display()
        ))
    };
    let texte = std::str::from_utf8(&octets).map_err(|_| illisible())?;
    // On ne reprend pas le message TOML : il pourrait citer un extrait du fichier.
    let fichier: FichierCoffre = toml::from_str(texte).map_err(|_| illisible())?;
    if fichier.format != FORMAT {
        return Err(Erreur::Secret(format!(
            "ce fichier n'est pas un coffre SyncRust : {}",
            chemin.display()
        )));
    }
    if fichier.version != VERSION {
        return Err(Erreur::Secret(format!(
            "version {} du coffre non prise en charge (cette version de SyncRust lit la version \
             {VERSION}) : mettez SyncRust à jour",
            fichier.version
        )));
    }
    Ok(Some(fichier))
}

// ---------------------------------------------------------------------------
// Chiffrement
// ---------------------------------------------------------------------------

const AAD_VERIFICATION: &[u8] = b"syncrust-coffre:v1:verification";

fn aad_entree(nom: &str) -> Vec<u8> {
    let mut a = b"syncrust-coffre:v1:entree:".to_vec();
    a.extend_from_slice(nom.as_bytes());
    a
}

fn aleatoire(tampon: &mut [u8]) -> Result<()> {
    getrandom::fill(tampon)
        .map_err(|_| Erreur::Secret("générateur aléatoire du système indisponible".into()))
}

fn deriver(mdp: &[u8], sel: &[u8], p: ParametresKdf) -> Result<Zeroizing<[u8; TAILLE_CLE]>> {
    let erreur = |_| Erreur::Secret("dérivation de la clé du coffre impossible".into());
    let params = Params::new(p.m_kib, p.t, p.p, Some(TAILLE_CLE)).map_err(erreur)?;
    let mut cle = Zeroizing::new([0u8; TAILLE_CLE]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(mdp, sel, cle.as_mut_slice())
        .map_err(erreur)?;
    Ok(cle)
}

fn chiffreur(cle: &[u8; TAILLE_CLE]) -> Result<Aes256Gcm> {
    Aes256Gcm::new_from_slice(cle)
        .map_err(|_| Erreur::Secret("clé du coffre de longueur invalide".into()))
}

fn chiffrer(cle: &[u8; TAILLE_CLE], aad: &[u8], clair: &[u8]) -> Result<EntreeChiffree> {
    let mut nonce_octets = [0u8; TAILLE_NONCE];
    aleatoire(&mut nonce_octets)?;
    let nonce =
        Nonce::try_from(&nonce_octets[..]).map_err(|_| Erreur::Secret("nonce invalide".into()))?;
    let chiffre = chiffreur(cle)?
        .encrypt(&nonce, Payload { msg: clair, aad })
        .map_err(|_| Erreur::Secret("chiffrement du secret impossible".into()))?;
    Ok(EntreeChiffree {
        nonce: hex(&nonce_octets),
        donnees: hex(&chiffre),
    })
}

/// Déchiffre une entrée ; `None` si elle est mal formée ou inauthentique.
fn dechiffrer(
    cle: &[u8; TAILLE_CLE],
    aad: &[u8],
    e: &EntreeChiffree,
) -> Option<Zeroizing<Vec<u8>>> {
    let nonce_octets = de_hex(&e.nonce).filter(|n| n.len() == TAILLE_NONCE)?;
    let nonce = Nonce::try_from(&nonce_octets[..]).ok()?;
    let donnees = de_hex(&e.donnees)?;
    let clair = chiffreur(cle)
        .ok()?
        .decrypt(&nonce, Payload { msg: &donnees, aad })
        .ok()?;
    Some(Zeroizing::new(clair))
}

/// Vérifie la clé sur le bloc `verification` (mauvaise clé, ou en-tête altéré),
/// puis déchiffre chaque entrée (une entrée refusée = entrée altérée).
fn dechiffrer_tout(
    cle: &[u8; TAILLE_CLE],
    f: &FichierCoffre,
    message_mauvaise_cle: &str,
) -> Result<BTreeMap<String, Secret>> {
    match dechiffrer(cle, AAD_VERIFICATION, &f.verification) {
        Some(v) if v.as_slice() == TEXTE_VERIFICATION => {}
        _ => return Err(Erreur::Secret(message_mauvaise_cle.to_string())),
    }
    let mut secrets = BTreeMap::new();
    for (nom, e) in &f.entrees {
        let altere = || Erreur::Secret(format!("entrée « {nom} » du coffre altérée ou illisible"));
        let clair = dechiffrer(cle, &aad_entree(nom), e).ok_or_else(altere)?;
        let coupure = clair.iter().position(|&o| o == 0).ok_or_else(altere)?;
        let utilisateur = std::str::from_utf8(&clair[..coupure]).map_err(|_| altere())?;
        let mdp = std::str::from_utf8(&clair[coupure + 1..]).map_err(|_| altere())?;
        secrets.insert(nom.clone(), Secret::nouveau(utilisateur, mdp));
    }
    Ok(secrets)
}

fn hex(octets: &[u8]) -> String {
    use fmt::Write as _;
    let mut s = String::with_capacity(octets.len() * 2);
    for o in octets {
        let _ = write!(s, "{o:02x}");
    }
    s
}

fn de_hex(texte: &str) -> Option<Vec<u8>> {
    if texte.len() & 1 == 1 || !texte.is_ascii() {
        return None;
    }
    texte
        .as_bytes()
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok())
        .collect()
}

// ---------------------------------------------------------------------------
// Écriture sur disque
// ---------------------------------------------------------------------------

/// Crée le dossier du coffre (et ses parents) ; sous Unix, droits 0700 sur le
/// dossier du coffre s'il vient d'être créé.
fn creer_dossier_prive(dossier: &Path) -> Result<()> {
    let existait = dossier.is_dir();
    fs::create_dir_all(dossier).map_err(|e| Erreur::io(dossier, e))?;
    #[cfg(unix)]
    if !existait {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dossier, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = existait;
    Ok(())
}

fn ouvrir_prive(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Crée un fichier qui ne doit pas exister encore (droits 0600 sous Unix).
fn ecrire_nouveau_prive(chemin: &Path, octets: &[u8]) -> std::io::Result<()> {
    let mut f = ouvrir_prive(OpenOptions::new().write(true).create_new(true)).open(chemin)?;
    f.write_all(octets)?;
    f.sync_all()
}

/// Écriture atomique : fichier temporaire voisin, synchronisation, renommage.
fn ecrire_atomique_prive(chemin: &Path, octets: &[u8]) -> Result<()> {
    let mut nom_tmp = chemin.as_os_str().to_owned();
    nom_tmp.push(".syncrust.tmp");
    let tmp = PathBuf::from(nom_tmp);
    let ecriture = (|| -> std::io::Result<()> {
        let mut f =
            ouvrir_prive(OpenOptions::new().write(true).create(true).truncate(true)).open(&tmp)?;
        f.write_all(octets)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, chemin)
    })();
    ecriture.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        Erreur::io(chemin, e)
    })
}

/// Mot de passe maître de la variable d'environnement
/// [`VARIABLE_MOT_DE_PASSE_MAITRE`] (`None` si absente ou vide).
pub fn mot_de_passe_maitre_env() -> Option<Zeroizing<String>> {
    let v = std::env::var(VARIABLE_MOT_DE_PASSE_MAITRE).ok()?;
    let v = Zeroizing::new(v);
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// Dossier des données portables : `<dossier de l'exécutable>\data`.
pub fn dossier_donnees() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|d| d.join("data"))
}

/// Dossier des coffres : `<dossier de l'exécutable>\data\secrets`.
pub fn dossier_secrets() -> Option<PathBuf> {
    dossier_donnees().map(|d| d.join(SOUS_DOSSIER_SECRETS))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paramètres Argon2id minimaux : les tests n'ont pas besoin de 64 Mio.
    const RAPIDE: ParametresKdf = ParametresKdf {
        m_kib: 8,
        t: 1,
        p: 1,
    };

    fn mdp(t: &str) -> Protection {
        Protection::MotDePasse(Zeroizing::new(t.to_string()))
    }

    #[test]
    fn debug_masque_le_mot_de_passe() {
        let s = Secret::nouveau("alice", "tres-secret-123");
        let texte = format!("{s:?}");
        assert!(!texte.contains("tres-secret-123"));
        assert!(texte.contains("alice"));
        let p = Protection::MotDePasse(Zeroizing::new("maitre-456".into()));
        assert!(!format!("{p:?}").contains("maitre-456"));
        let mut c = Coffre::en_memoire();
        c.definir("x", Secret::nouveau("u", "tres-secret-123"))
            .unwrap();
        assert!(!format!("{c:?}").contains("tres-secret-123"));
    }

    #[test]
    fn coffre_en_memoire() {
        let mut c = Coffre::en_memoire();
        assert!(c.noms().is_empty());
        c.definir("nas", Secret::nouveau("u", "p")).unwrap();
        c.definir("archive", Secret::nouveau("", "zip")).unwrap();
        assert_eq!(c.noms(), vec!["archive", "nas"]);
        assert_eq!(c.lire("nas").unwrap().utilisateur(), "u");
        assert_eq!(c.lire("nas").unwrap().mot_de_passe(), "p");
        assert!(c.supprimer("nas").unwrap());
        assert!(!c.supprimer("nas").unwrap());
        let e = c.lire("nas").unwrap_err().to_string();
        assert!(e.contains("introuvable") && e.contains("nas"));
        assert!(!c.est_sur_disque());
    }

    #[test]
    fn nom_vide_refuse_et_erreur_sans_valeur() {
        let mut c = Coffre::en_memoire();
        assert!(c.definir("  ", Secret::nouveau("u", "p")).is_err());
        assert!(c.definir("a\nb", Secret::nouveau("u", "p")).is_err());
        assert!(c.definir("x", Secret::nouveau("u\0v", "p")).is_err());
        c.definir("x", Secret::nouveau("u", "mdp-unique")).unwrap();
        let e = c.lire("y").unwrap_err().to_string();
        assert!(!e.contains("mdp-unique"));
    }

    #[test]
    fn ouvrir_sans_fichier_n_ecrit_rien() {
        let d = tempfile::tempdir().unwrap();
        let sous = d.path().join("data").join("secrets");
        let c = Coffre::ouvrir(&sous, Protection::FichierCle).unwrap();
        assert!(c.noms().is_empty() && c.est_sur_disque());
        assert!(!sous.exists(), "l'ouverture ne crée aucun fichier");
        let c = Coffre::ouvrir_avec(&sous, mdp("m"), RAPIDE).unwrap();
        assert!(c.noms().is_empty());
        assert!(!sous.exists());
    }

    #[test]
    fn aller_retour_fichier_cle() {
        let d = tempfile::tempdir().unwrap();
        let dossier = d.path().join("secrets");
        let mut c = Coffre::ouvrir(&dossier, Protection::FichierCle).unwrap();
        c.definir("nas", Secret::nouveau("DOM\\alice", "p@ss é€"))
            .unwrap();
        c.definir("archive", Secret::nouveau("", "zip=1\nligne2"))
            .unwrap();
        assert_eq!(std::fs::read(dossier.join(FICHIER_CLE)).unwrap().len(), 32);
        let relu = Coffre::ouvrir(&dossier, Protection::FichierCle).unwrap();
        assert_eq!(relu.noms(), vec!["archive", "nas"]);
        assert_eq!(relu.lire("nas").unwrap().utilisateur(), "DOM\\alice");
        assert_eq!(relu.lire("nas").unwrap().mot_de_passe(), "p@ss é€");
        assert_eq!(
            relu.lire("archive").unwrap().mot_de_passe(),
            "zip=1\nligne2"
        );
        // Le texte du mot de passe n'est dans aucun fichier.
        for f in [FICHIER_COFFRE, FICHIER_CLE] {
            let octets = std::fs::read(dossier.join(f)).unwrap();
            let texte = String::from_utf8_lossy(&octets).into_owned();
            assert!(!texte.contains("p@ss") && !texte.contains("zip=1"));
        }
    }

    #[test]
    fn aller_retour_mot_de_passe_maitre() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Coffre::ouvrir_avec(d.path(), mdp("maitre-1"), RAPIDE).unwrap();
        c.definir("nas", Secret::nouveau("u", "secret-xyz"))
            .unwrap();
        assert!(d.path().join(FICHIER_COFFRE_MAITRE).exists());
        assert!(!d.path().join(FICHIER_CLE).exists());
        // Les paramètres sont relus de l'en-tête (le paramètre passé est ignoré).
        let relu = Coffre::ouvrir(d.path(), mdp("maitre-1")).unwrap();
        assert_eq!(relu.lire("nas").unwrap().mot_de_passe(), "secret-xyz");
        let texte = std::fs::read_to_string(d.path().join(FICHIER_COFFRE_MAITRE)).unwrap();
        assert!(!texte.contains("secret-xyz") && !texte.contains("maitre-1"));
        assert!(texte.contains("argon2id") && texte.contains("version = 1"));
    }

    #[test]
    fn mauvais_mot_de_passe_maitre() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Coffre::ouvrir_avec(d.path(), mdp("bon"), RAPIDE).unwrap();
        c.definir("n", Secret::nouveau("u", "p")).unwrap();
        let e = Coffre::ouvrir(d.path(), mdp("mauvais"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("mot de passe maître incorrect"), "{e}");
        assert!(!e.contains("mauvais") && !e.contains("bon"));
        assert!(Coffre::ouvrir(d.path(), mdp("")).is_err());
    }

    #[test]
    fn mauvaise_cle_fichier() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Coffre::ouvrir(d.path(), Protection::FichierCle).unwrap();
        c.definir("n", Secret::nouveau("u", "p")).unwrap();
        std::fs::write(d.path().join(FICHIER_CLE), [7u8; 32]).unwrap();
        let e = Coffre::ouvrir(d.path(), Protection::FichierCle)
            .unwrap_err()
            .to_string();
        assert!(e.contains("ne correspond pas"), "{e}");
        // Fichier-clé manquant et fichier-clé de mauvaise taille.
        std::fs::remove_file(d.path().join(FICHIER_CLE)).unwrap();
        let e = Coffre::ouvrir(d.path(), Protection::FichierCle)
            .unwrap_err()
            .to_string();
        assert!(e.contains("fichier-clé introuvable"), "{e}");
        std::fs::write(d.path().join(FICHIER_CLE), [1u8; 5]).unwrap();
        let e = Coffre::ouvrir(d.path(), Protection::FichierCle)
            .unwrap_err()
            .to_string();
        assert!(e.contains("32 octets"), "{e}");
    }

    #[test]
    fn protections_croisees_refusees() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Coffre::ouvrir(d.path(), Protection::FichierCle).unwrap();
        c.definir("n", Secret::nouveau("u", "p")).unwrap();
        // Un coffre renommé : l'en-tête dit quelle protection il exige.
        std::fs::rename(
            d.path().join(FICHIER_COFFRE),
            d.path().join(FICHIER_COFFRE_MAITRE),
        )
        .unwrap();
        let e = Coffre::ouvrir_avec(d.path(), mdp("m"), RAPIDE)
            .unwrap_err()
            .to_string();
        assert!(e.contains("protégé par un fichier-clé"), "{e}");
    }

    fn coffre_a_deux_entrees(d: &Path) -> PathBuf {
        let mut c = Coffre::ouvrir(d, Protection::FichierCle).unwrap();
        c.definir("a", Secret::nouveau("ua", "pa-1234")).unwrap();
        c.definir("b", Secret::nouveau("ub", "pb-5678")).unwrap();
        d.join(FICHIER_COFFRE)
    }

    #[test]
    fn fichier_altere_donne_une_erreur_sans_panique() {
        let d = tempfile::tempdir().unwrap();
        let chemin = coffre_a_deux_entrees(d.path());
        let original = std::fs::read_to_string(&chemin).unwrap();

        // 1. Un octet de données d'une entrée modifié : « entrée altérée ».
        let mut lignes: Vec<String> = original.lines().map(str::to_string).collect();
        // Dernière ligne `donnees` : celle de la dernière entrée (pas de la vérification).
        let i = lignes
            .iter()
            .rposition(|l| l.starts_with("donnees"))
            .unwrap();
        let mut o = lignes[i].clone();
        let pos = o.len() - 3;
        let c = o.as_bytes()[pos];
        o.replace_range(pos..=pos, if c == b'0' { "1" } else { "0" });
        lignes[i] = o;
        std::fs::write(&chemin, lignes.join("\n")).unwrap();
        let e = Coffre::ouvrir(d.path(), Protection::FichierCle)
            .unwrap_err()
            .to_string();
        assert!(e.contains("altérée"), "{e}");

        // 2. Entrée recopiée sous un autre nom : refusée (AAD).
        std::fs::write(&chemin, &original).unwrap();
        let mut f: FichierCoffre = toml::from_str(&original).unwrap();
        let ea = f.entrees.remove("a").unwrap();
        f.entrees.insert("c".into(), ea);
        std::fs::write(&chemin, toml::to_string_pretty(&f).unwrap()).unwrap();
        assert!(Coffre::ouvrir(d.path(), Protection::FichierCle).is_err());

        // 3. Garbage, vide, tronqué, version inconnue, hexadécimal invalide.
        for contenu in [
            "n'importe quoi".to_string(),
            String::new(),
            original[..original.len() / 2].to_string(),
            original.replace("version = 1", "version = 2"),
            original.replace("format = \"syncrust-coffre\"", "format = \"autre\""),
            original.replace("nonce = \"", "nonce = \"zz"),
        ] {
            std::fs::write(&chemin, &contenu).unwrap();
            let r = Coffre::ouvrir(d.path(), Protection::FichierCle);
            let e = r.unwrap_err().to_string();
            assert!(!e.contains("pa-1234") && !e.contains("pb-5678"), "{e}");
        }
        let e = {
            std::fs::write(&chemin, original.replace("version = 1", "version = 2")).unwrap();
            Coffre::ouvrir(d.path(), Protection::FichierCle)
                .unwrap_err()
                .to_string()
        };
        assert!(e.contains("mettez SyncRust à jour"), "{e}");

        // 4. Octets non UTF-8.
        std::fs::write(&chemin, [0xffu8, 0xfe, 0x00, 0x9f]).unwrap();
        assert!(Coffre::ouvrir(d.path(), Protection::FichierCle).is_err());

        // Le coffre intact se rouvre toujours.
        std::fs::write(&chemin, &original).unwrap();
        assert_eq!(
            Coffre::ouvrir(d.path(), Protection::FichierCle)
                .unwrap()
                .noms(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn parametres_kdf_alteres_refuses() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Coffre::ouvrir_avec(d.path(), mdp("m"), RAPIDE).unwrap();
        c.definir("n", Secret::nouveau("u", "p")).unwrap();
        let chemin = d.path().join(FICHIER_COFFRE_MAITRE);
        let original = std::fs::read_to_string(&chemin).unwrap();
        for (de, vers) in [
            ("m_kib = 8", "m_kib = 4294967295"),
            ("t = 1", "t = 0"),
            ("p = 1", "p = 0"),
        ] {
            assert!(original.contains(de), "{original}");
            std::fs::write(&chemin, original.replace(de, vers)).unwrap();
            assert!(Coffre::ouvrir(d.path(), mdp("m")).is_err(), "{vers}");
        }
    }

    #[test]
    fn nonces_distincts_et_entrees_independantes() {
        let d = tempfile::tempdir().unwrap();
        let chemin = coffre_a_deux_entrees(d.path());
        let f: FichierCoffre = toml::from_str(&std::fs::read_to_string(chemin).unwrap()).unwrap();
        assert_ne!(f.entrees["a"].nonce, f.entrees["b"].nonce);
        assert_ne!(f.entrees["a"].nonce, f.verification.nonce);
    }

    #[test]
    fn ecriture_atomique_sans_temporaire_restant() {
        let d = tempfile::tempdir().unwrap();
        coffre_a_deux_entrees(d.path());
        let mut noms: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        noms.sort();
        assert_eq!(noms, vec![FICHIER_CLE, FICHIER_COFFRE]);
    }

    #[test]
    fn supprimer_et_remplacer_sont_enregistres() {
        let d = tempfile::tempdir().unwrap();
        coffre_a_deux_entrees(d.path());
        let mut c = Coffre::ouvrir(d.path(), Protection::FichierCle).unwrap();
        c.definir("a", Secret::nouveau("ua2", "nouveau")).unwrap();
        assert!(c.supprimer("b").unwrap());
        assert!(!c.supprimer("zzz").unwrap());
        let relu = Coffre::ouvrir(d.path(), Protection::FichierCle).unwrap();
        assert_eq!(relu.noms(), vec!["a"]);
        assert_eq!(relu.lire("a").unwrap().mot_de_passe(), "nouveau");
    }

    #[test]
    fn echec_d_enregistrement_restaure_la_memoire() {
        let d = tempfile::tempdir().unwrap();
        let dossier = d.path().join("s");
        let mut c = Coffre::ouvrir(&dossier, Protection::FichierCle).unwrap();
        c.definir("a", Secret::nouveau("u", "p1")).unwrap();
        // Un dossier à la place du coffre rend le renommage impossible.
        std::fs::remove_file(dossier.join(FICHIER_COFFRE)).unwrap();
        std::fs::create_dir(dossier.join(FICHIER_COFFRE)).unwrap();
        std::fs::write(dossier.join(FICHIER_COFFRE).join("x"), b"x").unwrap();
        assert!(c.definir("a", Secret::nouveau("u", "p2")).is_err());
        assert_eq!(c.lire("a").unwrap().mot_de_passe(), "p1");
        assert!(c.definir("b", Secret::nouveau("u", "p3")).is_err());
        assert!(c.lire("b").is_err());
        assert!(c.supprimer("a").is_err());
        assert!(c.lire("a").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn droits_restreints_sous_unix() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dossier = d.path().join("data").join("secrets");
        let mut c = Coffre::ouvrir(&dossier, Protection::FichierCle).unwrap();
        c.definir("a", Secret::nouveau("u", "p")).unwrap();
        for f in [FICHIER_CLE, FICHIER_COFFRE] {
            let m = std::fs::metadata(dossier.join(f))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(m & 0o777, 0o600, "{f}");
        }
        let m = std::fs::metadata(&dossier).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o700);
    }

    #[test]
    fn coffre_portable_apres_copie_du_dossier() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a");
        coffre_a_deux_entrees(&src);
        let dst = d.path().join("ailleurs").join("secrets");
        std::fs::create_dir_all(&dst).unwrap();
        for f in [FICHIER_CLE, FICHIER_COFFRE] {
            std::fs::copy(src.join(f), dst.join(f)).unwrap();
        }
        let c = Coffre::ouvrir(&dst, Protection::FichierCle).unwrap();
        assert_eq!(c.lire("b").unwrap().mot_de_passe(), "pb-5678");
    }

    #[test]
    fn hexadecimal() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
        assert_eq!(de_hex("000fFF").unwrap(), vec![0, 15, 255]);
        assert!(de_hex("0").is_none() && de_hex("zz").is_none() && de_hex("é").is_none());
    }

    #[test]
    fn dossier_donnees_a_cote_de_l_executable() {
        let d = dossier_donnees().unwrap();
        assert_eq!(d.file_name().unwrap(), "data");
        assert_eq!(dossier_secrets().unwrap(), d.join("secrets"));
    }
}
