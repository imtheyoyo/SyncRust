//! Instantanés VSS (Volume Shadow Copy).
//!
//! Invariants (plan v0.3 §3.1) :
//! - contexte NON persistant, sans writers, libéré automatiquement par Windows
//!   (`VSS_CTX_FILE_SHARE_BACKUP`, `VSS_BT_COPY`) : si le processus meurt,
//!   Windows supprime l'instantané, jamais d'instantané orphelin. Aucune
//!   suppression manuelle : on libère seulement les interfaces COM ;
//! - aucun instantané en simulation ni pour `plan` ;
//! - on lit dans un instantané, on n'y écrit jamais ;
//! - libération juste après l'exécution, avant le programme « après »
//!   (`Session::liberer_instantanes` détruit l'[`Instantanes`]) ;
//! - chemin réseau ou volume non pris en charge : un avertissement, puis on
//!   continue sans VSS.
//!
//! Organisation :
//! - le noyau pur ([`Instantanes`], [`Fournisseur`], [`chemin_dans_instantane`],
//!   [`normaliser_volume_candidat`]) est testé sous Linux avec un faux fournisseur ;
//! - le module `com` décrit à la main les tables virtuelles de
//!   `IVssBackupComponents` et `IVssAsync` et la séquence de création. Il est
//!   compilé partout et testé sous Linux avec un faux objet COM, car le crate
//!   `windows` n'a pas `IVssBackupComponents` ;
//! - le module `windows_imp` (Windows seulement) charge `vssapi.dll`, possède le
//!   thread COM dédié (MTA) et implémente [`Fournisseur`].

use crate::journal::Journal;
use crate::privileges;
use crate::profil::{Mode, ModeVss, Profil};
use crate::session::OptionsLancement;
use crate::verrous::{Message, Niveau};
use std::cell::RefCell;
use std::fmt;
use std::path::{Path, PathBuf};

/// Nombre maximal de messages gardés en attente.
const MESSAGES_MAX: usize = 200;

/// Source d'instantanés : le système (Windows) ou un faux (tests).
pub trait Fournisseur {
    /// Point de montage du volume qui contient `chemin` (absolu), ou la raison
    /// pour laquelle VSS ne le prend pas en charge (réseau, support non NTFS...).
    fn volume_de(&mut self, chemin: &Path) -> Result<PathBuf, String>;
    /// Crée un instantané du volume `volume` et renvoie sa racine
    /// (`\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN\`). L'instantané vit
    /// tant que le fournisseur vit : sa destruction libère tout.
    fn creer(&mut self, volume: &Path) -> Result<PathBuf, String>;
}

/// Instantané créé : volume vivant (point de montage) et racine de l'instantané.
#[derive(Debug, Clone)]
struct Cree {
    volume: PathBuf,
    racine: PathBuf,
}

/// Instantanés créés pour une exécution (libérés à la destruction).
pub struct Instantanes {
    mode: ModeVss,
    fournisseur: RefCell<Option<Box<dyn Fournisseur>>>,
    crees: RefCell<Vec<Cree>>,
    /// Volumes dont la création a échoué (clé en minuscules) et raison : on
    /// n'insiste pas.
    refus: RefCell<Vec<(String, String)>>,
    messages: RefCell<Vec<Message>>,
    /// Raison pour laquelle le VSS demandé n'a pas pu être activé (non élevé,
    /// non autorisé, fournisseur indisponible).
    indisponible: Option<String>,
    /// Avertissements de démarrage du mode `toujours` (VSS non activé, volume
    /// non couvert) : le moteur les ajoute au rapport (code de retour 1). Vide
    /// en mode `si_verrouille` (journal seulement).
    avertissements_demarrage: Vec<String>,
}

impl fmt::Debug for Instantanes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instantanes")
            .field("mode", &self.mode)
            .field("crees", &self.crees.borrow())
            .finish_non_exhaustive()
    }
}

impl Default for Instantanes {
    fn default() -> Self {
        Instantanes::aucun()
    }
}

/// Composants d'un chemin (séparateurs `/` et `\`), préfixe `\\?\` retiré.
fn morceaux(p: &Path) -> Vec<String> {
    let t = p.to_string_lossy();
    let t = t.strip_prefix("\\\\?\\").unwrap_or(&t);
    t.split(['/', '\\'])
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect()
}

/// Chemin absolu (sans accès disque), ou le chemin tel quel en cas d'échec.
fn absolu(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

fn egaux(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

/// Si `chemin` est `base` ou situé dessous (par composants entiers, sans casse
/// sous Windows), renvoie le reste ; sinon `None`.
fn reste_sous(chemin: &Path, base: &Path) -> Option<PathBuf> {
    let a = morceaux(chemin);
    let b = morceaux(base);
    if a.len() < b.len() || !a.iter().zip(&b).all(|(x, y)| egaux(x, y)) {
        return None;
    }
    Some(a[b.len()..].iter().collect())
}

impl Instantanes {
    /// Aucun instantané : toute lecture est directe.
    pub fn aucun() -> Self {
        Instantanes {
            mode: ModeVss::Non,
            fournisseur: RefCell::new(None),
            crees: RefCell::new(Vec::new()),
            refus: RefCell::new(Vec::new()),
            messages: RefCell::new(Vec::new()),
            indisponible: None,
            avertissements_demarrage: Vec::new(),
        }
    }

    /// Aucun instantané, alors que le VSS était demandé : `raison` explique
    /// pourquoi, et sert de message à [`Instantanes::couvrir`].
    pub fn indisponible(raison: impl Into<String>) -> Self {
        Instantanes {
            indisponible: Some(raison.into()),
            ..Instantanes::aucun()
        }
    }

    /// Instantanés pilotés par `fournisseur`, en mode `mode` (aucun n'est créé
    /// tout de suite).
    pub fn avec_fournisseur(mode: ModeVss, fournisseur: Box<dyn Fournisseur>) -> Self {
        Instantanes {
            mode,
            fournisseur: RefCell::new(Some(fournisseur)),
            ..Instantanes::aucun()
        }
    }

    /// Faux pour les tests, mode `toujours` : un instantané est simulé par un
    /// autre dossier pour chaque couple (volume vivant, dossier de l'instantané),
    /// déjà « créé ».
    pub fn factice(table: Vec<(PathBuf, PathBuf)>) -> Self {
        let inst = Instantanes::avec_fournisseur(
            ModeVss::Toujours,
            Box::new(FournisseurFactice::nouveau(table.clone())),
        );
        for (volume, racine) in table {
            let volume = absolu(&volume);
            inst.crees.borrow_mut().push(Cree { volume, racine });
        }
        inst
    }

    /// Faux pour les tests, mode `si_verrouille` : l'instantané simulé n'est
    /// « créé » qu'au premier fichier verrouillé ([`Instantanes::couvrir`]).
    pub fn factice_a_la_demande(table: Vec<(PathBuf, PathBuf)>) -> Self {
        Instantanes::avec_fournisseur(
            ModeVss::SiVerrouille,
            Box::new(FournisseurFactice::nouveau(table)),
        )
    }

    /// Faux pour les tests, mode `si_verrouille` : toute création échoue avec
    /// `raison`.
    pub fn factice_en_echec(raison: &str) -> Self {
        Instantanes::avec_fournisseur(
            ModeVss::SiVerrouille,
            Box::new(FournisseurFactice::en_echec(raison)),
        )
    }

    /// Nombre d'instantanés créés.
    pub fn nombre(&self) -> usize {
        self.crees.borrow().len()
    }

    /// Avertissements de démarrage à reporter dans le rapport : non vide
    /// seulement en mode `toujours` quand le VSS n'a pas pu être activé
    /// (non autorisé, non élevé, fournisseur en erreur, volume non couvert).
    pub fn avertissements_demarrage(&self) -> &[String] {
        &self.avertissements_demarrage
    }

    /// Crée les instantanés demandés par `p.verrous.vss`. Mode `toujours` :
    /// l'instantané du volume de la gauche (et de la droite en synchro) est créé
    /// tout de suite. Mode `si_verrouille` : seul le fournisseur est préparé, la
    /// création a lieu au premier fichier verrouillé. Jamais en simulation.
    ///
    /// Tout échec (non élevé, volume non pris en charge, service VSS) est un
    /// avertissement du journal : on continue sans VSS. En mode `toujours`, il
    /// figure aussi dans [`Instantanes::avertissements_demarrage`].
    pub fn preparer(p: &Profil, simulation: bool, o: &OptionsLancement, j: &mut Journal) -> Self {
        if p.verrous.vss == ModeVss::Non {
            return Instantanes::aucun();
        }
        if simulation {
            j.info("Simulation : aucun instantané VSS n'est créé");
            return Instantanes::aucun();
        }
        let indisponible = |j: &mut Journal, journal: &str, raison: String| {
            j.avertissement(journal);
            let mut inst = Instantanes::indisponible(raison);
            if p.verrous.vss == ModeVss::Toujours {
                inst.avertissements_demarrage.push(journal.to_string());
            }
            inst
        };
        if !o.autoriser_vss {
            return indisponible(
                j,
                "VSS non autorisé dans ce contexte : lecture directe des fichiers",
                "VSS non autorisé dans ce contexte".to_string(),
            );
        }
        if !privileges::est_eleve() {
            let m = "VSS indisponible : élévation requise";
            return indisponible(j, m, m.to_string());
        }
        match fournisseur_systeme() {
            Ok(f) => Instantanes::preparer_avec(p, f, j),
            Err(e) => {
                let m = format!("VSS indisponible : {e}");
                indisponible(j, &m, m.clone())
            }
        }
    }

    /// Partie de [`Instantanes::preparer`] indépendante du système : `fournisseur`
    /// est déjà obtenu (le système, ou un faux).
    pub fn preparer_avec(p: &Profil, fournisseur: Box<dyn Fournisseur>, j: &mut Journal) -> Self {
        let mut inst = Instantanes::avec_fournisseur(p.verrous.vss, fournisseur);
        if p.verrous.vss == ModeVss::Toujours {
            let mut cibles = vec![&p.gauche];
            if p.mode == Mode::Synchro {
                cibles.push(&p.droite);
            }
            for c in cibles {
                // v0.4 : un côté distant (URL) n'a pas d'instantané.
                if !matches!(crate::distant::analyser_url(&c.to_string_lossy()), Ok(None)) {
                    continue;
                }
                if let Err(e) = inst.assurer(c) {
                    let m = format!(
                        "VSS : {} n'est pas couvert par un instantané ({e}), lecture directe",
                        c.display()
                    );
                    j.avertissement(&m);
                    inst.avertissements_demarrage.push(m);
                }
            }
        }
        for m in inst.vider_messages() {
            match m.niveau {
                Niveau::Info => j.info(&m.texte),
                Niveau::Avertissement => j.avertissement(&m.texte),
            }
        }
        inst
    }

    fn noter(&self, niveau: Niveau, texte: String) {
        let mut m = self.messages.borrow_mut();
        if m.len() >= MESSAGES_MAX {
            m.remove(0);
        }
        m.push(Message { niveau, texte });
    }

    /// Messages produits depuis le dernier appel (création d'un instantané...).
    pub fn vider_messages(&self) -> Vec<Message> {
        std::mem::take(&mut *self.messages.borrow_mut())
    }

    /// Chemin dans l'instantané du chemin vivant `chemin`, si un instantané
    /// créé couvre son volume.
    fn traduire(&self, chemin: &Path) -> Option<PathBuf> {
        let absolu = absolu(chemin);
        let crees = self.crees.borrow();
        let mut meilleur: Option<(usize, PathBuf)> = None;
        for c in crees.iter() {
            if let Some(reste) = reste_sous(&absolu, &c.volume) {
                let profondeur = morceaux(&c.volume).len();
                if meilleur.as_ref().is_none_or(|(p, _)| profondeur > *p) {
                    let cible = if reste.as_os_str().is_empty() {
                        c.racine.clone()
                    } else {
                        c.racine.join(reste)
                    };
                    meilleur = Some((profondeur, cible));
                }
            }
        }
        meilleur.map(|(_, p)| p)
    }

    /// Chemin de l'instantané qui couvre `chemin`, en le créant au besoin.
    fn assurer(&self, chemin: &Path) -> Result<PathBuf, String> {
        if let Some(p) = self.traduire(chemin) {
            return Ok(p);
        }
        let absolu = absolu(chemin);
        let mut garde = self.fournisseur.borrow_mut();
        let Some(f) = garde.as_mut() else {
            return Err("aucun instantané n'est disponible".to_string());
        };
        let volume = f.volume_de(&absolu)?;
        let cle = volume.to_string_lossy().to_lowercase();
        if let Some((_, raison)) = self.refus.borrow().iter().find(|(v, _)| *v == cle) {
            return Err(raison.clone());
        }
        match f.creer(&volume) {
            Ok(racine) => {
                self.noter(
                    Niveau::Info,
                    format!("Instantané VSS créé pour le volume {}", volume.display()),
                );
                self.crees.borrow_mut().push(Cree { volume, racine });
            }
            Err(e) => {
                let m = format!(
                    "création de l'instantané du volume {} impossible : {e}",
                    volume.display()
                );
                self.refus.borrow_mut().push((cle, m.clone()));
                return Err(m);
            }
        }
        drop(garde);
        self.traduire(&absolu)
            .ok_or_else(|| "le chemin n'est pas couvert par l'instantané créé".to_string())
    }

    /// Chemin de lecture équivalent à `racine` : celui de l'instantané qui
    /// couvre son volume, sinon `racine` elle-même. Seul le mode `toujours`
    /// redirige la lecture : en `si_verrouille`, les fichiers non verrouillés
    /// restent lus en direct, même une fois un instantané créé.
    pub fn racine_lecture(&self, racine: &Path) -> PathBuf {
        if self.mode != ModeVss::Toujours {
            return racine.to_path_buf();
        }
        self.traduire(racine)
            .unwrap_or_else(|| racine.to_path_buf())
    }

    /// `chemin` est-il dans un instantané créé ?
    pub fn contient(&self, chemin: &Path) -> bool {
        self.crees
            .borrow()
            .iter()
            .any(|c| reste_sous(chemin, &c.racine).is_some())
    }

    /// Chemin dans un instantané du fichier vivant `chemin_vivant`. Mode
    /// `si_verrouille` : l'instantané du volume est créé à la demande (une
    /// seule fois par volume). Mode `toujours` : seuls les instantanés déjà
    /// créés servent. Mode `non` : toujours une erreur.
    pub fn couvrir(&self, chemin_vivant: &Path) -> Result<PathBuf, String> {
        match self.mode {
            ModeVss::Non => Err(self
                .indisponible
                .clone()
                .unwrap_or_else(|| "les instantanés VSS ne sont pas activés".to_string())),
            ModeVss::Toujours => self.traduire(chemin_vivant).ok_or_else(|| {
                "le volume du fichier n'est couvert par aucun instantané".to_string()
            }),
            ModeVss::SiVerrouille => self.assurer(chemin_vivant),
        }
    }
}

#[cfg(windows)]
fn fournisseur_systeme() -> Result<Box<dyn Fournisseur>, String> {
    windows_imp::FournisseurWindows::nouveau().map(|f| Box::new(f) as Box<dyn Fournisseur>)
}

#[cfg(not(windows))]
fn fournisseur_systeme() -> Result<Box<dyn Fournisseur>, String> {
    Err("Windows est requis".to_string())
}

/// Faux fournisseur : un instantané est un autre dossier. Pour les tests.
#[derive(Debug, Clone, Default)]
pub struct FournisseurFactice {
    table: Vec<(PathBuf, PathBuf)>,
    echec: Option<String>,
}

impl FournisseurFactice {
    /// Couples (volume vivant, dossier tenant lieu d'instantané).
    pub fn nouveau(table: Vec<(PathBuf, PathBuf)>) -> Self {
        // Volumes rendus absolus comme les chemins comparés (`/vol` devient
        // `X:\vol` sous Windows).
        let table = table.into_iter().map(|(v, s)| (absolu(&v), s)).collect();
        FournisseurFactice { table, echec: None }
    }

    /// Faux dont toute création échoue avec `raison`.
    pub fn en_echec(raison: &str) -> Self {
        FournisseurFactice {
            table: Vec::new(),
            echec: Some(raison.to_string()),
        }
    }
}

impl Fournisseur for FournisseurFactice {
    fn volume_de(&mut self, chemin: &Path) -> Result<PathBuf, String> {
        if let Some(e) = &self.echec {
            return Err(e.clone());
        }
        self.table
            .iter()
            .filter(|(v, _)| reste_sous(chemin, v).is_some())
            .max_by_key(|(v, _)| morceaux(v).len())
            .map(|(v, _)| v.clone())
            .ok_or_else(|| "volume inconnu du faux fournisseur".to_string())
    }

    fn creer(&mut self, volume: &Path) -> Result<PathBuf, String> {
        if let Some(e) = &self.echec {
            return Err(e.clone());
        }
        self.table
            .iter()
            .find(|(v, _)| v == volume)
            .map(|(_, s)| s.clone())
            .ok_or_else(|| "volume inconnu du faux fournisseur".to_string())
    }
}

/// Chemin de `chemin` (absolu, sur le volume monté en `point_montage`) dans
/// l'instantané d'objet périphérique `peripherique` (fonction pure) :
/// `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1`, `C:\` et `C:\a\b.txt`
/// donnent `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1\a\b.txt`. `None` si
/// `chemin` n'est pas sous `point_montage` (comparaison sans casse, par
/// composants entiers).
pub fn chemin_dans_instantane(
    peripherique: &str,
    point_montage: &str,
    chemin: &str,
) -> Option<String> {
    let mont = point_montage.trim_end_matches(['\\', '/']);
    let tete: String = chemin.chars().take(mont.chars().count()).collect();
    if tete.to_lowercase() != mont.to_lowercase() {
        return None;
    }
    let reste = &chemin[tete.len()..];
    // Frontière de composant : rien, ou un séparateur.
    if !reste.is_empty() && !reste.starts_with(['\\', '/']) {
        return None;
    }
    let reste = reste.trim_start_matches(['\\', '/']);
    let base = peripherique.trim_end_matches(['\\', '/']);
    Some(if reste.is_empty() {
        format!("{base}\\")
    } else {
        format!("{base}\\{}", reste.replace('/', "\\"))
    })
}

/// Prépare un chemin pour la recherche de son volume (fonction pure) : retire le
/// préfixe `\\?\` d'un chemin à lettre de lecteur et refuse ce que VSS ne prend
/// pas en charge (chemin réseau UNC, périphériques `\\.\`, `\\?\Volume{…}`).
pub fn normaliser_volume_candidat(chemin: &str) -> Result<String, String> {
    let t = chemin.replace('/', "\\");
    if let Some(reste) = t.strip_prefix("\\\\?\\") {
        let mut c = reste.chars();
        return match (c.next(), c.next()) {
            (Some(l), Some(':')) if l.is_ascii_alphabetic() => Ok(reste.to_string()),
            _ if reste.to_lowercase().starts_with("unc\\") => {
                Err("chemin réseau (UNC) non pris en charge par VSS".to_string())
            }
            _ => Err("chemin de périphérique non pris en charge par VSS".to_string()),
        };
    }
    if t.starts_with("\\\\") {
        return Err("chemin réseau (UNC) non pris en charge par VSS".to_string());
    }
    Ok(t)
}

// ---------------------------------------------------------------------------
// Description COM faite main
// ---------------------------------------------------------------------------

/// Tables virtuelles de `IVssBackupComponents` et `IVssAsync` écrites à la main,
/// et séquence de création d'un instantané temporaire sans writers.
///
/// SOURCE DE L'ORDRE DES MÉTHODES : `vsbackup.h` du SDK Windows
/// (`IVssBackupComponents`, IID 665c1d5f-c218-414d-a05d-7fef5f9d5c86), recoupé
/// avec la déclaration `RIDL!` du crate `winapi` (`um/vsbackup.rs`) et la
/// documentation Microsoft Learn de l'interface. Une erreur d'index appellerait
/// une AUTRE méthode : des assertions de compilation (`const _`) fixent la
/// position de chaque méthode utilisée ET la taille totale de la table
/// (3 méthodes d'`IUnknown` + 48 d'`IVssBackupComponents`).
///
/// Le module est compilé sur toutes les plateformes pour être testé sous Linux
/// avec un faux objet COM ; seul Windows s'en sert pour de vrai.
// Décrit la disposition COMPLÈTE des tables : bien des champs ne sont jamais lus.
#[allow(dead_code)]
mod com {
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    /// `GUID` (16 octets), passé par valeur aux méthodes COM.
    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
    pub struct Guid {
        pub d1: u32,
        pub d2: u16,
        pub d3: u16,
        pub d4: [u8; 8],
    }

    /// `GUID_NULL` : « fournisseur par défaut ».
    pub const GUID_NUL: Guid = Guid {
        d1: 0,
        d2: 0,
        d3: 0,
        d4: [0; 8],
    };

    /// `VSS_SNAPSHOT_PROP` (vss.h) : mêmes champs, même ordre, même taille.
    #[repr(C)]
    pub struct ProprietesInstantane {
        pub id_instantane: Guid,
        pub id_ensemble: Guid,
        pub nombre: i32,
        pub peripherique: *mut u16,
        pub volume_original: *mut u16,
        pub machine_origine: *mut u16,
        pub machine_service: *mut u16,
        pub nom_expose: *mut u16,
        pub chemin_expose: *mut u16,
        pub fournisseur: Guid,
        pub attributs: i32,
        pub creation: i64,
        pub etat: i32,
    }

    // Valeurs vérifiées dans les sources du crate `windows` 0.62
    // (`Win32::Storage::Vss`) ; un test Windows les compare.
    /// `VSS_BT_COPY`.
    pub const VSS_BT_COPY: i32 = 5;
    /// `VSS_CTX_FILE_SHARE_BACKUP` (= `VSS_VOLSNAP_ATTR_NO_WRITERS`) : instantané
    /// automatique, non persistant, sans writers.
    pub const VSS_CTX_FILE_SHARE_BACKUP: i32 = 16;
    pub const VSS_S_ASYNC_PENDING: i32 = 0x0004_2309;
    pub const VSS_S_ASYNC_FINISHED: i32 = 0x0004_230A;
    pub const VSS_S_ASYNC_CANCELLED: i32 = 0x0004_230B;
    pub const VSS_E_BAD_STATE: i32 = 0x8004_2301_u32 as i32;
    pub const VSS_E_SNAPSHOT_SET_IN_PROGRESS: i32 = 0x8004_2316_u32 as i32;

    type Emplacement = *const c_void;

    /// Table virtuelle de `IVssBackupComponents`. Les méthodes inutilisées sont de
    /// simples emplacements (`Emplacement`) : seule leur position compte.
    #[repr(C)]
    pub struct TableSauvegarde {
        pub query_interface: Emplacement,
        pub add_ref: Emplacement,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub get_writer_components_count: Emplacement, // 1
        pub get_writer_components: Emplacement,       // 2
        pub initialize_for_backup: unsafe extern "system" fn(*mut c_void, *const u16) -> i32, // 3
        pub set_backup_state: unsafe extern "system" fn(*mut c_void, bool, bool, i32, bool) -> i32, // 4
        pub initialize_for_restore: Emplacement, // 5
        pub set_restore_state: Emplacement,      // 6
        pub gather_writer_metadata: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32, // 7
        pub get_writer_metadata_count: Emplacement, // 8
        pub get_writer_metadata: Emplacement,       // 9
        pub free_writer_metadata: Emplacement,      // 10
        pub add_component: Emplacement,             // 11
        pub prepare_for_backup: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32, // 12
        pub abort_backup: Emplacement,                     // 13
        pub gather_writer_status: Emplacement,             // 14
        pub get_writer_status_count: Emplacement,          // 15
        pub free_writer_status: Emplacement,               // 16
        pub get_writer_status: Emplacement,                // 17
        pub set_backup_succeeded: Emplacement,             // 18
        pub set_backup_options: Emplacement,               // 19
        pub set_selected_for_restore: Emplacement,         // 20
        pub set_restore_options: Emplacement,              // 21
        pub set_additional_restores: Emplacement,          // 22
        pub set_previous_backup_stamp: Emplacement,        // 23
        pub save_as_xml: Emplacement,                      // 24
        pub backup_complete: Emplacement,                  // 25
        pub add_alternative_location_mapping: Emplacement, // 26
        pub add_restore_subcomponent: Emplacement,         // 27
        pub set_file_restore_status: Emplacement,          // 28
        pub add_new_target: Emplacement,                   // 29
        pub set_ranges_file_path: Emplacement,             // 30
        pub pre_restore: Emplacement,                      // 31
        pub post_restore: Emplacement,                     // 32
        pub set_context: unsafe extern "system" fn(*mut c_void, i32) -> i32, // 33
        pub start_snapshot_set: unsafe extern "system" fn(*mut c_void, *mut Guid) -> i32, // 34
        pub add_to_snapshot_set:
            unsafe extern "system" fn(*mut c_void, *const u16, Guid, *mut Guid) -> i32, // 35
        pub do_snapshot_set: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32, // 36
        pub delete_snapshots: Emplacement,                 // 37
        pub import_snapshots: Emplacement,                 // 38
        pub break_snapshot_set: Emplacement,               // 39
        pub get_snapshot_properties:
            unsafe extern "system" fn(*mut c_void, Guid, *mut ProprietesInstantane) -> i32, // 40
        pub query: Emplacement,                            // 41
        pub is_volume_supported:
            unsafe extern "system" fn(*mut c_void, Guid, *const u16, *mut i32) -> i32, // 42
        pub disable_writer_classes: Emplacement,           // 43
        pub enable_writer_classes: Emplacement,            // 44
        pub disable_writer_instances: Emplacement,         // 45
        pub expose_snapshot: Emplacement,                  // 46
        pub revert_to_snapshot: Emplacement,               // 47
        pub query_revert_status: Emplacement,              // 48
    }

    /// Table virtuelle de `IVssAsync` (vss.h : Cancel, Wait, QueryStatus).
    #[repr(C)]
    pub struct TableAsynchrone {
        pub query_interface: Emplacement,
        pub add_ref: Emplacement,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub cancel: unsafe extern "system" fn(*mut c_void) -> i32,
        pub wait: unsafe extern "system" fn(*mut c_void, u32) -> i32,
        pub query_status: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    }

    const MOT: usize = std::mem::size_of::<usize>();

    // Position (0 = QueryInterface) de chaque méthode utilisée : 3 emplacements
    // d'IUnknown, puis le rang (en commençant à 1) dans vsbackup.h.
    const _: () = {
        use std::mem::offset_of;
        assert!(std::mem::size_of::<TableSauvegarde>() == (3 + 48) * MOT);
        assert!(offset_of!(TableSauvegarde, release) == 2 * MOT);
        assert!(offset_of!(TableSauvegarde, initialize_for_backup) == (3 + 2) * MOT);
        assert!(offset_of!(TableSauvegarde, set_backup_state) == (3 + 3) * MOT);
        assert!(offset_of!(TableSauvegarde, gather_writer_metadata) == (3 + 6) * MOT);
        assert!(offset_of!(TableSauvegarde, prepare_for_backup) == (3 + 11) * MOT);
        assert!(offset_of!(TableSauvegarde, set_context) == (3 + 32) * MOT);
        assert!(offset_of!(TableSauvegarde, start_snapshot_set) == (3 + 33) * MOT);
        assert!(offset_of!(TableSauvegarde, add_to_snapshot_set) == (3 + 34) * MOT);
        assert!(offset_of!(TableSauvegarde, do_snapshot_set) == (3 + 35) * MOT);
        assert!(offset_of!(TableSauvegarde, get_snapshot_properties) == (3 + 39) * MOT);
        assert!(offset_of!(TableSauvegarde, is_volume_supported) == (3 + 41) * MOT);
        assert!(offset_of!(TableSauvegarde, query_revert_status) == (3 + 47) * MOT);
        assert!(std::mem::size_of::<TableAsynchrone>() == 6 * MOT);
        assert!(offset_of!(TableAsynchrone, cancel) == 3 * MOT);
        assert!(offset_of!(TableAsynchrone, wait) == 4 * MOT);
        assert!(offset_of!(TableAsynchrone, query_status) == 5 * MOT);
        assert!(std::mem::size_of::<Guid>() == 16);
    };

    /// Création d'un objet `IVssBackupComponents` (`CreateVssBackupComponentsInternal`).
    pub type CreerFn = unsafe extern "system" fn(*mut *mut c_void) -> i32;
    /// `VssFreeSnapshotPropertiesInternal`.
    pub type LibererProprietesFn = unsafe extern "system" fn(*mut ProprietesInstantane);

    /// Points d'entrée de `vssapi.dll`.
    #[derive(Clone, Copy)]
    pub struct ApiVss {
        pub creer: CreerFn,
        pub liberer_proprietes: LibererProprietesFn,
    }

    /// Échec d'une étape : message lisible et HRESULT (0 si sans objet).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Echec {
        pub message: String,
        pub hresult: i32,
    }

    /// Explication d'un HRESULT fréquent (fonction pure).
    pub fn expliquer(hr: i32) -> &'static str {
        match hr as u32 {
            0x8007_0005 => "accès refusé : droits d'administrateur requis",
            0x8004_2301 => "état incorrect de la séquence VSS",
            0x8004_2302 => "erreur inattendue du service VSS",
            0x8004_2306 => "un fournisseur a refusé l'opération",
            0x8004_230C | 0x8004_230E => "volume non pris en charge par VSS",
            0x8004_2316 => "un autre jeu d'instantanés est en cours de création",
            0x8004_2317 => "nombre maximal d'instantanés atteint",
            0x8004_231F => "espace de stockage insuffisant pour l'instantané",
            0x8007_0422 => "le service Cliché instantané de volume est désactivé",
            _ => "",
        }
    }

    fn echec(etape: &str, hr: i32) -> Echec {
        let e = expliquer(hr);
        Echec {
            message: if e.is_empty() {
                format!("{etape} a échoué (HRESULT 0x{:08X})", hr as u32)
            } else {
                format!("{etape} a échoué : {e} (HRESULT 0x{:08X})", hr as u32)
            },
            hresult: hr,
        }
    }

    fn verifier(hr: i32, etape: &str) -> Result<(), Echec> {
        if hr < 0 {
            Err(echec(etape, hr))
        } else {
            Ok(())
        }
    }

    /// Lit une chaîne UTF-16 terminée par 0 (au plus 32 768 unités).
    ///
    /// # Safety
    /// `p` est nul ou pointe vers une chaîne UTF-16 terminée par 0.
    unsafe fn lire_chaine(p: *const u16) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let mut n = 0;
        // SAFETY: la précondition garantit une terminaison par 0 ; la borne
        // limite la lecture si elle était violée.
        while n < 32_768 && unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: `n` unités ont été lues sans quitter la chaîne.
        let unites = unsafe { std::slice::from_raw_parts(p, n) };
        Some(String::from_utf16_lossy(unites))
    }

    /// Objet `IVssAsync` : libéré à la destruction.
    struct Asynchrone(*mut c_void);

    impl Asynchrone {
        fn table(&self) -> &TableAsynchrone {
            // SAFETY: `self.0` est un pointeur d'interface COM non nul (vérifié à la
            // construction) dont le premier mot désigne la table virtuelle, valide
            // tant que l'objet vit.
            unsafe { &**(self.0 as *const *const TableAsynchrone) }
        }

        /// Attend la fin de l'opération (au plus `delai`) ; la seule vérité est
        /// `QueryStatus`.
        fn attendre(&self, delai: Duration, etape: &str) -> Result<(), Echec> {
            let debut = Instant::now();
            loop {
                // SAFETY: interface valide ; `Wait` ne lit aucun pointeur. Son
                // résultat est ignoré : `QueryStatus` fait foi.
                let _ = unsafe { (self.table().wait)(self.0, 1000) };
                let mut resultat: i32 = 0;
                let mut reserve: i32 = 0;
                // SAFETY: deux emplacements valides, écrits par l'appel.
                let r = unsafe { (self.table().query_status)(self.0, &mut resultat, &mut reserve) };
                let statut = if r == 0 { resultat } else { r };
                match statut {
                    VSS_S_ASYNC_FINISHED => return Ok(()),
                    VSS_S_ASYNC_PENDING => {
                        if debut.elapsed() >= delai {
                            // SAFETY: interface valide ; l'annulation est au mieux.
                            let _ = unsafe { (self.table().cancel)(self.0) };
                            return Err(Echec {
                                message: format!("{etape} : délai dépassé ({} s)", delai.as_secs()),
                                hresult: 0,
                            });
                        }
                    }
                    VSS_S_ASYNC_CANCELLED => {
                        return Err(Echec {
                            message: format!("{etape} : opération annulée"),
                            hresult: 0,
                        })
                    }
                    autre if autre < 0 => return Err(echec(etape, autre)),
                    autre => {
                        return Err(Echec {
                            message: format!("{etape} : statut inattendu 0x{:08X}", autre as u32),
                            hresult: 0,
                        })
                    }
                }
            }
        }
    }

    impl Drop for Asynchrone {
        fn drop(&mut self) {
            // SAFETY: l'objet a été obtenu par une méthode qui l'a rendu avec un
            // compteur de références ; `Release` n'est appelé qu'ici, une fois.
            unsafe {
                (self.table().release)(self.0);
            }
        }
    }

    /// Objet `IVssBackupComponents`. Sa destruction (`Release`) fait supprimer
    /// par Windows les instantanés non persistants qu'il a créés.
    pub struct Sauvegarde(*mut c_void);

    impl Sauvegarde {
        fn table(&self) -> &TableSauvegarde {
            // SAFETY: `self.0` est un pointeur d'interface COM non nul (vérifié à la
            // construction) dont le premier mot désigne la table virtuelle, valide
            // tant que l'objet vit.
            unsafe { &**(self.0 as *const *const TableSauvegarde) }
        }

        fn creer(api: &ApiVss) -> Result<Sauvegarde, Echec> {
            let mut p: *mut c_void = std::ptr::null_mut();
            // SAFETY: `p` est un emplacement valide où l'appel écrit le pointeur.
            let hr = unsafe { (api.creer)(&mut p) };
            verifier(hr, "CreateVssBackupComponents")?;
            if p.is_null() {
                return Err(Echec {
                    message: "CreateVssBackupComponents n'a rendu aucun objet".to_string(),
                    hresult: 0,
                });
            }
            Ok(Sauvegarde(p))
        }

        fn asynchrone(&self, p: *mut c_void, etape: &str) -> Result<Asynchrone, Echec> {
            if p.is_null() {
                return Err(Echec {
                    message: format!("{etape} n'a rendu aucun objet asynchrone"),
                    hresult: 0,
                });
            }
            Ok(Asynchrone(p))
        }
    }

    impl Drop for Sauvegarde {
        fn drop(&mut self) {
            // SAFETY: objet obtenu de `creer`, libéré une seule fois ici. Un
            // jeu d'instantanés non terminé est abandonné par la libération.
            unsafe {
                (self.table().release)(self.0);
            }
        }
    }

    /// Crée un instantané du volume `volume` (UTF-16 terminé par 0, point de
    /// montage avec antislash final, ex. `C:\`). Renvoie l'objet qui le maintient
    /// en vie et le nom de périphérique de l'instantané.
    ///
    /// Séquence (plan v0.3 §5) : InitializeForBackup, SetContext(FILE_SHARE_BACKUP),
    /// SetBackupState(false, false, VSS_BT_COPY, false), [GatherWriterMetadata],
    /// IsVolumeSupported, StartSnapshotSet, AddToSnapshotSet, DoSnapshotSet,
    /// GetSnapshotProperties (PrepareForBackup est interdit dans ce contexte). `avec_metadonnees` ajoute l'étape
    /// GatherWriterMetadata (reprise si le service refuse la séquence courte).
    pub fn creer_instantane(
        api: &ApiVss,
        volume: &[u16],
        avec_metadonnees: bool,
        delai: Duration,
    ) -> Result<(Sauvegarde, String), Echec> {
        let s = Sauvegarde::creer(api)?;
        let p = s.0;
        let table = s.table();
        let mut a: *mut c_void = std::ptr::null_mut();
        let mut supporte: i32 = 0;
        let mut ensemble = Guid::default();
        let mut instantane = Guid::default();
        // SAFETY: `p` est une interface valide tant que `s` vit (table lue par
        // `s.table()`) ; chaque pointeur passé désigne une variable locale valide
        // pendant l'appel, `volume` est terminé par 0, et la signature de chaque
        // méthode est celle de vsbackup.h (positions vérifiées par les assertions
        // de compilation ci-dessus).
        unsafe {
            verifier(
                (table.initialize_for_backup)(p, std::ptr::null()),
                "InitializeForBackup",
            )?;
            verifier(
                (table.set_context)(p, VSS_CTX_FILE_SHARE_BACKUP),
                "SetContext",
            )?;
            verifier(
                (table.set_backup_state)(p, false, false, VSS_BT_COPY, false),
                "SetBackupState",
            )?;
            if avec_metadonnees {
                verifier(
                    (table.gather_writer_metadata)(p, &mut a),
                    "GatherWriterMetadata",
                )?;
                s.asynchrone(a, "GatherWriterMetadata")?
                    .attendre(delai, "GatherWriterMetadata")?;
            }
            verifier(
                (table.is_volume_supported)(p, GUID_NUL, volume.as_ptr(), &mut supporte),
                "IsVolumeSupported",
            )?;
            if supporte == 0 {
                return Err(Echec {
                    message: "le volume n'est pas pris en charge par VSS (système de fichiers \
                              ou support non pris en charge)"
                        .to_string(),
                    hresult: 0,
                });
            }
            verifier(
                (table.start_snapshot_set)(p, &mut ensemble),
                "StartSnapshotSet",
            )?;
            verifier(
                (table.add_to_snapshot_set)(p, volume.as_ptr(), GUID_NUL, &mut instantane),
                "AddToSnapshotSet",
            )?;
            // Pas de PrepareForBackup : en contexte VSS_CTX_FILE_SHARE_BACKUP
            // (sans writers), la documentation Microsoft (« Shadow Copy Creation
            // Details ») indique qu'il renvoie une erreur (VSS_E_BAD_STATE).
            a = std::ptr::null_mut();
            verifier((table.do_snapshot_set)(p, &mut a), "DoSnapshotSet")?;
            s.asynchrone(a, "DoSnapshotSet")?
                .attendre(delai, "DoSnapshotSet")?;
        }
        // SAFETY: structure de sortie entièrement à zéro (types plain-old-data).
        let mut prop: ProprietesInstantane = unsafe { std::mem::zeroed() };
        // SAFETY: interface valide ; `prop` est un emplacement valide.
        let hr = unsafe { (table.get_snapshot_properties)(p, instantane, &mut prop) };
        verifier(hr, "GetSnapshotProperties")?;
        // SAFETY: `peripherique` est nul ou une chaîne terminée par 0 allouée par VSS,
        // valide jusqu'à `liberer_proprietes`.
        let peripherique = unsafe { lire_chaine(prop.peripherique) };
        // SAFETY: `prop` a été remplie par `GetSnapshotProperties` ; elle est
        // libérée une seule fois.
        unsafe { (api.liberer_proprietes)(&mut prop) };
        match peripherique {
            Some(d) if !d.is_empty() => Ok((s, d)),
            _ => Err(Echec {
                message: "GetSnapshotProperties n'a pas donné le périphérique de l'instantané"
                    .to_string(),
                hresult: 0,
            }),
        }
    }

    /// Nombre de tentatives quand un autre jeu d'instantanés est en cours.
    const TENTATIVES_OCCUPE: u32 = 3;

    /// [`creer_instantane`] avec reprises : séquence courte d'abord ; si le
    /// service répond « état incorrect », séquence avec GatherWriterMetadata ;
    /// si un autre jeu d'instantanés est en cours, nouvelle tentative après
    /// `pause` (trois au plus).
    pub fn creer_avec_reprises(
        api: &ApiVss,
        volume: &[u16],
        delai: Duration,
        pause: &dyn Fn(Duration),
    ) -> Result<(Sauvegarde, String), String> {
        let mut tentative = 1;
        loop {
            let r = match creer_instantane(api, volume, false, delai) {
                Err(e) if e.hresult == VSS_E_BAD_STATE => {
                    creer_instantane(api, volume, true, delai)
                }
                autre => autre,
            };
            match r {
                Ok(x) => return Ok(x),
                Err(e)
                    if e.hresult == VSS_E_SNAPSHOT_SET_IN_PROGRESS
                        && tentative < TENTATIVES_OCCUPE =>
                {
                    tentative += 1;
                    pause(Duration::from_secs(5));
                }
                Err(e) => return Err(e.message),
            }
        }
    }

    #[cfg(test)]
    pub(super) mod faux {
        //! Faux objet COM : mêmes tables virtuelles, fonctions Rust qui notent les
        //! appels. Vérifie la séquence, la gestion d'erreur et la libération.
        use super::*;
        use std::cell::RefCell;

        #[derive(Default)]
        pub struct Config {
            /// Méthode qui échoue, avec son HRESULT, un nombre limité de fois.
            pub echec: Option<(&'static str, i32, u32)>,
            /// Statut renvoyé par QueryStatus.
            pub statut: i32,
            pub volume_supporte: bool,
        }

        thread_local! {
            pub static APPELS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            pub static CONFIG: RefCell<Config> = RefCell::new(Config::default());
        }

        pub fn initialiser(config: Config) {
            APPELS.with(|a| a.borrow_mut().clear());
            CONFIG.with(|c| *c.borrow_mut() = config);
        }

        pub fn appels() -> Vec<String> {
            APPELS.with(|a| a.borrow().clone())
        }

        fn noter(nom: &str) -> i32 {
            APPELS.with(|a| a.borrow_mut().push(nom.to_string()));
            CONFIG.with(|c| {
                let mut c = c.borrow_mut();
                if let Some((n, hr, restants)) = c.echec.as_mut() {
                    if *n == nom && *restants > 0 {
                        *restants -= 1;
                        return *hr;
                    }
                }
                0
            })
        }

        #[repr(C)]
        struct Objet<T> {
            table: *const T,
        }

        unsafe extern "system" fn lib_sauv(p: *mut c_void) -> u32 {
            noter("Release");
            // SAFETY: `p` vient de `Box::into_raw` dans `nouvel_objet`.
            drop(unsafe { Box::from_raw(p as *mut Objet<TableSauvegarde>) });
            0
        }
        unsafe extern "system" fn lib_async(p: *mut c_void) -> u32 {
            noter("ReleaseAsync");
            // SAFETY: `p` vient de `Box::into_raw` dans `nouvel_async`.
            drop(unsafe { Box::from_raw(p as *mut Objet<TableAsynchrone>) });
            0
        }
        unsafe extern "system" fn init(_: *mut c_void, x: *const u16) -> i32 {
            assert!(x.is_null());
            noter("InitializeForBackup")
        }
        unsafe extern "system" fn contexte(_: *mut c_void, c: i32) -> i32 {
            assert_eq!(c, VSS_CTX_FILE_SHARE_BACKUP);
            noter("SetContext")
        }
        unsafe extern "system" fn etat(_: *mut c_void, a: bool, b: bool, t: i32, d: bool) -> i32 {
            assert!(!a && !b && !d);
            assert_eq!(t, VSS_BT_COPY);
            noter("SetBackupState")
        }
        fn nouvel_async(sortie: *mut *mut c_void) {
            let o = Box::new(Objet::<TableAsynchrone> {
                table: Box::leak(Box::new(TableAsynchrone {
                    query_interface: std::ptr::null(),
                    add_ref: std::ptr::null(),
                    release: lib_async,
                    cancel: annuler,
                    wait: attendre,
                    query_status: statut,
                })),
            });
            // SAFETY: `sortie` est l'emplacement fourni par l'appelant.
            unsafe { *sortie = Box::into_raw(o).cast() };
        }
        unsafe extern "system" fn annuler(_: *mut c_void) -> i32 {
            noter("Cancel")
        }
        unsafe extern "system" fn attendre(_: *mut c_void, _: u32) -> i32 {
            0
        }
        unsafe extern "system" fn statut(_: *mut c_void, hr: *mut i32, r: *mut i32) -> i32 {
            noter("QueryStatus");
            // SAFETY: emplacements fournis par l'appelant.
            unsafe {
                *hr = CONFIG.with(|c| c.borrow().statut);
                *r = 0;
            }
            0
        }
        unsafe extern "system" fn rassembler(_: *mut c_void, a: *mut *mut c_void) -> i32 {
            let hr = noter("GatherWriterMetadata");
            nouvel_async(a);
            hr
        }
        unsafe extern "system" fn preparer(_: *mut c_void, a: *mut *mut c_void) -> i32 {
            let hr = noter("PrepareForBackup");
            nouvel_async(a);
            hr
        }
        unsafe extern "system" fn instantane(_: *mut c_void, a: *mut *mut c_void) -> i32 {
            let hr = noter("DoSnapshotSet");
            nouvel_async(a);
            hr
        }
        unsafe extern "system" fn demarrer(_: *mut c_void, g: *mut Guid) -> i32 {
            // SAFETY: emplacement fourni par l'appelant.
            unsafe {
                *g = Guid {
                    d1: 1,
                    ..Guid::default()
                }
            };
            noter("StartSnapshotSet")
        }
        unsafe extern "system" fn ajouter(
            _: *mut c_void,
            v: *const u16,
            f: Guid,
            g: *mut Guid,
        ) -> i32 {
            assert!(!v.is_null());
            assert_eq!(f, GUID_NUL);
            // SAFETY: emplacement fourni par l'appelant.
            unsafe {
                *g = Guid {
                    d1: 2,
                    ..Guid::default()
                }
            };
            noter("AddToSnapshotSet")
        }
        unsafe extern "system" fn supporte(
            _: *mut c_void,
            f: Guid,
            v: *const u16,
            s: *mut i32,
        ) -> i32 {
            assert_eq!(f, GUID_NUL);
            assert!(!v.is_null());
            // SAFETY: emplacement fourni par l'appelant.
            unsafe { *s = CONFIG.with(|c| i32::from(c.borrow().volume_supporte)) };
            noter("IsVolumeSupported")
        }
        unsafe extern "system" fn proprietes(
            _: *mut c_void,
            id: Guid,
            p: *mut ProprietesInstantane,
        ) -> i32 {
            assert_eq!(
                id.d1, 2,
                "l'identifiant rendu par AddToSnapshotSet est repassé"
            );
            let nom: Vec<u16> = "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy9\0"
                .encode_utf16()
                .collect();
            // SAFETY: structure fournie par l'appelant.
            unsafe { (*p).peripherique = Box::leak(nom.into_boxed_slice()).as_mut_ptr() };
            noter("GetSnapshotProperties")
        }
        unsafe extern "system" fn liberer_props(_: *mut ProprietesInstantane) {
            noter("VssFreeSnapshotProperties");
        }
        unsafe extern "system" fn creer(sortie: *mut *mut c_void) -> i32 {
            let hr = noter("CreateVssBackupComponents");
            if hr < 0 {
                return hr;
            }
            let vide: Emplacement = std::ptr::null();
            let table = Box::leak(Box::new(TableSauvegarde {
                query_interface: vide,
                add_ref: vide,
                release: lib_sauv,
                get_writer_components_count: vide,
                get_writer_components: vide,
                initialize_for_backup: init,
                set_backup_state: etat,
                initialize_for_restore: vide,
                set_restore_state: vide,
                gather_writer_metadata: rassembler,
                get_writer_metadata_count: vide,
                get_writer_metadata: vide,
                free_writer_metadata: vide,
                add_component: vide,
                prepare_for_backup: preparer,
                abort_backup: vide,
                gather_writer_status: vide,
                get_writer_status_count: vide,
                free_writer_status: vide,
                get_writer_status: vide,
                set_backup_succeeded: vide,
                set_backup_options: vide,
                set_selected_for_restore: vide,
                set_restore_options: vide,
                set_additional_restores: vide,
                set_previous_backup_stamp: vide,
                save_as_xml: vide,
                backup_complete: vide,
                add_alternative_location_mapping: vide,
                add_restore_subcomponent: vide,
                set_file_restore_status: vide,
                add_new_target: vide,
                set_ranges_file_path: vide,
                pre_restore: vide,
                post_restore: vide,
                set_context: contexte,
                start_snapshot_set: demarrer,
                add_to_snapshot_set: ajouter,
                do_snapshot_set: instantane,
                delete_snapshots: vide,
                import_snapshots: vide,
                break_snapshot_set: vide,
                get_snapshot_properties: proprietes,
                query: vide,
                is_volume_supported: supporte,
                disable_writer_classes: vide,
                enable_writer_classes: vide,
                disable_writer_instances: vide,
                expose_snapshot: vide,
                revert_to_snapshot: vide,
                query_revert_status: vide,
            }));
            let o = Box::new(Objet::<TableSauvegarde> { table });
            // SAFETY: `sortie` est l'emplacement fourni par l'appelant.
            unsafe { *sortie = Box::into_raw(o).cast() };
            0
        }

        pub fn api() -> ApiVss {
            ApiVss {
                creer,
                liberer_proprietes: liberer_props,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::faux::*;
        use super::*;

        fn volume() -> Vec<u16> {
            "C:\\\0".encode_utf16().collect()
        }

        fn config() -> Config {
            Config {
                statut: VSS_S_ASYNC_FINISHED,
                volume_supporte: true,
                ..Config::default()
            }
        }

        #[test]
        fn sequence_complete_et_liberation() {
            initialiser(config());
            let (s, dev) =
                creer_instantane(&api(), &volume(), false, Duration::from_secs(1)).unwrap();
            assert_eq!(dev, "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy9");
            let attendu = [
                "CreateVssBackupComponents",
                "InitializeForBackup",
                "SetContext",
                "SetBackupState",
                "IsVolumeSupported",
                "StartSnapshotSet",
                "AddToSnapshotSet",
                "DoSnapshotSet",
                "QueryStatus",
                "ReleaseAsync",
                "GetSnapshotProperties",
                "VssFreeSnapshotProperties",
            ];
            assert_eq!(appels(), attendu);
            drop(s);
            assert_eq!(appels().last().map(String::as_str), Some("Release"));
        }

        #[test]
        fn variante_avec_metadonnees() {
            initialiser(config());
            let (_s, _) =
                creer_instantane(&api(), &volume(), true, Duration::from_secs(1)).unwrap();
            let a = appels();
            let g = a.iter().position(|x| x == "GatherWriterMetadata").unwrap();
            let sup = a.iter().position(|x| x == "IsVolumeSupported").unwrap();
            assert!(g < sup);
        }

        #[test]
        fn echec_a_chaque_etape_libere_l_objet() {
            for etape in [
                "InitializeForBackup",
                "SetContext",
                "SetBackupState",
                "IsVolumeSupported",
                "StartSnapshotSet",
                "AddToSnapshotSet",
                "DoSnapshotSet",
                "GetSnapshotProperties",
            ] {
                initialiser(Config {
                    echec: Some((etape, 0x8007_0005_u32 as i32, 1)),
                    ..config()
                });
                let e = creer_instantane(&api(), &volume(), false, Duration::from_secs(1))
                    .err()
                    .unwrap_or_else(|| panic!("{etape} devait échouer"));
                assert!(e.message.contains(etape), "{}", e.message);
                assert!(e.message.contains("accès refusé"), "{}", e.message);
                let a = appels();
                assert_eq!(
                    a.iter().filter(|x| *x == "Release").count(),
                    1,
                    "{etape} : l'objet est libéré : {a:?}"
                );
            }
        }

        #[test]
        fn volume_non_pris_en_charge() {
            initialiser(Config {
                volume_supporte: false,
                ..config()
            });
            let e = creer_instantane(&api(), &volume(), false, Duration::from_secs(1))
                .err()
                .unwrap();
            assert!(e.message.contains("pas pris en charge"));
            assert!(!appels().contains(&"StartSnapshotSet".to_string()));
            assert!(appels().contains(&"Release".to_string()));
        }

        #[test]
        fn delai_depasse_annule() {
            initialiser(Config {
                statut: VSS_S_ASYNC_PENDING,
                ..config()
            });
            let e = creer_instantane(&api(), &volume(), false, Duration::from_millis(20))
                .err()
                .unwrap();
            assert!(e.message.contains("délai dépassé"), "{}", e.message);
            assert!(appels().contains(&"Cancel".to_string()));
        }

        #[test]
        fn statut_asynchrone_en_erreur_ou_annule() {
            initialiser(Config {
                statut: 0x8004_2302_u32 as i32,
                ..config()
            });
            let e = creer_instantane(&api(), &volume(), false, Duration::from_secs(1))
                .err()
                .unwrap();
            assert!(e.message.contains("DoSnapshotSet"), "{}", e.message);
            initialiser(Config {
                statut: VSS_S_ASYNC_CANCELLED,
                ..config()
            });
            let e = creer_instantane(&api(), &volume(), false, Duration::from_secs(1))
                .err()
                .unwrap();
            assert!(e.message.contains("annulée"));
        }

        #[test]
        fn reprise_si_etat_incorrect() {
            initialiser(Config {
                echec: Some(("AddToSnapshotSet", VSS_E_BAD_STATE, 1)),
                ..config()
            });
            let (_s, _) =
                creer_avec_reprises(&api(), &volume(), Duration::from_secs(1), &|_| {}).unwrap();
            let a = appels();
            assert_eq!(a.iter().filter(|x| *x == "GatherWriterMetadata").count(), 1);
            assert_eq!(
                a.iter().filter(|x| *x == "Release").count(),
                1,
                "le premier objet est libéré"
            );
        }

        #[test]
        fn reprise_si_autre_jeu_en_cours_puis_abandon() {
            use std::cell::Cell;
            initialiser(Config {
                echec: Some(("StartSnapshotSet", VSS_E_SNAPSHOT_SET_IN_PROGRESS, 99)),
                ..config()
            });
            let pauses = Cell::new(0);
            let e = creer_avec_reprises(&api(), &volume(), Duration::from_secs(1), &|d| {
                assert_eq!(d, Duration::from_secs(5));
                pauses.set(pauses.get() + 1);
            })
            .err()
            .unwrap();
            assert!(e.contains("StartSnapshotSet"), "{e}");
            assert_eq!(pauses.get(), 2, "trois tentatives, deux pauses");
            initialiser(Config {
                echec: Some(("StartSnapshotSet", VSS_E_SNAPSHOT_SET_IN_PROGRESS, 1)),
                ..config()
            });
            assert!(
                creer_avec_reprises(&api(), &volume(), Duration::from_secs(1), &|_| {}).is_ok()
            );
        }

        #[test]
        fn echec_de_creation_de_l_objet() {
            initialiser(Config {
                echec: Some(("CreateVssBackupComponents", 0x8007_0422_u32 as i32, 1)),
                ..config()
            });
            let e = creer_avec_reprises(&api(), &volume(), Duration::from_secs(1), &|_| {})
                .err()
                .unwrap();
            assert!(e.contains("désactivé"), "{e}");
        }

        #[test]
        fn taille_de_proprietes() {
            #[cfg(target_pointer_width = "64")]
            assert_eq!(std::mem::size_of::<ProprietesInstantane>(), 128);
            assert_eq!(expliquer(0), "");
        }
    }
}

// ---------------------------------------------------------------------------
// Windows : thread COM dédié
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod windows_imp {
    use super::com::{self, ApiVss};
    use super::{normaliser_volume_candidat, Fournisseur};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Once, OnceLock};
    use std::thread::JoinHandle;
    use std::time::Duration;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};

    // `vssapi.dll` est chargée À L'EXÉCUTION (et non liée à l'édition de liens) :
    // une exportation introuvable ne doit jamais empêcher le programme de démarrer.
    windows_link::link!("kernel32.dll" "system" fn LoadLibraryExW(lplibfilename : *const u16, hfile : *mut c_void, dwflags : u32) -> *mut c_void);
    windows_link::link!("kernel32.dll" "system" fn GetProcAddress(hmodule : *mut c_void, lpprocname : *const u8) -> *const c_void);
    windows_link::link!("ole32.dll" "system" fn CoInitializeEx(pvreserved : *const c_void, dwcoinit : u32) -> i32);
    windows_link::link!("ole32.dll" "system" fn CoUninitialize());
    windows_link::link!("ole32.dll" "system" fn CoInitializeSecurity(psecdesc : *const c_void, cauthsvc : i32, asauthsvc : *const c_void, preserved1 : *const c_void, dwauthnlevel : u32, dwimplevel : u32, pauthlist : *const c_void, dwcapabilities : u32, preserved3 : *const c_void) -> i32);

    /// `LOAD_LIBRARY_SEARCH_SYSTEM32` : jamais de DLL cherchée hors de System32.
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    /// `COINIT_MULTITHREADED`.
    const COINIT_MULTITHREADED: u32 = 0;
    /// `RPC_C_AUTHN_LEVEL_PKT_PRIVACY`.
    const AUTHN_PKT_PRIVACY: u32 = 6;
    /// `RPC_C_IMP_LEVEL_IDENTIFY`.
    const IMP_IDENTIFY: u32 = 2;
    /// `DRIVE_REMOTE`.
    const DRIVE_REMOTE: u32 = 4;
    /// Attente maximale d'une étape asynchrone VSS.
    const DELAI_ASYNC: Duration = Duration::from_secs(300);

    /// Charge `vssapi.dll` et résout ses deux points d'entrée (une seule fois).
    fn api() -> Result<&'static ApiVss, String> {
        static API: OnceLock<Result<ApiVss, String>> = OnceLock::new();
        API.get_or_init(charger).as_ref().map_err(Clone::clone)
    }

    fn charger() -> Result<ApiVss, String> {
        let nom: Vec<u16> = "vssapi.dll\0".encode_utf16().collect();
        // SAFETY: `nom` est une chaîne UTF-16 terminée par 0 ; pas de handle de fichier.
        let h = unsafe {
            LoadLibraryExW(
                nom.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if h.is_null() {
            return Err(format!(
                "vssapi.dll introuvable ({})",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `h` est un module chargé (jamais déchargé : les interfaces COM
        // créées en dépendent) ; le nom est une chaîne C terminée par 0.
        let creer =
            unsafe { GetProcAddress(h, c"CreateVssBackupComponentsInternal".as_ptr().cast()) };
        // SAFETY: idem.
        let liberer =
            unsafe { GetProcAddress(h, c"VssFreeSnapshotPropertiesInternal".as_ptr().cast()) };
        if creer.is_null() || liberer.is_null() {
            return Err("points d'entrée VSS introuvables dans vssapi.dll".to_string());
        }
        // SAFETY: signatures documentées de vsbackup.h :
        // HRESULT CreateVssBackupComponentsInternal(IVssBackupComponents **) et
        // void VssFreeSnapshotPropertiesInternal(VSS_SNAPSHOT_PROP *), toutes deux
        // STDAPICALLTYPE (`system`).
        unsafe {
            Ok(ApiVss {
                creer: std::mem::transmute::<*const c_void, com::CreerFn>(creer),
                liberer_proprietes: std::mem::transmute::<*const c_void, com::LibererProprietesFn>(
                    liberer,
                ),
            })
        }
    }

    /// Demande envoyée au thread VSS.
    struct Demande {
        /// Point de montage UTF-16 terminé par 0, avec antislash final.
        volume: Vec<u16>,
        reponse: Sender<Result<String, String>>,
    }

    /// Fournisseur réel : un thread dédié, initialisé en MTA, qui crée les
    /// instantanés et en garde les objets COM vivants. Sa destruction arrête le
    /// thread, libère les interfaces (Windows supprime alors les instantanés non
    /// persistants) puis ferme COM.
    pub struct FournisseurWindows {
        envoi: Option<Sender<Demande>>,
        thread: Option<JoinHandle<()>>,
    }

    impl FournisseurWindows {
        pub fn nouveau() -> Result<Self, String> {
            let api = api()?;
            let (envoi, recoit) = channel::<Demande>();
            let (pret_tx, pret_rx) = channel::<Result<(), String>>();
            let thread = std::thread::Builder::new()
                .name("syncrust-vss".to_string())
                .spawn(move || travailler(api, recoit, pret_tx))
                .map_err(|e| format!("thread VSS impossible à démarrer : {e}"))?;
            match pret_rx.recv() {
                Ok(Ok(())) => Ok(FournisseurWindows {
                    envoi: Some(envoi),
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => Err("le thread VSS s'est arrêté au démarrage".to_string()),
            }
        }
    }

    impl Drop for FournisseurWindows {
        fn drop(&mut self) {
            // Fermer le canal arrête la boucle du thread, qui libère les objets.
            drop(self.envoi.take());
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Corps du thread COM : MTA, un `CoInitializeSecurity` par processus.
    fn travailler(
        api: &'static ApiVss,
        recoit: Receiver<Demande>,
        pret: Sender<Result<(), String>>,
    ) {
        // SAFETY: appel sans pointeur ; apparié à `CoUninitialize` ci-dessous.
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED) };
        if hr < 0 {
            let _ = pret.send(Err(format!(
                "CoInitializeEx a échoué (0x{:08X})",
                hr as u32
            )));
            return;
        }
        static SECURITE: Once = Once::new();
        SECURITE.call_once(|| {
            // SAFETY: tous les pointeurs sont nuls (valeurs par défaut documentées).
            // Le résultat est ignoré : RPC_E_TOO_LATE (déjà fait dans le processus)
            // est toléré, et toute autre erreur se manifestera à la création.
            let _ = unsafe {
                CoInitializeSecurity(
                    std::ptr::null(),
                    -1,
                    std::ptr::null(),
                    std::ptr::null(),
                    AUTHN_PKT_PRIVACY,
                    IMP_IDENTIFY,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                )
            };
        });
        let _ = pret.send(Ok(()));
        let mut vivants: Vec<com::Sauvegarde> = Vec::new();
        while let Ok(demande) = recoit.recv() {
            let r = com::creer_avec_reprises(api, &demande.volume, DELAI_ASYNC, &|d| {
                std::thread::sleep(d)
            })
            .map(|(objet, peripherique)| {
                vivants.push(objet);
                peripherique
            });
            let _ = demande.reponse.send(r);
        }
        // Libération des interfaces AVANT la fermeture de COM.
        vivants.clear();
        // SAFETY: apparié au `CoInitializeEx` réussi de ce thread.
        unsafe { CoUninitialize() };
    }

    fn en_utf16(texte: &str) -> Vec<u16> {
        texte.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl Fournisseur for FournisseurWindows {
        fn volume_de(&mut self, chemin: &Path) -> Result<PathBuf, String> {
            let propre = normaliser_volume_candidat(&chemin.to_string_lossy())?;
            let large = crate::win::chemin_large(Path::new(&propre));
            let mut tampon = vec![0u16; 1024];
            // SAFETY: `large` est terminé par 0 ; `tampon` est un tampon valide de
            // 1024 unités dont la taille est passée.
            let ok = unsafe { GetVolumePathNameW(large.as_ptr(), tampon.as_mut_ptr(), 1024) };
            if ok == 0 {
                return Err(format!(
                    "volume introuvable ({})",
                    std::io::Error::last_os_error()
                ));
            }
            let fin = tampon.iter().position(|&c| c == 0).unwrap_or(tampon.len());
            let brut = String::from_utf16_lossy(&tampon[..fin]);
            let mut volume = normaliser_volume_candidat(&brut)?;
            if !volume.ends_with('\\') {
                volume.push('\\');
            }
            let v16 = en_utf16(&volume);
            // SAFETY: chaîne terminée par 0.
            if unsafe { GetDriveTypeW(v16.as_ptr()) } == DRIVE_REMOTE {
                return Err("lecteur réseau non pris en charge par VSS".to_string());
            }
            Ok(PathBuf::from(volume))
        }

        fn creer(&mut self, volume: &Path) -> Result<PathBuf, String> {
            let mut v: Vec<u16> = volume.as_os_str().encode_wide().collect();
            if v.last() != Some(&(b'\\' as u16)) {
                v.push(b'\\' as u16);
            }
            v.push(0);
            let (reponse, attente) = channel();
            let Some(envoi) = &self.envoi else {
                return Err("le thread VSS est arrêté".to_string());
            };
            envoi
                .send(Demande { volume: v, reponse })
                .map_err(|_| "le thread VSS est arrêté".to_string())?;
            let peripherique = attente
                .recv()
                .map_err(|_| "le thread VSS s'est arrêté pendant la création".to_string())??;
            Ok(PathBuf::from(format!(
                "{}\\",
                peripherique.trim_end_matches('\\')
            )))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::com;
        use windows::Win32::Storage::Vss as v;

        /// Les constantes recopiées dans `com` valent celles du crate `windows`.
        #[test]
        fn constantes_conformes_au_crate_windows() {
            assert_eq!(com::VSS_BT_COPY, v::VSS_BT_COPY.0);
            assert_eq!(
                com::VSS_CTX_FILE_SHARE_BACKUP,
                v::VSS_CTX_FILE_SHARE_BACKUP.0
            );
            assert_eq!(com::VSS_S_ASYNC_PENDING, v::VSS_S_ASYNC_PENDING.0);
            assert_eq!(com::VSS_S_ASYNC_FINISHED, v::VSS_S_ASYNC_FINISHED.0);
            assert_eq!(com::VSS_S_ASYNC_CANCELLED, v::VSS_S_ASYNC_CANCELLED.0);
            assert_eq!(com::VSS_E_BAD_STATE, v::VSS_E_BAD_STATE.0);
            assert_eq!(
                com::VSS_E_SNAPSHOT_SET_IN_PROGRESS,
                v::VSS_E_SNAPSHOT_SET_IN_PROGRESS.0
            );
            assert_eq!(
                std::mem::size_of::<com::ProprietesInstantane>(),
                std::mem::size_of::<v::VSS_SNAPSHOT_PROP>()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: &str = "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1";

    #[test]
    fn chemin_sous_le_point_de_montage() {
        assert_eq!(
            chemin_dans_instantane(DEV, "C:\\", "C:\\a\\b.txt").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\a\\b.txt")
        );
        assert_eq!(
            chemin_dans_instantane(&format!("{DEV}\\"), "c:", "C:/a/b").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\a\\b")
        );
        assert_eq!(
            chemin_dans_instantane(DEV, "C:\\", "C:\\").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\")
        );
    }

    #[test]
    fn chemin_hors_du_point_de_montage() {
        assert_eq!(chemin_dans_instantane(DEV, "C:\\", "D:\\a"), None);
        assert_eq!(chemin_dans_instantane(DEV, "C:\\Mnt", "C:\\Mnt2\\a"), None);
        assert_eq!(chemin_dans_instantane(DEV, "C:\\Mnt\\x", "C:\\Mnt"), None);
    }

    #[test]
    fn volume_candidat() {
        assert_eq!(normaliser_volume_candidat("C:\\a").unwrap(), "C:\\a");
        assert_eq!(normaliser_volume_candidat("C:/a/b").unwrap(), "C:\\a\\b");
        assert_eq!(normaliser_volume_candidat("\\\\?\\C:\\a").unwrap(), "C:\\a");
        for refuse in [
            "\\\\hote\\partage\\d",
            "//hote/partage",
            "\\\\?\\UNC\\hote\\partage",
            "\\\\.\\PhysicalDrive0",
            "\\\\?\\Volume{1234}\\",
        ] {
            assert!(normaliser_volume_candidat(refuse).is_err(), "{refuse}");
        }
        assert!(normaliser_volume_candidat("\\\\hote\\p")
            .unwrap_err()
            .contains("réseau"));
    }

    #[test]
    fn bouchon_sans_instantane() {
        let i = Instantanes::aucun();
        assert_eq!(i.racine_lecture(Path::new("/a/b")), PathBuf::from("/a/b"));
        assert!(i.couvrir(Path::new("/a/b")).is_err());
        assert!(!i.contient(Path::new("/a/b")));
        assert_eq!(i.nombre(), 0);
    }

    #[test]
    fn racine_lecture_remplace_le_volume() {
        let i = Instantanes::factice(vec![(PathBuf::from("/vol"), PathBuf::from("/snap"))]);
        assert_eq!(
            i.racine_lecture(Path::new("/vol/d/x")),
            PathBuf::from("/snap/d/x")
        );
        assert_eq!(i.racine_lecture(Path::new("/vol")), PathBuf::from("/snap"));
        assert_eq!(
            i.racine_lecture(Path::new("/autre/x")),
            PathBuf::from("/autre/x")
        );
        assert_eq!(
            i.racine_lecture(Path::new("/volume/x")),
            PathBuf::from("/volume/x"),
            "frontière de composant"
        );
        assert!(i.contient(Path::new("/snap/d/x")));
        assert!(!i.contient(Path::new("/vol/d/x")));
        assert_eq!(
            i.couvrir(Path::new("/vol/a")).unwrap(),
            PathBuf::from("/snap/a")
        );
        assert!(i.couvrir(Path::new("/autre/a")).is_err());
    }

    #[test]
    fn volume_le_plus_precis_l_emporte() {
        let i = Instantanes::factice(vec![
            (PathBuf::from("/"), PathBuf::from("/s1")),
            (PathBuf::from("/mnt/d"), PathBuf::from("/s2")),
        ]);
        assert_eq!(
            i.racine_lecture(Path::new("/mnt/d/x")),
            PathBuf::from("/s2/x")
        );
        assert_eq!(
            i.racine_lecture(Path::new("/etc/x")),
            PathBuf::from("/s1/etc/x")
        );
    }

    #[test]
    fn si_verrouille_ne_redirige_pas_la_lecture_courante() {
        let i = Instantanes::factice_a_la_demande(vec![(
            PathBuf::from("/vol"),
            PathBuf::from("/snap"),
        )]);
        assert_eq!(
            i.racine_lecture(Path::new("/vol/x")),
            PathBuf::from("/vol/x")
        );
        assert_eq!(
            i.couvrir(Path::new("/vol/x")).unwrap(),
            PathBuf::from("/snap/x")
        );
        assert_eq!(i.nombre(), 1);
        // Même après la création : les lectures ordinaires restent directes.
        assert_eq!(
            i.racine_lecture(Path::new("/vol/x")),
            PathBuf::from("/vol/x")
        );
        // Une seule création par volume.
        i.couvrir(Path::new("/vol/y")).unwrap();
        assert_eq!(i.nombre(), 1);
    }

    #[test]
    fn echec_de_creation_est_mis_en_memoire() {
        let i = Instantanes::factice_en_echec("service arrêté");
        let e1 = i.couvrir(Path::new("/vol/x")).unwrap_err();
        assert!(e1.contains("service arrêté"), "{e1}");
        assert_eq!(i.nombre(), 0);
    }

    struct Compteur {
        creations: std::rc::Rc<std::cell::Cell<u32>>,
        detruit: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl Fournisseur for Compteur {
        fn volume_de(&mut self, chemin: &Path) -> Result<PathBuf, String> {
            if morceaux(chemin).iter().any(|m| m == "reseau") {
                Err("chemin réseau non pris en charge".into())
            } else {
                Ok(absolu(Path::new("/vol")))
            }
        }
        fn creer(&mut self, _volume: &Path) -> Result<PathBuf, String> {
            self.creations.set(self.creations.get() + 1);
            Ok(PathBuf::from("/snap"))
        }
    }

    impl Drop for Compteur {
        fn drop(&mut self) {
            self.detruit.set(true);
        }
    }

    fn profil(mode: Mode, vss: ModeVss, g: &str, d: &str) -> Profil {
        let mut p = Profil::nouveau("t", g, d, mode);
        p.verrous.vss = vss;
        p
    }

    #[test]
    fn toujours_cree_gauche_seulement_en_sauvegarde_et_les_deux_en_synchro() {
        for (mode, attendu) in [(Mode::Sauvegarde, 1), (Mode::Miroir, 1)] {
            let creations = std::rc::Rc::new(std::cell::Cell::new(0));
            let detruit = std::rc::Rc::new(std::cell::Cell::new(false));
            let f = Compteur {
                creations: creations.clone(),
                detruit: detruit.clone(),
            };
            let mut j = Journal::new();
            let p = profil(mode, ModeVss::Toujours, "/vol/g", "/vol/d");
            let i = Instantanes::preparer_avec(&p, Box::new(f), &mut j);
            assert_eq!(creations.get(), attendu);
            assert_eq!(i.racine_lecture(&p.gauche), PathBuf::from("/snap/g"));
            assert!(j.contenu().contains("Instantané VSS créé"));
            assert!(!detruit.get());
            drop(i);
            assert!(detruit.get(), "la destruction libère le fournisseur");
        }
        // Synchro : la droite est lue aussi, même volume donc un seul instantané.
        let creations = std::rc::Rc::new(std::cell::Cell::new(0));
        let f = Compteur {
            creations: creations.clone(),
            detruit: std::rc::Rc::new(std::cell::Cell::new(false)),
        };
        let p = profil(Mode::Synchro, ModeVss::Toujours, "/vol/g", "/vol/d");
        let i = Instantanes::preparer_avec(&p, Box::new(f), &mut Journal::new());
        assert_eq!(creations.get(), 1);
        assert_eq!(i.racine_lecture(&p.droite), PathBuf::from("/snap/d"));
    }

    #[test]
    fn toujours_sur_reseau_avertit_et_continue_sans_vss() {
        let f = Compteur {
            creations: Default::default(),
            detruit: Default::default(),
        };
        let mut j = Journal::new();
        let p = profil(Mode::Sauvegarde, ModeVss::Toujours, "/reseau/g", "/d");
        let i = Instantanes::preparer_avec(&p, Box::new(f), &mut j);
        assert_eq!(i.nombre(), 0);
        assert_eq!(i.racine_lecture(&p.gauche), p.gauche);
        let c = j.contenu();
        assert!(c.contains("AVERTISSEMENT") && c.contains("réseau"), "{c}");
    }

    #[test]
    fn si_verrouille_ne_cree_rien_au_depart() {
        let creations = std::rc::Rc::new(std::cell::Cell::new(0));
        let f = Compteur {
            creations: creations.clone(),
            detruit: Default::default(),
        };
        let p = profil(Mode::Sauvegarde, ModeVss::SiVerrouille, "/vol/g", "/vol/d");
        let i = Instantanes::preparer_avec(&p, Box::new(f), &mut Journal::new());
        assert_eq!(creations.get(), 0);
        assert!(i.couvrir(Path::new("/vol/g/f")).is_ok());
        assert_eq!(creations.get(), 1);
    }

    #[test]
    fn preparer_simulation_ne_cree_rien() {
        let o = OptionsLancement {
            autoriser_vss: true,
            ..OptionsLancement::default()
        };
        let p = profil(Mode::Sauvegarde, ModeVss::Toujours, "/g", "/d");
        let mut j = Journal::new();
        let i = Instantanes::preparer(&p, true, &o, &mut j);
        assert_eq!(i.nombre(), 0);
        assert!(j.contenu().contains("Simulation"));
    }

    #[test]
    fn preparer_non_autorise_ou_non_eleve_avertit() {
        let p = profil(Mode::Sauvegarde, ModeVss::Toujours, "/g", "/d");
        let mut j = Journal::new();
        let _ = Instantanes::preparer(&p, false, &OptionsLancement::default(), &mut j);
        assert!(j.contenu().contains("non autorisé"));
        let o = OptionsLancement {
            autoriser_vss: true,
            ..OptionsLancement::default()
        };
        let mut j = Journal::new();
        let i = Instantanes::preparer(&p, false, &o, &mut j);
        // Élevé (CI) : un vrai instantané peut être créé ; rien à vérifier ici.
        if !privileges::est_eleve() {
            assert_eq!(i.nombre(), 0);
            assert!(
                j.contenu().contains("VSS indisponible : élévation requise"),
                "{}",
                j.contenu()
            );
        }
        // La raison est mémorisée pour le message d'erreur final.
        if !privileges::est_eleve() {
            assert_eq!(
                i.couvrir(Path::new("/g/f")).unwrap_err(),
                "VSS indisponible : élévation requise"
            );
        }
        let mut j = Journal::new();
        let i = Instantanes::preparer(&p, false, &OptionsLancement::default(), &mut j);
        assert_eq!(
            i.couvrir(Path::new("/g/f")).unwrap_err(),
            "VSS non autorisé dans ce contexte"
        );
        // Mode non : rien, pas même un message.
        let p2 = profil(Mode::Sauvegarde, ModeVss::Non, "/g", "/d");
        let mut j = Journal::new();
        let i2 = Instantanes::preparer(&p2, false, &o, &mut j);
        assert!(j.lignes().is_empty());
        assert!(i2
            .couvrir(Path::new("/g/f"))
            .unwrap_err()
            .contains("pas activés"));
    }
}
