//! Source « changements de fichiers » de la veille (`docs/PLAN_v0.5.md` §5.4) :
//! surveillance `notify` récursive de la racine locale de chaque côté
//! surveillé. Le délai de calme est appliqué par le moteur
//! ([`super::MoteurVeille`]) ; cette source ne fait que filtrer et signaler.
//!
//! Événements ignorés : lectures (accès), fichiers temporaires
//! `*.syncrust.tmp`, dossiers de versions `$SRV$`, dossier des journaux du
//! profil, fichiers d'état, éléments exclus par le filtre du profil, et ce que
//! SyncRust écrit dans ses dossiers de données (veille, historique, journaux)
//! et pour les autres profils surveillés : sinon la veille se réveillerait
//! elle-même sans fin quand ses données sont sous un dossier surveillé.
//!
//! Limite de `notify` 8.2.2 sous Windows : un débordement de son tampon
//! (rafale de changements) est perdu sans aucun signal ; `Rescan` n'y est
//! jamais émis (il l'est sous Linux, et compte comme un changement). Les
//! événements reçus avant ou après la rafale suffisent en pratique à lancer
//! l'exécution, qui compare tout.

use super::filtres::lettre_du_chemin;
use super::volumes::{lire_volume, message_inattendu, Place, VolumesAttendus};
use super::{Evenement, SourceEvenements};
use notify::{EventKind, RecursiveMode, Watcher};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use syncrust_core::distant::Racine;
use syncrust_core::liens::lire_identite;
use syncrust_core::profil_v05::{CotesSurveilles, GenreDeclencheur};
use syncrust_core::scan::IdentiteFichier;
use syncrust_core::{CleProfil, Contexte, CoteProfil, Filtre, Profil, Result};

/// Un côté surveillé d'un profil.
#[derive(Debug, Clone)]
pub struct CibleFichiers {
    pub profil: CleProfil,
    pub cote: CoteProfil,
    /// Côté tel que le profil le désigne (volume attendu).
    pub place: Place,
    /// Racine locale surveillée (récursivement).
    pub racine: PathBuf,
    /// Dossiers et fichiers ignorés (journaux, état), absolus.
    pub ignores: Vec<PathBuf>,
    /// Filtre complet du profil (fichiers).
    pub filtre: Filtre,
    /// Exclusions seules (dossiers : les inclusions ne portent que sur les
    /// fichiers).
    pub filtre_dossiers: Filtre,
}

impl CibleFichiers {
    /// Refait les chemins canoniques (racine absente jusque-là).
    fn recanoniser(&mut self) {
        self.racine = canonique(&self.racine);
        for i in &mut self.ignores {
            *i = canonique(i);
        }
    }

    /// Vrai si un changement de `chemin` doit être ignoré.
    pub fn ignore(&self, chemin: &Path) -> bool {
        // Un dossier ignoré qui contient toute la racine (journaux du profil
        // rangés dans le dossier sauvegardé) éteindrait la surveillance.
        let ignore = |c: &Path| {
            self.ignores
                .iter()
                .any(|i| sous(c, i) && !sous(&self.racine, i))
        };
        if ignore(chemin) {
            return true;
        }
        // Temporaire d'écriture d'un fichier ignoré (`x.json.tmp`).
        if chemin.extension().is_some_and(|e| e == "tmp") && ignore(&chemin.with_extension("")) {
            return true;
        }
        let Ok(relatif) = chemin.strip_prefix(&self.racine) else {
            return true;
        };
        let noms: Vec<String> = relatif
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if noms.is_empty() {
            return false;
        }
        if noms.iter().any(|n| {
            n.eq_ignore_ascii_case(syncrust_core::versions::NOM_DOSSIER_VERSIONS)
                || n.to_ascii_lowercase().ends_with(".syncrust.tmp")
        }) {
            return true;
        }
        // Filtre du profil : chaque dossier parent, puis l'élément.
        for k in 1..noms.len() {
            if !self.filtre_dossiers.retenir(&noms[..k].join("/"), true) {
                return true;
            }
        }
        if chemin.is_dir() {
            !self.filtre_dossiers.retenir(&noms.join("/"), true)
        } else {
            !self.filtre.retenir(&noms.join("/"), false)
        }
    }
}

/// Vrai si un déclencheur « fichiers » actif de `p` surveille ce côté.
pub(crate) fn cote_surveille(p: &Profil, cote: CoteProfil) -> bool {
    p.declencheurs
        .iter()
        .filter(|d| d.actif)
        .any(|d| match &d.genre {
            GenreDeclencheur::Fichiers(x) => match x.cotes {
                CotesSurveilles::Gauche => cote == CoteProfil::Gauche,
                CotesSurveilles::Droite => cote == CoteProfil::Droite,
                CotesSurveilles::LesDeux => true,
            },
            _ => false,
        })
}

/// Côtés à surveiller des profils actifs (déclencheurs `fichiers` actifs,
/// côtés locaux ou UNC seulement : un côté distant est refusé par
/// `verifier_v05`). `donnees` : dossiers des données de SyncRust.
pub fn cibles_fichiers(
    profils: &[(CleProfil, &Profil, PathBuf)],
    donnees: &[PathBuf],
) -> Vec<CibleFichiers> {
    let mut v: Vec<CibleFichiers> = Vec::new();
    let mut ignores: Vec<PathBuf> = donnees
        .iter()
        .flat_map(|d| ["veille", "planif", "journaux"].map(|s| d.join(s)))
        .collect();
    let mut developpes = Vec::new();
    for (cle, profil, chemin) in profils {
        let mut p = syncrust_core::developper_profil(profil, &Contexte::depuis_profil(profil));
        if p.chemin_fichier.is_none() {
            p.chemin_fichier = Some(chemin.clone());
        }
        ignores.extend(ecrits_par_syncrust(&p, chemin));
        developpes.push((cle, p, chemin));
    }
    // Communs à tous les profils : deux profils qui surveillent le même
    // dossier se relanceraient sinon l'un l'autre par leurs journaux et états.
    let mut ignores: Vec<PathBuf> = ignores.iter().map(|i| canonique(i)).collect();
    ignores.sort();
    ignores.dedup();
    for (cle, p, chemin) in &developpes {
        let filtre = Filtre::depuis_profil(p).unwrap_or_else(|_| Filtre::aucun());
        let filtre_dossiers =
            Filtre::nouveau(p.type_filtre, &[], &p.exclusions).unwrap_or_else(|_| Filtre::aucun());
        for d in p.declencheurs.iter().filter(|d| d.actif) {
            let GenreDeclencheur::Fichiers(x) = &d.genre else {
                continue;
            };
            let cotes: &[CoteProfil] = match x.cotes {
                CotesSurveilles::Gauche => &[CoteProfil::Gauche],
                CotesSurveilles::Droite => &[CoteProfil::Droite],
                CotesSurveilles::LesDeux => &[CoteProfil::Gauche, CoteProfil::Droite],
            };
            for cote in cotes {
                let Ok(Racine::Locale(r)) = p.racine(*cote) else {
                    continue;
                };
                let Some(place) = Place::du_cote(cle, chemin, p, *cote) else {
                    continue;
                };
                if v.iter().any(|c| c.profil == **cle && c.cote == *cote) {
                    continue;
                }
                v.push(CibleFichiers {
                    profil: (*cle).clone(),
                    cote: *cote,
                    place,
                    racine: canonique(&r),
                    ignores: ignores.clone(),
                    filtre: filtre.clone(),
                    filtre_dossiers: filtre_dossiers.clone(),
                });
            }
        }
    }
    v
}

/// Fichiers et dossiers écrits par une exécution du profil `p` (développé), hors
/// de ses deux côtés : journaux, état de base, compteur, tables distantes.
fn ecrits_par_syncrust(p: &Profil, chemin: &Path) -> Vec<PathBuf> {
    let dossier_profil = chemin.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut v = vec![dossier_profil.join("journaux")];
    let d = p.journal.dossier.trim();
    if !d.is_empty() {
        v.push(dossier_profil.join(d));
    }
    v.extend(syncrust_core::etat::chemin_etat(p));
    v.extend(syncrust_core::variables::chemin_autoinc(p));
    v.extend(syncrust_core::distant::dates::chemin_table(p));
    v.extend(syncrust_core::distant::reprise::chemin_registre(p));
    v
}

/// Chemin canonique (les événements de `notify` portent des chemins
/// canoniques, y compris sous Windows : `\\?\`, noms longs). Un chemin absent
/// (journaux ou état pas encore créés) est canonisé par son plus proche
/// ancêtre existant ; lecteur absent : chemin absolu.
fn canonique(p: &Path) -> PathBuf {
    let absolu = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    for a in absolu.ancestors() {
        if let Ok(c) = a.canonicalize() {
            return match absolu.strip_prefix(a) {
                Ok(reste) if !reste.as_os_str().is_empty() => c.join(reste),
                _ => c,
            };
        }
    }
    absolu
}

/// `chemin` est-il `base` ou dessous (sans casse sous Windows) ?
fn sous(chemin: &Path, base: &Path) -> bool {
    if !cfg!(windows) {
        return chemin.starts_with(base);
    }
    let mut c = chemin.components();
    base.components().all(|b| {
        c.next().is_some_and(|x| {
            x.as_os_str().to_string_lossy().to_lowercase()
                == b.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

/// L'événement `notify` est-il un changement à sauvegarder ? Une écriture
/// « dans » un dossier n'est que le reflet d'un changement d'un de ses
/// éléments, déjà signalé (et peut-être ignoré : état, temporaire) : Windows
/// l'annonce comme une modification du dossier.
fn pertinent(e: &notify::Event, cible: &CibleFichiers) -> bool {
    use notify::event::ModifyKind;
    if e.need_rescan() {
        return true;
    }
    if matches!(e.kind, EventKind::Access(_)) {
        return false;
    }
    let contenu = matches!(
        e.kind,
        EventKind::Modify(ModifyKind::Any | ModifyKind::Data(_))
    );
    e.paths
        .iter()
        .any(|p| !cible.ignore(p) && !(contenu && p.is_dir()))
}

/// Période de vérification des surveillances.
pub const PERIODE: Duration = Duration::from_secs(5);

/// Surveillance en place d'un côté.
struct Arme {
    /// Détruit : fin de la surveillance.
    _surveillant: notify::RecommendedWatcher,
    /// Dossier gardé ouvert : illisible dès que le volume est débranché ou le
    /// partage coupé, même si le même volume est revenu depuis. `notify` se
    /// désabonne alors sans aucun signal sous Windows.
    temoin: Option<File>,
    /// Identité du dossier surveillé (`None` : non prise en charge).
    identite: Option<IdentiteFichier>,
}

/// État de la surveillance d'une racine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sante {
    Bonne,
    /// Autre dossier au même chemin, témoin encore lisible.
    Remplacee,
    Perdue,
}

impl Arme {
    fn sante(&self, racine: &Path) -> Sante {
        if self.temoin.as_ref().is_some_and(|t| t.metadata().is_err()) {
            return Sante::Perdue;
        }
        match (self.identite, identite(racine)) {
            (Some(a), Some(b)) if a == b => Sante::Bonne,
            (Some(_), Some(_)) => Sante::Remplacee,
            (Some(_), None) => Sante::Perdue,
            (None, _) if racine.is_dir() => Sante::Bonne,
            (None, _) => Sante::Perdue,
        }
    }
}

fn identite(racine: &Path) -> Option<IdentiteFichier> {
    lire_identite(racine, true).ok().map(|(i, _)| i)
}

/// Ouvre le dossier sans gêner personne (lecture des attributs, tout partage).
fn ouvrir_temoin(racine: &Path) -> std::io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_READ_ATTRIBUTES et FILE_FLAG_BACKUP_SEMANTICS (dossier) ; le
        // partage par défaut permet lecture, écriture et suppression.
        o.access_mode(0x80).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    o.read(true);
    o.open(racine)
}

/// Après autant de vérifications de suite où l'identité diffère alors que le
/// dossier est lisible, elle n'est plus prise en compte (certains partages
/// réseau en changent à chaque ouverture).
const IDENTITES_INSTABLES: u8 = 3;

/// Côté attendu : toujours connu, surveillé ou non.
struct Cote {
    cible: CibleFichiers,
    arme: Option<Arme>,
    /// Absence déjà signalée.
    signale: bool,
    /// Volume inattendu présent à cette place, déjà signalé.
    inattendu: Option<String>,
    instable: u8,
}

struct Etat {
    cotes: Mutex<Vec<Cote>>,
    volumes: Arc<VolumesAttendus>,
    /// Source arrêtée : plus aucun événement.
    arretee: AtomicBool,
}

impl Etat {
    fn nouveau(cibles: Vec<CibleFichiers>, volumes: Arc<VolumesAttendus>) -> Arc<Self> {
        Arc::new(Etat {
            volumes,
            cotes: Mutex::new(
                cibles
                    .into_iter()
                    .map(|cible| Cote {
                        cible,
                        arme: None,
                        signale: false,
                        inattendu: None,
                        instable: 0,
                    })
                    .collect(),
            ),
            arretee: AtomicBool::new(false),
        })
    }

    /// Vérifie chaque côté et rétablit ce qui peut l'être. `volume` : lettre
    /// d'un volume qui vient d'arriver, dont les surveillances sont refaites
    /// d'office. Au premier passage, les échecs sont rendus au lieu d'être
    /// envoyés, et une mise en place réussie n'est pas un rétablissement.
    fn verifier(
        self: &Arc<Self>,
        envoi: &mpsc::Sender<Evenement>,
        premier: bool,
        volume: Option<char>,
    ) -> Vec<String> {
        let mut erreurs = Vec::new();
        let mut cotes = self.cotes.lock().unwrap_or_else(|e| e.into_inner());
        for c in cotes.iter_mut() {
            if self.arretee.load(Ordering::SeqCst) {
                break;
            }
            if let Some(a) = &c.arme {
                let revenu = volume.is_some()
                    && lettre_du_chemin(&c.cible.racine.to_string_lossy()) == volume;
                let sante = a.sante(&c.cible.racine);
                if !revenu && sante == Sante::Bonne {
                    c.instable = 0;
                    continue;
                }
                if sante == Sante::Remplacee {
                    c.instable = c.instable.saturating_add(1);
                }
            }
            // L'ancienne surveillance ne voit plus rien.
            c.arme = None;
            c.cible.recanoniser();
            // Le volume avant tout : un autre disque n'est ni surveillé, ni
            // adopté, et rien ne s'y exécute.
            let mut inconnu = false;
            let mut illisible = false;
            if c.cible.racine.is_dir() {
                let place = &c.cible.place;
                let lu = lire_volume(&place.racine).filter(|l| l.exact);
                match (self.volumes.attendu(place), lu) {
                    (Some(a), Some(l)) if a == l.id => {}
                    (Some(_), Some(l)) => {
                        if c.inattendu.as_ref() != Some(&l.id) {
                            c.inattendu = Some(l.id);
                            let _ = envoi.send(Evenement::VolumeInattendu {
                                profil: c.cible.profil.clone(),
                                cote: c.cible.cote,
                                message: message_inattendu(&place.racine),
                            });
                        }
                        continue;
                    }
                    // Dans le doute : pas de surveillance, nouvel essai.
                    (Some(_), None) => illisible = true,
                    (None, lu) => {
                        // Au premier passage : premier lancement, volume
                        // présent. Un partage est désigné par son nom.
                        inconnu =
                            !premier && !lu.as_ref().is_some_and(|l| l.id.starts_with("partage:"));
                        if let Some(l) = lu {
                            // Retenu en mémoire même si l'écriture échoue.
                            let _ = self.volumes.retenir(place, &l.id);
                        }
                    }
                }
            }
            c.inattendu = None;
            let arme = if illisible {
                Err("volume illisible".to_string())
            } else {
                self.armer(&c.cible, envoi.clone(), c.instable < IDENTITES_INSTABLES)
            };
            match arme {
                Ok(a) => {
                    c.arme = Some(a);
                    c.signale = false;
                    if !premier {
                        let _ = envoi.send(Evenement::SurveillanceRetablie {
                            profil: c.cible.profil.clone(),
                            cote: c.cible.cote,
                            volume_inconnu: inconnu,
                            message: format!(
                                "surveillance de {} rétablie{}",
                                affichable(&c.cible.racine),
                                if inconnu {
                                    " sur un volume jamais vu à cette place : aucune exécution \
                                     maintenant, seulement au prochain changement ; vérifiez le \
                                     disque branché"
                                } else {
                                    " : exécution après le délai de calme"
                                }
                            ),
                        });
                    }
                }
                Err(e) if !c.signale => {
                    c.signale = true;
                    let message = format!(
                        "surveillance de {} impossible : {e} ; nouvel essai toutes les {} s",
                        affichable(&c.cible.racine),
                        PERIODE.as_secs()
                    );
                    if premier {
                        erreurs.push(message);
                    } else {
                        let _ = envoi.send(Evenement::SurveillancePerdue {
                            profil: c.cible.profil.clone(),
                            cote: c.cible.cote,
                            message,
                        });
                    }
                }
                Err(_) => {}
            }
        }
        erreurs
    }

    fn armer(
        self: &Arc<Self>,
        c: &CibleFichiers,
        envoi: mpsc::Sender<Evenement>,
        avec_identite: bool,
    ) -> std::result::Result<Arme, String> {
        if !c.racine.is_dir() {
            return Err("dossier absent ou lecteur débranché".into());
        }
        // Témoin et identité d'abord : un remplacement pendant la mise en
        // place se verra à la vérification suivante.
        let temoin = ouvrir_temoin(&c.racine).ok();
        let identite = avec_identite.then(|| identite(&c.racine)).flatten();
        let cible = c.clone();
        let etat = Arc::downgrade(self);
        let gestionnaire = move |r: notify::Result<notify::Event>| {
            if etat
                .upgrade()
                .is_none_or(|e| e.arretee.load(Ordering::SeqCst))
            {
                return;
            }
            // Erreur de surveillance : changement possible.
            if r.map_or(true, |e| pertinent(&e, &cible)) {
                let _ = envoi.send(Evenement::Fichier {
                    profil: cible.profil.clone(),
                    cote: cible.cote,
                });
            }
        };
        let mut w = notify::recommended_watcher(gestionnaire).map_err(|e| e.to_string())?;
        w.watch(&c.racine, RecursiveMode::Recursive)
            .map_err(|e| e.to_string())?;
        Ok(Arme {
            _surveillant: w,
            temoin,
            identite,
        })
    }
}

/// Chemin sans préfixe `\\?\` (messages).
fn affichable(p: &Path) -> String {
    syncrust_core::liens::nettoyer_prefixe(&p.to_string_lossy())
}

/// Source `notify` pour une liste de cibles. Tous les côtés attendus restent
/// connus : un dossier absent au démarrage, supprimé, ou un volume débranché
/// est surveillé de nouveau dès son retour (vérification toutes les
/// [`PERIODE`], à l'arrivée d'un volume et à la sortie de veille), avec un
/// [`Evenement::SurveillanceRetablie`]. Un autre volume que l'attendu
/// ([`VolumesAttendus`]) à la même place n'est jamais surveillé
/// ([`Evenement::VolumeInattendu`]).
///
/// Les vérifications ont leur propre fil : un partage réseau muet peut les
/// bloquer longtemps sans figer la veille.
pub struct SourceFichiers {
    etat: Arc<Etat>,
    periode: Duration,
    envoi: Option<mpsc::Sender<Evenement>>,
    /// Vérification immédiate (lettre d'un volume arrivé) ; sa destruction
    /// arrête le fil.
    ordres: Option<mpsc::Sender<Option<char>>>,
    /// Côtés non surveillés au démarrage (racine absente…), pour le journal.
    pub erreurs: Vec<String>,
}

impl SourceFichiers {
    pub fn nouvelle(cibles: Vec<CibleFichiers>) -> Self {
        Self::avec_periode(cibles, PERIODE)
    }

    /// Comme [`SourceFichiers::nouvelle`], avec une autre période (tests).
    pub fn avec_periode(cibles: Vec<CibleFichiers>, periode: Duration) -> Self {
        SourceFichiers {
            etat: Etat::nouveau(cibles, VolumesAttendus::en_memoire()),
            periode,
            envoi: None,
            ordres: None,
            erreurs: Vec::new(),
        }
    }

    /// Volumes attendus à utiliser (avant le démarrage) ; par défaut, connus
    /// de cette source seulement.
    pub fn avec_volumes(mut self, volumes: Arc<VolumesAttendus>) -> Self {
        let cibles = {
            let mut c = self.etat.cotes.lock().unwrap_or_else(|e| e.into_inner());
            c.drain(..).map(|c| c.cible).collect()
        };
        self.etat = Etat::nouveau(cibles, volumes);
        self
    }

    /// Nombre de côtés effectivement surveillés.
    pub fn surveilles(&self) -> usize {
        let c = self.etat.cotes.lock().unwrap_or_else(|e| e.into_inner());
        c.iter().filter(|c| c.arme.is_some()).count()
    }

    /// Demande une vérification immédiate au fil de la source ; `volume` :
    /// lettre d'un volume qui vient d'arriver.
    pub fn reverifier(&self, volume: Option<char>) {
        if let Some(o) = &self.ordres {
            let _ = o.send(volume.map(|l| l.to_ascii_uppercase()));
        }
    }

    /// Vérifie tout de suite, dans le fil appelant (tests).
    pub fn verifier_maintenant(&self) {
        if let Some(e) = &self.envoi {
            self.etat.verifier(e, false, None);
        }
    }
}

impl SourceEvenements for SourceFichiers {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        self.arreter();
        // État neuf : le fil d'un démarrage précédent peut encore finir une
        // vérification sur l'ancien.
        let cibles = {
            let mut c = self.etat.cotes.lock().unwrap_or_else(|e| e.into_inner());
            c.drain(..).map(|c| c.cible).collect()
        };
        self.etat = Etat::nouveau(cibles, self.etat.volumes.clone());
        self.erreurs = self.etat.verifier(&envoi, true, None);
        self.envoi = Some(envoi.clone());
        let (ordres, attente) = mpsc::channel::<Option<char>>();
        self.ordres = Some(ordres);
        let (etat, periode) = (self.etat.clone(), self.periode);
        std::thread::spawn(move || loop {
            let volume = match attente.recv_timeout(periode) {
                Ok(v) => v,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            etat.verifier(&envoi, false, volume);
        });
        Ok(())
    }

    fn arreter(&mut self) {
        // Le fil n'est pas attendu (partage réseau muet) : il se termine seul
        // et la destruction des surveillants suit celle de l'état.
        self.etat.arretee.store(true, Ordering::SeqCst);
        self.ordres = None;
        self.envoi = None;
        if let Ok(mut c) = self.etat.cotes.try_lock() {
            c.iter_mut().for_each(|c| c.arme = None);
        }
    }
}

impl Drop for SourceFichiers {
    fn drop(&mut self) {
        self.arreter();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cible(racine: &Path, exclusions: &[&str]) -> CibleFichiers {
        let ex: Vec<String> = exclusions.iter().map(|s| s.to_string()).collect();
        let f = |inc: &[String]| Filtre::nouveau(syncrust_core::TypeFiltre::Dos, inc, &ex).unwrap();
        CibleFichiers {
            profil: CleProfil::depuis_id("p"),
            cote: CoteProfil::Gauche,
            place: Place {
                profil: CleProfil::depuis_id("p"),
                fichier: PathBuf::from("p.toml"),
                cote: CoteProfil::Gauche,
                racine: racine.to_path_buf(),
            },
            racine: racine.to_path_buf(),
            ignores: vec![racine.join("journaux"), racine.join("p.etat.json")],
            filtre: f(&["*.txt".to_string()]),
            filtre_dossiers: f(&[]),
        }
    }

    #[test]
    fn chemins_ignores() {
        let r = PathBuf::from("/r");
        let c = cible(&r, &["*.bak", "\\cache\\"]);
        assert!(!c.ignore(&r.join("a.txt")));
        assert!(!c.ignore(&r.join("sous").join("b.txt")));
        assert!(c.ignore(&r.join("a.txt.syncrust.tmp")));
        assert!(c.ignore(&r.join("x.ancien.SYNCRUST.TMP")));
        assert!(c.ignore(&r.join("$SRV$").join("a.txt")));
        assert!(c.ignore(&r.join("sous").join("$srv$")));
        assert!(c.ignore(&r.join("journaux").join("p_1.jsonl")));
        assert!(c.ignore(&r.join("p.etat.json")));
        assert!(c.ignore(&r.join("a.bak")));
        // Inclusion `*.txt` : fichiers seulement ; dossier exclu : tout dessous.
        assert!(c.ignore(&r.join("a.doc")));
        assert!(c.ignore(&r.join("cache").join("c.txt")));
        assert!(!c.ignore(&r.join("cachette").join("c.txt")));
        assert!(c.ignore(&PathBuf::from("/ailleurs/a.txt")));
        assert!(!c.ignore(&r));
    }

    #[test]
    fn ecriture_dans_un_dossier_non_pertinente() {
        use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
        use notify::Event;
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let d = r.join("profils");
        std::fs::create_dir(&d).unwrap();
        let c = cible(r, &[]);
        let e = |k, p: &Path| pertinent(&Event::new(k).add_path(p.to_path_buf()), &c);
        // Forme Windows : `profils\` modifié parce qu'un état y est écrit.
        assert!(!e(EventKind::Modify(ModifyKind::Any), &d));
        assert!(!e(EventKind::Modify(ModifyKind::Any), r));
        assert!(e(EventKind::Modify(ModifyKind::Any), &d.join("a.txt")));
        assert!(e(EventKind::Create(CreateKind::Any), &d));
        assert!(e(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &d));
        assert!(e(EventKind::Remove(RemoveKind::Any), &r.join("parti.txt")));
    }

    #[test]
    fn journaux_ranges_dans_un_parent_de_la_racine() {
        let r = PathBuf::from("/r");
        let mut c = cible(&r, &[]);
        c.ignores = vec![PathBuf::from("/"), r.clone()];
        assert!(!c.ignore(&r.join("a.txt")));
    }
}
