//! Lecture des fichiers sources : verrous, réessais, instantané VSS, lecture de
//! sauvegarde.
//!
//! Chaîne de lecture de [`LecteurSource`] (plan v0.3 §5, lot B) :
//!
//! 1. lecture directe ;
//! 2. fichier verrouillé (Win32 32 ou 33) : `verrous.essais` nouvelles tentatives,
//!    `verrous.pause_s` secondes entre deux tentatives ;
//! 3. verrou persistant et `verrous.vss` autre que `non` : lecture dans un
//!    instantané VSS ([`crate::vss::Instantanes::couvrir`]) ;
//! 4. accès refusé (Win32 5) et `verrous.lecture_sauvegarde` : activation de
//!    `SeBackupPrivilege` puis ouverture avec `FILE_FLAG_BACKUP_SEMANTICS`. Ce
//!    repli copie le flux principal par `io::copy` : les flux de données
//!    alternatifs (ADS) du fichier ne sont PAS copiés. La lecture de sauvegarde ne
//!    contourne pas un verrou de partage : seul VSS règle un verrou exclusif.
//!
//! Règle critique (plan v0.3 §3.1) : la date posée sur la destination est celle
//! du fichier RÉELLEMENT LU (instantané compris), lue AVANT la copie.
//! [`ContenuCopie::mtime`] la porte ; l'exécuteur n'utilise jamais une autre date.
//!
//! Les accès au système passent par le trait [`Ouvreur`], remplaçable par un
//! faux dans les tests (verrous et accès refusés injectés, sans Windows).

use crate::privileges::{GardePrivileges, Privilege};
use crate::profil::{ModeVss, Verrous};
use crate::vss::Instantanes;
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::win::{ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

/// Nombre maximal de messages gardés en attente (les plus anciens sont jetés) :
/// borne la mémoire si personne ne les vide.
const MESSAGES_MAX: usize = 1000;

/// D'où le contenu d'un fichier a été lu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OrigineLecture {
    /// Fichier vivant, lecture ordinaire.
    Directe,
    /// Instantané VSS.
    Instantane,
    /// Privilège de sauvegarde (`FILE_FLAG_BACKUP_SEMANTICS`).
    Sauvegarde,
    /// Lien physique (aucune lecture : le contenu existe déjà à destination).
    LienPhysique,
}

/// Résultat d'une copie par [`LecteurSource::copier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContenuCopie {
    /// Octets copiés.
    pub octets: u64,
    /// Date de modification du fichier effectivement lu, lue AVANT la copie.
    pub mtime: SystemTime,
    pub origine: OrigineLecture,
    /// Nombre TOTAL de tentatives de lecture (1 = réussi du premier coup) ;
    /// `reessais` du rapport = somme de `tentatives - 1`.
    pub tentatives: u32,
}

/// Fichier ouvert en lecture par [`LecteurSource::ouvrir`].
#[derive(Debug)]
pub struct Lecture {
    pub fichier: std::fs::File,
    pub taille: u64,
    /// Date de modification du fichier effectivement ouvert.
    pub mtime: SystemTime,
    pub origine: OrigineLecture,
}

/// Nature d'un échec d'ouverture ou de lecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatureEchec {
    /// Fichier utilisé par un autre processus (Win32 32 ou 33) : réessayer, ou
    /// lire depuis un instantané.
    Verrou,
    /// Accès refusé (Win32 5) : lecture de sauvegarde possible.
    AccesRefuse,
    Autre,
}

/// Classe une erreur d'E/S (fonction pure) : codes Win32 32 et 33 donnent
/// [`NatureEchec::Verrou`], le code 5 et `PermissionDenied` donnent
/// [`NatureEchec::AccesRefuse`].
pub fn classer_echec(e: &io::Error) -> NatureEchec {
    match e.raw_os_error().and_then(|c| u32::try_from(c).ok()) {
        Some(ERROR_SHARING_VIOLATION) | Some(ERROR_LOCK_VIOLATION) => NatureEchec::Verrou,
        Some(ERROR_ACCESS_DENIED) => NatureEchec::AccesRefuse,
        _ if e.kind() == io::ErrorKind::PermissionDenied => NatureEchec::AccesRefuse,
        _ => NatureEchec::Autre,
    }
}

/// Gravité d'un [`Message`] du lecteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Niveau {
    Info,
    Avertissement,
}

/// Ligne de journal produite pendant la lecture (nouvelle tentative, instantané
/// créé, privilège de sauvegarde...). Le lecteur n'a pas accès au journal :
/// l'appelant vide la file avec [`LecteurSource::vider_messages`] après chaque
/// copie et l'écrit dans le journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub niveau: Niveau,
    pub texte: String,
}

/// Accès au système de fichiers pour la lecture des sources. L'implémentation
/// réelle est [`OuvreurSysteme`] ; les tests injectent un faux qui renvoie des
/// erreurs Win32 (verrou, accès refusé) sans Windows.
pub trait Ouvreur {
    /// Ouvre `chemin` en lecture ; `sauvegarde` demande la sémantique de
    /// sauvegarde (`FILE_FLAG_BACKUP_SEMANTICS`, sans effet hors Windows).
    fn ouvrir(&self, chemin: &Path, sauvegarde: bool) -> io::Result<File>;

    /// Copie directe (`fs::copy` : attributs et flux alternatifs conservés).
    fn copier_direct(&self, src: &Path, dst: &Path) -> io::Result<u64> {
        fs::copy(src, dst)
    }

    /// Métadonnées de `chemin` (lecture des attributs seule : un fichier
    /// verrouillé reste lisible ici).
    fn metadonnees(&self, chemin: &Path, sauvegarde: bool) -> io::Result<fs::Metadata> {
        if sauvegarde {
            self.ouvrir(chemin, true)?.metadata()
        } else {
            fs::metadata(chemin)
        }
    }

    /// Active `SeBackupPrivilege` pour la durée de la garde renvoyée (il est
    /// rétabli à sa destruction) ; `None` si le privilège est absent du jeton
    /// (processus non élevé) ou hors Windows.
    fn activer_sauvegarde(&self) -> Option<GardePrivileges> {
        let mut garde = GardePrivileges::nouvelle();
        garde.activer(Privilege::Sauvegarde).then_some(garde)
    }

    /// Pause entre deux tentatives.
    fn pause(&self, duree: Duration) {
        std::thread::sleep(duree);
    }
}

/// Accès réel au système de fichiers.
#[derive(Debug, Clone, Copy, Default)]
pub struct OuvreurSysteme;

impl Ouvreur for OuvreurSysteme {
    fn ouvrir(&self, chemin: &Path, sauvegarde: bool) -> io::Result<File> {
        ouvrir_systeme(chemin, sauvegarde)
    }
}

#[cfg(windows)]
fn ouvrir_systeme(chemin: &Path, sauvegarde: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    if sauvegarde {
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(chemin)
}

#[cfg(not(windows))]
fn ouvrir_systeme(chemin: &Path, _sauvegarde: bool) -> io::Result<File> {
    File::open(chemin)
}

static SYSTEME: OuvreurSysteme = OuvreurSysteme;

/// Lit les fichiers sources selon la configuration `verrous` du profil et les
/// instantanés disponibles.
pub struct LecteurSource<'a> {
    cfg: &'a Verrous,
    instantanes: &'a Instantanes,
    ouvreur: &'a dyn Ouvreur,
    messages: RefCell<Vec<Message>>,
    /// Erreurs VSS déjà signalées (une seule fois par texte).
    vss_signales: RefCell<HashSet<String>>,
    /// Nouvelles tentatives faites par des lectures finalement échouées, pas
    /// encore reprises par [`LecteurSource::prendre_reessais_echoues`].
    reessais_echoues: Cell<u32>,
}

/// Résultat d'une chaîne de lecture réussie.
struct Acces<T> {
    valeur: T,
    origine: OrigineLecture,
    tentatives: u32,
}

impl<'a> LecteurSource<'a> {
    pub fn nouveau(cfg: &'a Verrous, instantanes: &'a Instantanes) -> Self {
        LecteurSource {
            cfg,
            instantanes,
            ouvreur: &SYSTEME,
            messages: RefCell::new(Vec::new()),
            vss_signales: RefCell::new(HashSet::new()),
            reessais_echoues: Cell::new(0),
        }
    }

    /// Nouvelles tentatives des lectures échouées depuis le dernier appel : le
    /// rapport les compte comme celles des lectures réussies.
    pub fn prendre_reessais_echoues(&self) -> u32 {
        self.reessais_echoues.replace(0)
    }

    /// Remplace l'accès au système (tests : verrous et accès refusés injectés).
    pub fn avec_ouvreur(mut self, ouvreur: &'a dyn Ouvreur) -> Self {
        self.ouvreur = ouvreur;
        self
    }

    /// Racine de lecture équivalente à `racine` (celle de l'instantané qui la
    /// couvre, sinon `racine`) : utile à un exécuteur qui n'a que le lecteur.
    pub fn racine_lecture(&self, racine: &Path) -> std::path::PathBuf {
        self.instantanes.racine_lecture(racine)
    }

    /// Lignes de journal produites depuis le dernier appel (nouvelles
    /// tentatives, instantanés créés, privilège de sauvegarde...). À écrire dans
    /// le journal après chaque copie ou ouverture.
    pub fn vider_messages(&self) -> Vec<Message> {
        let mut v = std::mem::take(&mut *self.messages.borrow_mut());
        v.extend(self.instantanes.vider_messages());
        v
    }

    fn noter(&self, niveau: Niveau, texte: String) {
        let mut m = self.messages.borrow_mut();
        if m.len() >= MESSAGES_MAX {
            m.remove(0);
        }
        m.push(Message { niveau, texte });
    }

    /// Signale une erreur VSS, une seule fois par texte (un fichier verrouillé de
    /// plus ne doit pas répéter le même avertissement).
    fn noter_vss(&self, texte: String) {
        if self.vss_signales.borrow_mut().insert(texte.clone()) {
            self.noter(Niveau::Avertissement, texte);
        }
    }

    /// Chaîne de lecture commune à [`Self::copier`], [`Self::ouvrir`] : applique
    /// `operation(chemin, sauvegarde)` en suivant les étapes décrites en tête de
    /// module.
    fn lire_avec<T>(
        &self,
        src: &Path,
        operation: impl FnMut(&Path, bool) -> io::Result<T>,
    ) -> io::Result<Acces<T>> {
        let mut tentatives: u32 = 1;
        let r = self.lire_chaine(src, operation, &mut tentatives);
        if r.is_err() {
            self.reessais_echoues
                .set(self.reessais_echoues.get() + tentatives - 1);
        }
        r
    }

    /// Corps de [`Self::lire_avec`] ; `tentatives` reçoit le nombre total de
    /// tentatives, succès ou non.
    fn lire_chaine<T>(
        &self,
        src: &Path,
        mut operation: impl FnMut(&Path, bool) -> io::Result<T>,
        tentatives: &mut u32,
    ) -> io::Result<Acces<T>> {
        let essais = self.cfg.essais;
        let pause = Duration::from_secs(u64::from(self.cfg.pause_s));
        let mut restants = essais;
        let mut sauvegarde = false;
        // Privilège de sauvegarde : tenu jusqu'à la fin de cette lecture, puis rétabli.
        let mut _garde_sauvegarde: Option<GardePrivileges> = None;
        let verrou = loop {
            match operation(src, sauvegarde) {
                Ok(valeur) => {
                    let origine = if sauvegarde {
                        OrigineLecture::Sauvegarde
                    } else if self.instantanes.contient(src) {
                        OrigineLecture::Instantane
                    } else {
                        OrigineLecture::Directe
                    };
                    return Ok(Acces {
                        valeur,
                        origine,
                        tentatives: *tentatives,
                    });
                }
                Err(e) => match classer_echec(&e) {
                    NatureEchec::AccesRefuse if self.cfg.lecture_sauvegarde && !sauvegarde => {
                        if let Some(garde) = self.ouvreur.activer_sauvegarde() {
                            _garde_sauvegarde = Some(garde);
                            sauvegarde = true;
                            self.noter(
                                Niveau::Info,
                                format!(
                                    "Accès refusé : lecture avec le privilège de sauvegarde \
                                     (flux de données alternatifs non copiés) : {}",
                                    src.display()
                                ),
                            );
                        } else {
                            self.noter_vss(
                                "Lecture de sauvegarde indisponible : privilège de sauvegarde \
                                 absent (processus non élevé)"
                                    .to_string(),
                            );
                            return Err(e);
                        }
                    }
                    NatureEchec::Verrou if restants > 0 => {
                        let numero = essais - restants + 1;
                        restants -= 1;
                        *tentatives += 1;
                        self.noter(
                            Niveau::Avertissement,
                            format!(
                                "Fichier verrouillé, nouvelle tentative {numero}/{essais} dans {} s : {}",
                                self.cfg.pause_s,
                                src.display()
                            ),
                        );
                        if !pause.is_zero() {
                            self.ouvreur.pause(pause);
                        }
                    }
                    NatureEchec::Verrou => break e,
                    _ => return Err(e),
                },
            }
        };
        // Verrou persistant : instantané VSS si le profil l'autorise.
        let mut complement = String::new();
        if self.cfg.vss != ModeVss::Non {
            match self.instantanes.couvrir(src) {
                Ok(chemin_instantane) => match operation(&chemin_instantane, false) {
                    Ok(valeur) => {
                        return Ok(Acces {
                            valeur,
                            origine: OrigineLecture::Instantane,
                            tentatives: *tentatives,
                        });
                    }
                    Err(e2) => {
                        self.noter(
                            Niveau::Avertissement,
                            format!(
                                "Lecture depuis l'instantané VSS impossible pour {} : {e2}",
                                src.display()
                            ),
                        );
                        complement = " (lecture depuis l'instantané VSS échouée aussi)".to_string();
                    }
                },
                Err(m) => {
                    self.noter_vss(format!("VSS : {m}"));
                    complement = format!(" (VSS : {m})");
                }
            }
        }
        if essais == 0 && complement.is_empty() {
            // Comportement de la v0.2 : l'erreur d'origine, telle quelle.
            return Err(verrou);
        }
        Err(io::Error::new(
            verrou.kind(),
            format!(
                "fichier verrouillé après {} tentative(s){complement} : {verrou}",
                *tentatives
            ),
        ))
    }

    /// Métadonnées de `src` pour l'exécuteur (taille, lecture seule). Un accès
    /// refusé sur les attributs suit la même règle que la lecture : repli sur le
    /// privilège de sauvegarde si `lecture_sauvegarde` est actif.
    pub fn metadonnees(&self, src: &Path) -> io::Result<fs::Metadata> {
        match self.ouvreur.metadonnees(src, false) {
            Err(e)
                if self.cfg.lecture_sauvegarde && classer_echec(&e) == NatureEchec::AccesRefuse =>
            {
                match self.ouvreur.activer_sauvegarde() {
                    // Le privilège n'est tenu que le temps de cette lecture.
                    Some(_garde) => self.ouvreur.metadonnees(src, true),
                    None => Err(e),
                }
            }
            autre => autre,
        }
    }

    /// Copie `src` vers `dst` (fichier) par la chaîne de lecture. `dst` n'est
    /// touché qu'une fois la source ouverte avec succès. La date renvoyée est
    /// celle du fichier réellement lu (instantané compris), lue AVANT la copie.
    pub fn copier(&self, src: &Path, dst: &Path) -> io::Result<ContenuCopie> {
        let acces = self.lire_avec(src, |chemin, sauvegarde| {
            let mtime = self.ouvreur.metadonnees(chemin, sauvegarde)?.modified()?;
            let octets = if sauvegarde {
                copier_par_flux(self.ouvreur, chemin, dst)?
            } else {
                self.ouvreur.copier_direct(chemin, dst)?
            };
            Ok((octets, mtime))
        })?;
        Ok(ContenuCopie {
            octets: acces.valeur.0,
            mtime: acces.valeur.1,
            origine: acces.origine,
            tentatives: acces.tentatives,
        })
    }

    /// Ouvre `src` en lecture (pour un flux : archive, hachage) par la même
    /// chaîne de lecture que [`Self::copier`].
    pub fn ouvrir(&self, src: &Path) -> io::Result<Lecture> {
        let acces = self.lire_avec(src, |chemin, sauvegarde| {
            let fichier = self.ouvreur.ouvrir(chemin, sauvegarde)?;
            let meta = fichier.metadata()?;
            Ok((fichier, meta.len(), meta.modified()?))
        })?;
        let (fichier, taille, mtime) = acces.valeur;
        Ok(Lecture {
            fichier,
            taille,
            mtime,
            origine: acces.origine,
        })
    }
}

/// Copie `src` vers `dst` par flux, en lecture de sauvegarde. Reporte
/// l'attribut de lecture seule de la source (comme `fs::copy`) ; les flux de
/// données alternatifs ne sont pas copiés.
fn copier_par_flux(ouvreur: &dyn Ouvreur, src: &Path, dst: &Path) -> io::Result<u64> {
    let mut entree = ouvreur.ouvrir(src, true)?;
    let permissions = entree.metadata()?.permissions();
    let mut sortie = File::create(dst)?;
    let octets = io::copy(&mut entree, &mut sortie)?;
    drop(sortie);
    // Réglage au mieux : la lecture seule est rétablie par l'exécuteur à partir
    // des métadonnées de la source.
    let _ = fs::set_permissions(dst, permissions);
    Ok(octets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn classement_des_echecs() {
        let e = |c| io::Error::from_raw_os_error(c);
        assert_eq!(classer_echec(&e(32)), NatureEchec::Verrou);
        assert_eq!(classer_echec(&e(33)), NatureEchec::Verrou);
        assert_eq!(classer_echec(&e(5)), NatureEchec::AccesRefuse);
        assert_eq!(classer_echec(&e(2)), NatureEchec::Autre);
        assert_eq!(
            classer_echec(&io::Error::from(io::ErrorKind::PermissionDenied)),
            NatureEchec::AccesRefuse
        );
        assert_eq!(classer_echec(&io::Error::other("x")), NatureEchec::Autre);
    }

    #[test]
    fn copie_directe_avec_date_lue_avant() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("s.txt");
        std::fs::write(&src, b"abc").unwrap();
        let date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(date)
            .unwrap();
        let (cfg, inst) = (Verrous::default(), Instantanes::aucun());
        let l = LecteurSource::nouveau(&cfg, &inst);
        let dst = d.path().join("d.txt");
        let c = l.copier(&src, &dst).unwrap();
        assert_eq!(
            (c.octets, c.mtime, c.origine, c.tentatives),
            (3, date, OrigineLecture::Directe, 1)
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"abc");
        let lec = l.ouvrir(&src).unwrap();
        assert_eq!((lec.taille, lec.mtime), (3, date));
        assert!(l.vider_messages().is_empty());
    }

    /// Faux accès : `echecs` premières ouvertures en erreur Win32 `code`.
    struct Faux {
        code: i32,
        echecs: Cell<u32>,
        appels: Cell<u32>,
        pauses: RefCell<Vec<Duration>>,
    }

    impl Faux {
        fn nouveau(code: i32, echecs: u32) -> Faux {
            Faux {
                code,
                echecs: Cell::new(echecs),
                appels: Cell::new(0),
                pauses: RefCell::new(Vec::new()),
            }
        }
        fn tenter(&self) -> io::Result<()> {
            self.appels.set(self.appels.get() + 1);
            if self.echecs.get() > 0 {
                self.echecs.set(self.echecs.get() - 1);
                return Err(io::Error::from_raw_os_error(self.code));
            }
            Ok(())
        }
    }

    impl Ouvreur for Faux {
        fn ouvrir(&self, chemin: &Path, _sauvegarde: bool) -> io::Result<File> {
            self.tenter()?;
            File::open(chemin)
        }
        fn copier_direct(&self, src: &Path, dst: &Path) -> io::Result<u64> {
            self.tenter()?;
            fs::copy(src, dst)
        }
        fn activer_sauvegarde(&self) -> Option<GardePrivileges> {
            None
        }
        fn pause(&self, duree: Duration) {
            self.pauses.borrow_mut().push(duree);
        }
    }

    fn source(d: &Path) -> std::path::PathBuf {
        let s = d.join("s.txt");
        std::fs::write(&s, b"contenu").unwrap();
        s
    }

    #[test]
    fn verrou_relache_pendant_les_reessais() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let dst = d.path().join("d.txt");
        let cfg = Verrous {
            essais: 3,
            pause_s: 2,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(32, 2);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let c = l.copier(&src, &dst).unwrap();
        assert_eq!((c.tentatives, c.origine), (3, OrigineLecture::Directe));
        assert_eq!(std::fs::read(&dst).unwrap(), b"contenu");
        assert_eq!(*faux.pauses.borrow(), vec![Duration::from_secs(2); 2]);
        let m = l.vider_messages();
        assert_eq!(m.len(), 2);
        assert!(m[0].texte.contains("nouvelle tentative 1/3"), "{m:?}");
        assert!(m[1].texte.contains("nouvelle tentative 2/3"), "{m:?}");
        assert!(m.iter().all(|x| x.niveau == Niveau::Avertissement));
        assert!(l.vider_messages().is_empty(), "la file est vidée");
    }

    #[test]
    fn verrou_maintenu_donne_une_erreur_apres_n_plus_un_essais() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let dst = d.path().join("d.txt");
        std::fs::write(&dst, b"ancien").unwrap();
        let cfg = Verrous {
            essais: 2,
            pause_s: 1,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(32, 99);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let e = l.copier(&src, &dst).unwrap_err();
        assert!(e.to_string().contains("3 tentative"), "{e}");
        // n + 1 essais : l'accès est tenté 3 fois (la métadonnée n'est pas verrouillée).
        assert_eq!(faux.appels.get(), 3);
        assert_eq!(faux.pauses.borrow().len(), 2);
        assert_eq!(
            std::fs::read(&dst).unwrap(),
            b"ancien",
            "destination intacte"
        );
    }

    #[test]
    fn les_reessais_d_une_lecture_echouee_sont_comptes() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let dst = d.path().join("d.txt");
        let cfg = Verrous {
            essais: 2,
            pause_s: 0,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(32, 99);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        l.copier(&src, &dst).unwrap_err();
        assert_eq!(l.prendre_reessais_echoues(), 2);
        assert_eq!(l.prendre_reessais_echoues(), 0, "repris une seule fois");
        // Une lecture réussie ne compte rien ici (son total est dans `tentatives`).
        let ok = Faux::nouveau(32, 1);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&ok);
        assert_eq!(l.copier(&src, &dst).unwrap().tentatives, 2);
        assert_eq!(l.prendre_reessais_echoues(), 0);
    }

    #[test]
    fn sans_essai_l_erreur_d_origine_est_rendue_telle_quelle() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let dst = d.path().join("d.txt");
        let cfg = Verrous::default();
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(32, 99);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let e = l.copier(&src, &dst).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(32));
        assert_eq!(faux.appels.get(), 1);
        assert!(faux.pauses.borrow().is_empty());
        assert!(!dst.exists());
    }

    #[test]
    fn pause_nulle_ne_dort_pas() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let cfg = Verrous {
            essais: 1,
            pause_s: 0,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(33, 1);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let c = l.copier(&src, &d.path().join("d")).unwrap();
        assert_eq!(c.tentatives, 2);
        assert!(faux.pauses.borrow().is_empty());
    }

    #[test]
    fn une_autre_erreur_n_est_jamais_reessayee() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let cfg = Verrous {
            essais: 5,
            pause_s: 1,
            vss: ModeVss::SiVerrouille,
            lecture_sauvegarde: true,
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(2, 99);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let e = l.ouvrir(&src).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(2));
        assert_eq!(faux.appels.get(), 1);
    }

    #[test]
    fn acces_refuse_sans_privilege_donne_l_erreur_et_un_avertissement() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let cfg = Verrous {
            lecture_sauvegarde: true,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = Faux::nouveau(5, 99);
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let e = l.copier(&src, &d.path().join("d")).unwrap_err();
        assert_eq!(classer_echec(&e), NatureEchec::AccesRefuse);
        let m = l.vider_messages();
        assert!(m.iter().any(|x| x.texte.contains("non élevé")), "{m:?}");
        // Sans l'option, aucun message et aucune tentative de privilège.
        let cfg2 = Verrous::default();
        let l2 = LecteurSource::nouveau(&cfg2, &inst).avec_ouvreur(&faux);
        assert!(l2.ouvrir(&src).is_err());
        assert!(l2.vider_messages().is_empty());
    }

    /// Faux dont l'ouverture ordinaire est refusée mais la sémantique de
    /// sauvegarde réussit (privilège disponible).
    struct FauxSauvegarde {
        privilege: bool,
    }

    impl Ouvreur for FauxSauvegarde {
        fn ouvrir(&self, chemin: &Path, sauvegarde: bool) -> io::Result<File> {
            if sauvegarde {
                File::open(chemin)
            } else {
                Err(io::Error::from_raw_os_error(5))
            }
        }
        fn copier_direct(&self, _src: &Path, _dst: &Path) -> io::Result<u64> {
            Err(io::Error::from_raw_os_error(5))
        }
        fn metadonnees(&self, chemin: &Path, sauvegarde: bool) -> io::Result<fs::Metadata> {
            if sauvegarde {
                fs::metadata(chemin)
            } else {
                Err(io::Error::from_raw_os_error(5))
            }
        }
        fn activer_sauvegarde(&self) -> Option<GardePrivileges> {
            self.privilege.then(GardePrivileges::inerte)
        }
    }

    #[test]
    fn lecture_de_sauvegarde_apres_acces_refuse() {
        let d = tempfile::tempdir().unwrap();
        let src = source(d.path());
        let dst = d.path().join("d.txt");
        let date = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(date)
            .unwrap();
        let cfg = Verrous {
            lecture_sauvegarde: true,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let faux = FauxSauvegarde { privilege: true };
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let c = l.copier(&src, &dst).unwrap();
        assert_eq!(c.origine, OrigineLecture::Sauvegarde);
        assert_eq!((c.octets, c.mtime, c.tentatives), (7, date, 1));
        assert_eq!(fs::read(&dst).unwrap(), b"contenu");
        let lec = l.ouvrir(&src).unwrap();
        assert_eq!((lec.origine, lec.taille), (OrigineLecture::Sauvegarde, 7));
        assert!(l.metadonnees(&src).is_ok());
        // Option absente : l'accès refusé reste une erreur.
        let sans = Verrous::default();
        let l2 = LecteurSource::nouveau(&sans, &inst).avec_ouvreur(&faux);
        assert!(l2.copier(&src, &d.path().join("x")).is_err());
        assert!(l2.metadonnees(&src).is_err());
        // Privilège absent : erreur.
        let faux2 = FauxSauvegarde { privilege: false };
        let l3 = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux2);
        assert!(l3.copier(&src, &d.path().join("y")).is_err());
        assert!(l3.metadonnees(&src).is_err());
    }

    /// Faux qui verrouille tout chemin sous `vivant`.
    struct FauxVerrouVivant {
        vivant: std::path::PathBuf,
    }

    impl Ouvreur for FauxVerrouVivant {
        fn ouvrir(&self, chemin: &Path, _s: bool) -> io::Result<File> {
            if chemin.starts_with(&self.vivant) {
                Err(io::Error::from_raw_os_error(32))
            } else {
                File::open(chemin)
            }
        }
        fn copier_direct(&self, src: &Path, dst: &Path) -> io::Result<u64> {
            if src.starts_with(&self.vivant) {
                Err(io::Error::from_raw_os_error(32))
            } else {
                fs::copy(src, dst)
            }
        }
        fn pause(&self, _d: Duration) {}
    }

    fn date(s: u64) -> SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(s)
    }

    fn poser(chemin: &Path, contenu: &[u8], d: SystemTime) {
        fs::write(chemin, contenu).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(chemin)
            .unwrap()
            .set_modified(d)
            .unwrap();
    }

    #[test]
    fn verrou_persistant_lu_dans_l_instantane_avec_sa_date() {
        let t = tempfile::tempdir().unwrap();
        let vivant = t.path().join("vol");
        let snap = t.path().join("snap");
        fs::create_dir_all(vivant.join("d")).unwrap();
        fs::create_dir_all(snap.join("d")).unwrap();
        poser(&vivant.join("d/f.txt"), b"vivant", date(2_000_000_000));
        poser(&snap.join("d/f.txt"), b"instantane", date(1_500_000_000));
        let cfg = Verrous {
            essais: 1,
            pause_s: 1,
            vss: ModeVss::SiVerrouille,
            lecture_sauvegarde: false,
        };
        let inst = Instantanes::factice_a_la_demande(vec![(vivant.clone(), snap.clone())]);
        let faux = FauxVerrouVivant {
            vivant: vivant.clone(),
        };
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let dst = t.path().join("dst.txt");
        let c = l.copier(&vivant.join("d/f.txt"), &dst).unwrap();
        assert_eq!(c.origine, OrigineLecture::Instantane);
        assert_eq!(c.mtime, date(1_500_000_000), "date de l'instantané");
        assert_eq!(fs::read(&dst).unwrap(), b"instantane");
        assert_eq!(c.tentatives, 2);
        assert_eq!(inst.nombre(), 1);
        // Un second fichier du même volume réutilise l'instantané.
        poser(&vivant.join("d/g.txt"), b"g", date(2_000_000_001));
        poser(&snap.join("d/g.txt"), b"g0", date(1_500_000_001));
        let lec = l.ouvrir(&vivant.join("d/g.txt")).unwrap();
        assert_eq!(lec.origine, OrigineLecture::Instantane);
        assert_eq!(lec.mtime, date(1_500_000_001));
        assert_eq!(inst.nombre(), 1);
        let m = l.vider_messages();
        assert!(
            m.iter().any(|x| x.texte.contains("Instantané VSS créé")),
            "{m:?}"
        );
    }

    #[test]
    fn sans_vss_le_verrou_persistant_reste_une_erreur() {
        let t = tempfile::tempdir().unwrap();
        let vivant = t.path().join("vol");
        fs::create_dir_all(&vivant).unwrap();
        poser(&vivant.join("f.txt"), b"x", date(2_000_000_000));
        let cfg = Verrous {
            essais: 1,
            pause_s: 1,
            vss: ModeVss::Non,
            lecture_sauvegarde: false,
        };
        let inst = Instantanes::factice_a_la_demande(vec![(vivant.clone(), t.path().join("s"))]);
        let faux = FauxVerrouVivant {
            vivant: vivant.clone(),
        };
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        assert!(l.ouvrir(&vivant.join("f.txt")).is_err());
        assert_eq!(inst.nombre(), 0, "aucun instantané n'est créé en mode non");
    }

    #[test]
    fn vss_indisponible_est_signale_une_seule_fois() {
        let t = tempfile::tempdir().unwrap();
        let vivant = t.path().join("vol");
        fs::create_dir_all(&vivant).unwrap();
        poser(&vivant.join("a.txt"), b"x", date(2_000_000_000));
        poser(&vivant.join("b.txt"), b"y", date(2_000_000_000));
        let cfg = Verrous {
            vss: ModeVss::SiVerrouille,
            ..Verrous::default()
        };
        let inst = Instantanes::factice_en_echec("élévation requise");
        let faux = FauxVerrouVivant {
            vivant: vivant.clone(),
        };
        let l = LecteurSource::nouveau(&cfg, &inst).avec_ouvreur(&faux);
        let e1 = l.ouvrir(&vivant.join("a.txt")).unwrap_err();
        assert!(e1.to_string().contains("élévation requise"), "{e1}");
        assert!(l.ouvrir(&vivant.join("b.txt")).is_err());
        let m = l.vider_messages();
        let n = m.iter().filter(|x| x.texte.contains("VSS")).count();
        assert_eq!(n, 1, "{m:?}");
    }

    #[test]
    fn instantane_toujours_compte_comme_lecture_depuis_l_instantane() {
        let t = tempfile::tempdir().unwrap();
        let vivant = t.path().join("vol");
        let snap = t.path().join("snap");
        fs::create_dir_all(&vivant).unwrap();
        fs::create_dir_all(&snap).unwrap();
        poser(&snap.join("f.txt"), b"snap", date(1_500_000_000));
        let cfg = Verrous {
            vss: ModeVss::Toujours,
            ..Verrous::default()
        };
        let inst = Instantanes::factice(vec![(vivant.clone(), snap.clone())]);
        assert_eq!(inst.racine_lecture(&vivant), snap);
        let l = LecteurSource::nouveau(&cfg, &inst);
        let c = l
            .copier(&snap.join("f.txt"), &t.path().join("d.txt"))
            .unwrap();
        assert_eq!(c.origine, OrigineLecture::Instantane);
        assert_eq!(c.tentatives, 1);
        // Un fichier vivant (hors instantané) reste une lecture directe.
        poser(&vivant.join("g.txt"), b"g", date(1_500_000_000));
        let c2 = l
            .copier(&vivant.join("g.txt"), &t.path().join("g.txt"))
            .unwrap();
        assert_eq!(c2.origine, OrigineLecture::Directe);
    }
}
