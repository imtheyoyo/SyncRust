//! Volume attendu de chaque côté d'un profil surveillé (relecture v0.5, B1).
//!
//! Un autre disque branché à la même lettre ne doit jamais recevoir une
//! exécution automatique : un miroir y effacerait une sauvegarde. La veille
//! retient donc le volume de chaque côté, par profil, côté et racine, dans
//! `data\veille\volumes.json` : la mémoire survit aux rechargements de profils
//! et aux redémarrages, clé débranchée comprise.
//!
//! - Volume **attendu** : exécutions normales.
//! - Volume **différent** : aucune exécution automatique du profil, quel que
//!   soit le déclencheur ([`VolumesAttendus::controler`], juste avant chaque
//!   lancement), et aucune surveillance du côté. Levé au retour du bon volume,
//!   ou après une exécution manuelle ([`confirmer_execution`]).
//! - Volume attendu **inconnu** : le volume présent est retenu (premier
//!   lancement) ; la source « fichiers » n'exécute rien s'il vient d'arriver.
//!
//! Un partage réseau est désigné par son nom (`\\serveur\partage`), pas par le
//! numéro de son volume, que certains serveurs changent ; une lettre réseau est
//! ramenée à ce nom. Limite : deux disques de même numéro de série (clones)
//! sont indiscernables.

use super::filtres::lettre_du_chemin;
use super::instance::dossier_veille;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use syncrust_core::distant::Racine;
use syncrust_core::liens::lire_identite;
use syncrust_core::profil_v05::GenreDeclencheur;
use syncrust_core::{CleProfil, Contexte, CoteProfil, Declenchement, Profil, VerrouProfil};

/// Attente maximale de la lecture d'un volume avant un lancement (disque ou
/// partage muet) : au-delà, le lancement est refusé, puis réessayé.
const DELAI_LECTURE: Duration = Duration::from_secs(10);

/// Côté local d'un profil.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub profil: CleProfil,
    /// Fichier du profil : retrouve la place quand la clé change (identifiant
    /// ajouté au profil).
    pub fichier: PathBuf,
    pub cote: CoteProfil,
    /// Racine telle que le profil la désigne (développée, absolue).
    pub racine: PathBuf,
}

impl Place {
    /// Place du côté `cote` de `p` (développé) ; `None` : côté distant.
    pub fn du_cote(cle: &CleProfil, fichier: &Path, p: &Profil, cote: CoteProfil) -> Option<Self> {
        let Ok(Racine::Locale(r)) = p.racine(cote) else {
            return None;
        };
        let racine = if nom_de_partage(&r.to_string_lossy()).is_some() {
            r
        } else {
            std::path::absolute(&r).unwrap_or(r)
        };
        Some(Place {
            profil: cle.clone(),
            fichier: fichier.to_path_buf(),
            cote,
            racine,
        })
    }
}

/// Places des deux côtés d'un profil (variables à développer).
pub fn places(cle: &CleProfil, profil: &Profil, fichier: &Path) -> Vec<Place> {
    let p = syncrust_core::developper_profil(profil, &Contexte::depuis_profil(profil));
    [CoteProfil::Gauche, CoteProfil::Droite]
        .into_iter()
        .filter_map(|c| Place::du_cote(cle, fichier, &p, c))
        .collect()
}

/// `\\serveur\partage` (minuscules) d'un chemin UNC, avec ou sans `\\?\UNC\`.
fn nom_de_partage(chemin: &str) -> Option<String> {
    let reste = match chemin.strip_prefix(r"\\?\") {
        Some(r) => r.strip_prefix(r"UNC\")?,
        None => chemin.strip_prefix(r"\\")?,
    };
    let mut p = reste.split(['\\', '/']).filter(|x| !x.is_empty());
    let (serveur, partage) = (p.next()?, p.next()?);
    (serveur != ".").then(|| format!(r"\\{serveur}\{partage}").to_lowercase())
}

/// Volume lu à une place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeLu {
    /// `volume:<numéro>` ou `partage:\\serveur\partage`.
    pub id: String,
    /// Faux : la racine n'existe pas (volume de son plus proche parent), ou son
    /// volume est illisible. Un tel volume n'est jamais retenu.
    pub exact: bool,
}

/// Volume qui porte `racine` ; `None` : rien à cette place (lecteur absent).
pub fn lire_volume(racine: &Path) -> Option<VolumeLu> {
    if let Some(p) = nom_de_partage(&racine.to_string_lossy()) {
        return Some(VolumeLu {
            id: format!("partage:{p}"),
            exact: true,
        });
    }
    for a in racine.ancestors() {
        let reel = match a.canonicalize() {
            Ok(c) => c,
            Err(_) if a.is_dir() => a.to_path_buf(),
            Err(_) => continue,
        };
        let id = match nom_de_partage(&reel.to_string_lossy()) {
            Some(p) => format!("partage:{p}"),
            None => match lire_identite(&reel, true) {
                Ok((i, _)) => format!("volume:{:x}", i.volume),
                // Présent mais illisible : ni attendu, ni retenu.
                Err(_) => {
                    return Some(VolumeLu {
                        id: "illisible".into(),
                        exact: false,
                    })
                }
            },
        };
        return Some(VolumeLu {
            id,
            exact: a == racine,
        });
    }
    None
}

/// [`lire_volume`] sans attendre plus de [`DELAI_LECTURE`].
fn lire_volume_borne(racine: &Path) -> Result<Option<VolumeLu>, String> {
    if nom_de_partage(&racine.to_string_lossy()).is_some() {
        return Ok(lire_volume(racine));
    }
    let (envoi, reception) = mpsc::channel();
    let r = racine.to_path_buf();
    std::thread::spawn(move || {
        let _ = envoi.send(lire_volume(&r));
    });
    reception
        .recv_timeout(DELAI_LECTURE)
        .map_err(|_| format!("{} ne répond pas : volume non vérifié", affichable(racine)))
}

fn affichable(p: &Path) -> String {
    syncrust_core::liens::nettoyer_prefixe(&p.to_string_lossy())
}

/// Même place ? Un chemin à lettre est ramené à son lecteur : renommer le
/// dossier dans le profil ne fait pas oublier le disque.
fn meme_racine(a: &str, b: &str) -> bool {
    match (lettre_du_chemin(a), lettre_du_chemin(b)) {
        (Some(x), Some(y)) => x == y,
        (None, None) if cfg!(windows) => a.to_lowercase() == b.to_lowercase(),
        (None, None) => a == b,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entree {
    profil: String,
    fichier: String,
    cote: String,
    racine: String,
    volume: String,
}

impl Entree {
    fn concerne(&self, p: &Place) -> bool {
        self.cote == p.cote.nom()
            && (self.profil == p.profil.texte() || Path::new(&self.fichier) == p.fichier)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Contenu {
    #[serde(default)]
    volumes: Vec<Entree>,
    /// Dernière écriture en échec : le fichier est en retard sur la mémoire.
    #[serde(skip)]
    non_ecrit: bool,
}

/// Écriture atomique (fichier temporaire puis renommage).
fn ecrire(f: &Path, c: &Contenu) -> std::io::Result<()> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    let texte = serde_json::to_string_pretty(c).map_err(std::io::Error::other)?;
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, texte)?;
    std::fs::rename(&tmp, f)
}

/// Chemin de `volumes.json`.
pub fn chemin(donnees: &Path) -> PathBuf {
    dossier_veille(donnees).join("volumes.json")
}

/// Issue du contrôle d'un lancement refusé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refus(pub String);

/// Volumes attendus, communs à la source « fichiers » et au pilote.
#[derive(Debug, Default)]
pub struct VolumesAttendus {
    /// `None` : en mémoire seulement (tests).
    chemin: Option<PathBuf>,
    /// Dernier contenu connu, gardé si le fichier devient illisible.
    memoire: Mutex<Contenu>,
}

impl VolumesAttendus {
    /// Volumes gardés en mémoire seulement.
    pub fn en_memoire() -> Arc<Self> {
        Arc::default()
    }

    /// Volumes gardés dans `<donnees>\veille\volumes.json`.
    pub fn sur_disque(donnees: &Path) -> Arc<Self> {
        Arc::new(VolumesAttendus {
            chemin: Some(chemin(donnees)),
            memoire: Mutex::default(),
        })
    }

    /// Relit le fichier : une exécution manuelle (autre processus) a pu le
    /// changer. Absent ou illisible : dernier contenu connu.
    fn relire(&self, c: &mut Contenu) {
        if c.non_ecrit {
            return;
        }
        let lu = self
            .chemin
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str::<Contenu>(&t).ok());
        if let Some(l) = lu {
            *c = l;
        }
    }

    /// Volume attendu à cette place.
    pub fn attendu(&self, p: &Place) -> Option<String> {
        let mut c = self.memoire.lock().unwrap_or_else(|e| e.into_inner());
        self.relire(&mut c);
        let racine = p.racine.to_string_lossy();
        // La clé du profil l'emporte sur son fichier.
        c.volumes
            .iter()
            .filter(|e| e.concerne(p) && meme_racine(&e.racine, &racine))
            .max_by_key(|e| e.profil == p.profil.texte())
            .map(|e| e.volume.clone())
    }

    /// Retient `volume` à cette place. Une écriture impossible n'empêche pas de
    /// le retenir en mémoire.
    pub fn retenir(&self, p: &Place, volume: &str) -> std::io::Result<()> {
        let mut c = self.memoire.lock().unwrap_or_else(|e| e.into_inner());
        self.relire(&mut c);
        let e = Entree {
            profil: p.profil.texte().to_string(),
            fichier: p.fichier.to_string_lossy().into_owned(),
            cote: p.cote.nom().to_string(),
            racine: p.racine.to_string_lossy().into_owned(),
            volume: volume.to_string(),
        };
        if c.volumes.contains(&e) && !c.non_ecrit {
            return Ok(());
        }
        c.volumes.retain(|x| !x.concerne(p));
        c.volumes.push(e);
        let Some(f) = &self.chemin else {
            return Ok(());
        };
        let r = ecrire(f, &c);
        c.non_ecrit = r.is_err();
        r
    }

    /// Retient les volumes déjà présents des places encore inconnues (démarrage
    /// et rechargement), un fil par place : un partage muet ne bloque ni la
    /// veille, ni les autres places.
    pub fn noter_presents(self: &Arc<Self>, places: Vec<Place>) {
        for p in places {
            let v = self.clone();
            std::thread::spawn(move || {
                if v.attendu(&p).is_none() {
                    if let Some(l) = lire_volume(&p.racine).filter(|l| l.exact) {
                        let _ = v.retenir(&p, &l.id);
                    }
                }
            });
        }
    }

    /// Contrôle juste avant un lancement automatique : chaque côté présent doit
    /// être sur son volume attendu. Un volume encore inconnu est retenu.
    /// `designe` : lettre d'un volume que l'utilisateur a désigné lui-même
    /// ([`volume_designe`]), adopté s'il est différent.
    ///
    /// Un côté absent ne bloque pas : l'exécution échoue d'elle-même et le
    /// signale. Renvoie les lignes à écrire au journal.
    pub fn controler(&self, places: &[Place], designe: Option<char>) -> Result<Vec<String>, Refus> {
        let mut a_retenir = Vec::new();
        let mut lignes = Vec::new();
        let attendus: Vec<Option<String>> = places.iter().map(|p| self.attendu(p)).collect();
        for (p, attendu) in places.iter().zip(&attendus) {
            let lu = lire_volume_borne(&p.racine).map_err(Refus)?;
            match (attendu, lu) {
                (Some(a), Some(l)) if *a != l.id => {
                    let lettre = lettre_du_chemin(&p.racine.to_string_lossy());
                    if !adoptable(lettre, designe, &l.id, &attendus) {
                        return Err(Refus(message_inattendu(&p.racine)));
                    }
                    lignes.push(format!(
                        "{} : nouveau volume désigné par le déclencheur, désormais attendu",
                        affichable(&p.racine)
                    ));
                    a_retenir.push((p, l.id));
                }
                (None, Some(l)) if l.exact => a_retenir.push((p, l.id)),
                _ => {}
            }
        }
        for (p, id) in a_retenir {
            if let Err(e) = self.retenir(p, &id) {
                lignes.push(format!(
                    "volume attendu de {} non enregistré : {e}",
                    affichable(&p.racine)
                ));
            }
        }
        Ok(lignes)
    }
}

/// Un volume inattendu peut-il être adopté ? Il doit être celui que l'utilisateur
/// désigne, et ne pas être attendu de l'autre côté : Windows a alors permuté les
/// lettres, et un miroir partirait à l'envers.
fn adoptable(
    lettre: Option<char>,
    designe: Option<char>,
    id: &str,
    attendus: &[Option<String>],
) -> bool {
    designe.is_some() && lettre == designe && !attendus.iter().flatten().any(|a| a == id)
}

/// Message d'un volume inattendu en `racine`.
pub(crate) fn message_inattendu(racine: &Path) -> String {
    format!(
        "le disque présent en {} n'est PAS le volume attendu : aucune exécution automatique. \
         Rebranchez le bon disque, ou lancez le profil à la main (syncrust run) pour adopter \
         celui-ci",
        affichable(racine)
    )
}

/// Lettre du volume dont l'arrivée a déclenché `d`, si l'utilisateur désigne ses
/// disques lui-même : tous les déclencheurs périphérique actifs du profil ont une
/// étiquette ou un numéro de série. C'est le cas des sauvegardes sur plusieurs
/// disques en alternance ; une lettre seule ne désigne aucun disque.
pub fn volume_designe(p: &Profil, d: &Declenchement) -> Option<char> {
    let Declenchement::Peripherique { lettre } = d else {
        return None;
    };
    let precis = |m: &str| m.chars().any(|c| !matches!(c, '*' | '?' | ' '));
    p.declencheurs
        .iter()
        .filter(|x| x.actif)
        .filter_map(|x| match &x.genre {
            GenreDeclencheur::Peripherique(y) => Some(y),
            _ => None,
        })
        .all(|y| precis(&y.etiquette) || precis(&y.numero_serie))
        .then(|| lettre.chars().next())
        .flatten()
        .map(|c| c.to_ascii_uppercase())
}

/// Après une exécution lancée à la main, réelle et non abandonnée : ses volumes
/// deviennent les volumes attendus, ce qui lève un blocage de la veille. Ne fait
/// rien pour un profil que la veille ne connaît pas. Vrai si un volume a changé.
pub fn confirmer_execution(
    donnees: &Path,
    profil: &Profil,
    fichier: &Path,
) -> std::io::Result<bool> {
    if !chemin(donnees).is_file() {
        return Ok(false);
    }
    let v = VolumesAttendus::sur_disque(donnees);
    // Même forme que la veille : chemin absolu du profil.
    let fichier = std::path::absolute(fichier).unwrap_or_else(|_| fichier.to_path_buf());
    let cle = VerrouProfil::cle(profil, Some(&fichier));
    let mut change = false;
    for p in places(&cle, profil, &fichier) {
        let Some(attendu) = v.attendu(&p) else {
            continue;
        };
        if let Some(l) = lire_volume(&p.racine).filter(|l| l.exact && l.id != attendu) {
            v.retenir(&p, &l.id)?;
            change = true;
        }
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(cle: &str, fichier: &str, racine: &str) -> Place {
        Place {
            profil: CleProfil::depuis_id(cle),
            fichier: PathBuf::from(fichier),
            cote: CoteProfil::Droite,
            racine: PathBuf::from(racine),
        }
    }

    #[test]
    fn partages_designes_par_leur_nom() {
        for c in [
            r"\\NAS\Photos\2026",
            r"\\?\UNC\nas\photos",
            r"\\nas\photos\",
        ] {
            assert_eq!(nom_de_partage(c).as_deref(), Some(r"\\nas\photos"), "{c}");
            assert!(lire_volume(Path::new(c)).unwrap().exact);
        }
        for c in [
            r"E:\Photos",
            r"\\?\E:\Photos",
            r"\\.\COM1",
            "/mnt/x",
            r"\\nas",
        ] {
            assert_eq!(nom_de_partage(c), None, "{c}");
        }
    }

    #[test]
    fn memoire_par_profil_cote_et_lecteur() {
        let t = tempfile::tempdir().unwrap();
        let v = VolumesAttendus::sur_disque(t.path());
        let p = place("a", "p.toml", r"E:\Photos");
        assert_eq!(v.attendu(&p), None);
        v.retenir(&p, "volume:1").unwrap();
        // Relu par un autre processus ; dossier changé, identifiant ajouté.
        let v = VolumesAttendus::sur_disque(t.path());
        for q in [
            place("a", "p.toml", r"e:\Autre"),
            place("b", "p.toml", r"E:\Photos"),
            place("a", "renomme.toml", r"E:\Photos"),
        ] {
            assert_eq!(v.attendu(&q).as_deref(), Some("volume:1"), "{q:?}");
        }
        assert_eq!(v.attendu(&place("a", "p.toml", r"F:\Photos")), None);
        assert_eq!(v.attendu(&place("b", "q.toml", r"E:\Photos")), None);
        let mut gauche = p.clone();
        gauche.cote = CoteProfil::Gauche;
        assert_eq!(v.attendu(&gauche), None);
        // Fichier devenu illisible : la mémoire reste.
        std::fs::write(chemin(t.path()), "{").unwrap();
        assert_eq!(v.attendu(&p).as_deref(), Some("volume:1"));
    }

    #[test]
    fn cotes_permutes_jamais_adoptes() {
        let attendus = [Some("volume:a".to_string()), Some("volume:b".to_string())];
        let e = Some('E');
        assert!(adoptable(e, e, "volume:c", &attendus));
        // `b`, attendu à droite, est arrivé à la lettre de gauche.
        assert!(!adoptable(e, e, "volume:b", &attendus));
        assert!(!adoptable(Some('F'), e, "volume:c", &attendus));
        assert!(!adoptable(None, None, "volume:c", &attendus));
    }

    #[test]
    fn volume_designe_par_etiquette_ou_serie_seulement() {
        let p = |f: &str| {
            Profil::depuis_texte(&format!(
                "nom = \"p\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n\
                 [[declencheurs]]\ntype = \"peripherique\"\n{f}\n"
            ))
            .unwrap()
        };
        let d = Declenchement::Peripherique {
            lettre: "e:".into(),
        };
        assert_eq!(volume_designe(&p("etiquette = \"SAUV*\""), &d), Some('E'));
        assert_eq!(volume_designe(&p("numero_serie = \"1A*\""), &d), Some('E'));
        assert_eq!(volume_designe(&p("lettre = \"E\""), &d), None);
        assert_eq!(volume_designe(&p("etiquette = \"*\""), &d), None);
        let p = p("etiquette = \"SAUV*\"");
        assert_eq!(volume_designe(&p, &Declenchement::Periodique), None);
    }
}
