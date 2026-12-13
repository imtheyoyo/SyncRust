//! Registre de reprise d'une exécution à l'autre (lot B, `docs/PLAN_v0.4.md`
//! §5.3) : `<dossier_etat>/<nom>.reprise.json`, à côté de l'état de base.
//!
//! # Règles
//!
//! - Une entrée `{côté, chemin, taille_source, mtime_source, début}` est
//!   inscrite par l'exécuteur avant le transfert d'un fichier d'au moins
//!   `reprise_seuil_mo` vers un côté qui sait reprendre, et retirée à la fin du
//!   transfert, réussi ou abandonné sans reste (plus de temporaire).
//! - Au passage suivant, la reprise du temporaire n'est **autorisée**
//!   ([`decider_reprise`]) que si l'entrée existe, que la source a la même
//!   taille et la même date, et que le temporaire est plus court que la source.
//!   L'emplacement fait ensuite son contrôle de recouvrement (fin du
//!   temporaire comparée à la source) et recommence à zéro s'il échoue.
//! - Les entrées de plus de [`PURGE_JOURS`] jours sont purgées au chargement.
//! - Aucune écriture hors de [`RegistreReprise::enregistrer`], que le moteur
//!   n'appelle qu'en exécution réelle ; rien n'est écrit si le registre n'a pas
//!   changé depuis le chargement, ni sans emplacement d'état.
//! - Un registre illisible, ou écrit pour un autre couple `gauche`/`droite`,
//!   est ignoré (vide) : au pire, un transfert recommence à zéro.

use crate::distant::memoire::SUFFIXE_TEMPORAIRE;
use crate::distant::CoteProfil;
use crate::erreur::{Erreur, Result};
use crate::etat::chemin_etat;
use crate::profil::Profil;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Âge maximal d'une entrée, en jours.
pub const PURGE_JOURS: i64 = 30;

/// Version du format du fichier.
const VERSION: u32 = 1;

/// Transfert inscrit au registre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntreeReprise {
    /// Côté de destination : `gauche` ou `droite`.
    pub cote: String,
    /// Chemin relatif du fichier (séparateur `/`).
    pub chemin: String,
    /// Taille de la source au début du transfert.
    pub taille_source: u64,
    /// Date de la source (secondes Unix) au début du transfert.
    pub mtime_source: i64,
    /// Début du transfert (secondes Unix).
    pub debut: i64,
}

/// Contenu du fichier JSON.
#[derive(Debug, Serialize, Deserialize)]
struct Fichier {
    version: u32,
    gauche: PathBuf,
    droite: PathBuf,
    #[serde(default)]
    entrees: Vec<EntreeReprise>,
}

/// Registre de reprise d'un profil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistreReprise {
    entrees: Vec<EntreeReprise>,
    /// Entrées au chargement (pour n'écrire qu'en cas de changement).
    charge: Vec<EntreeReprise>,
}

/// Emplacement du registre : à côté de l'état de base (`None` sans
/// emplacement d'état).
pub fn chemin_registre(profil: &Profil) -> Option<PathBuf> {
    chemin_etat(profil).map(|c| c.with_file_name(format!("{}.reprise.json", profil.nom_fichier())))
}

/// Instant présent, en secondes Unix.
pub fn maintenant_secondes() -> i64 {
    crate::plan::maintenant_secondes()
}

/// La reprise du temporaire laissé par une exécution précédente est-elle
/// autorisée ? `entree` : l'entrée du registre pour ce fichier ; `taille_tmp` :
/// taille du temporaire présent (`None` s'il est absent). Pure.
pub fn decider_reprise(
    entree: Option<&EntreeReprise>,
    taille_source: u64,
    mtime_source: i64,
    taille_tmp: Option<u64>,
) -> bool {
    let Some(e) = entree else {
        return false;
    };
    let Some(n) = taille_tmp else {
        return false;
    };
    e.taille_source == taille_source && e.mtime_source == mtime_source && n > 0 && n < taille_source
}

impl RegistreReprise {
    /// Charge le registre du profil (absent, illisible ou d'un autre couple de
    /// dossiers : vide). Les entrées de plus de [`PURGE_JOURS`] jours sont
    /// purgées (le fichier n'est réécrit qu'à l'enregistrement).
    pub fn charger(profil: &Profil) -> Result<RegistreReprise> {
        let Some(chemin) = chemin_registre(profil) else {
            return Ok(RegistreReprise::default());
        };
        let lu = fs::read_to_string(&chemin)
            .ok()
            .and_then(|t| serde_json::from_str::<Fichier>(&t).ok())
            .filter(|f| f.gauche == profil.gauche && f.droite == profil.droite);
        let Some(f) = lu else {
            return Ok(RegistreReprise::default());
        };
        let mut r = RegistreReprise {
            charge: f.entrees.clone(),
            entrees: f.entrees,
        };
        r.purger(maintenant_secondes());
        Ok(r)
    }

    /// Enregistre le registre (exécution réelle seulement : le moteur ne
    /// l'appelle jamais en simulation ni pour un plan). Écriture par temporaire
    /// puis renommage ; un registre devenu vide supprime le fichier.
    pub fn enregistrer(&self, profil: &Profil) -> Result<()> {
        let Some(chemin) = chemin_registre(profil) else {
            return Ok(());
        };
        if self.entrees == self.charge && (chemin.is_file() || self.entrees.is_empty()) {
            return Ok(());
        }
        if self.entrees.is_empty() {
            return match fs::remove_file(&chemin) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Erreur::io(&chemin, e)),
                _ => Ok(()),
            };
        }
        let f = Fichier {
            version: VERSION,
            gauche: profil.gauche.clone(),
            droite: profil.droite.clone(),
            entrees: self.entrees.clone(),
        };
        ecrire_atomique(&chemin, &serde_json::to_string_pretty(&f)?)
    }

    /// Entrée d'un fichier.
    pub fn chercher(&self, cote: CoteProfil, chemin: &str) -> Option<&EntreeReprise> {
        self.entrees
            .iter()
            .find(|e| e.cote == cote.nom() && e.chemin == chemin)
    }

    /// `reserve` (chemin relatif d'un élément écarté du scan pour son nom
    /// réservé) est-il le temporaire `<chemin>.syncrust.tmp` d'un transfert
    /// inscrit au registre pour ce côté ? Un tel temporaire est repris ou
    /// supprimé par le moteur : ce n'est pas un élément « ignoré ».
    pub fn est_temporaire_inscrit(&self, cote: CoteProfil, reserve: &str) -> bool {
        reserve
            .strip_suffix(SUFFIXE_TEMPORAIRE)
            .is_some_and(|cible| self.chercher(cote, cible).is_some())
    }

    /// Inscrit (ou remplace) l'entrée d'un fichier dont le transfert commence.
    pub fn inscrire(
        &mut self,
        cote: CoteProfil,
        chemin: &str,
        taille_source: u64,
        mtime_source: i64,
        maintenant: i64,
    ) {
        self.retirer(cote, chemin);
        self.entrees.push(EntreeReprise {
            cote: cote.nom().to_string(),
            chemin: chemin.to_string(),
            taille_source,
            mtime_source,
            debut: maintenant,
        });
    }

    /// Retire l'entrée d'un fichier (transfert terminé, ou abandonné sans reste).
    pub fn retirer(&mut self, cote: CoteProfil, chemin: &str) {
        self.entrees
            .retain(|e| !(e.cote == cote.nom() && e.chemin == chemin));
    }

    /// Retire les entrées commencées il y a plus de [`PURGE_JOURS`] jours.
    pub fn purger(&mut self, maintenant: i64) {
        let limite = maintenant - PURGE_JOURS * 86_400;
        self.entrees.retain(|e| e.debut >= limite);
    }

    /// Nombre d'entrées.
    pub fn nombre(&self) -> usize {
        self.entrees.len()
    }

    /// Aucune entrée ?
    pub fn est_vide(&self) -> bool {
        self.entrees.is_empty()
    }

    /// Entrées, dans l'ordre d'inscription.
    pub fn entrees(&self) -> &[EntreeReprise] {
        &self.entrees
    }
}

/// Écrit `texte` dans `chemin` par un temporaire voisin puis un renommage.
fn ecrire_atomique(chemin: &Path, texte: &str) -> Result<()> {
    if let Some(parent) = chemin.parent() {
        fs::create_dir_all(parent).map_err(|e| Erreur::io(parent, e))?;
    }
    let tmp = chemin.with_extension("json.tmp");
    fs::write(&tmp, texte).map_err(|e| Erreur::io(&tmp, e))?;
    fs::rename(&tmp, chemin).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        Erreur::io(chemin, e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entree(taille: u64, mtime: i64) -> EntreeReprise {
        EntreeReprise {
            cote: "droite".into(),
            chemin: "a.bin".into(),
            taille_source: taille,
            mtime_source: mtime,
            debut: 0,
        }
    }

    #[test]
    fn temporaire_inscrit_reconnu_par_cote() {
        let mut r = RegistreReprise::default();
        r.inscrire(CoteProfil::Droite, "d/gros.bin", 100, 7, 0);
        assert!(r.est_temporaire_inscrit(CoteProfil::Droite, "d/gros.bin.syncrust.tmp"));
        // Autre côté, autre fichier, ou nom qui n'est pas un temporaire.
        assert!(!r.est_temporaire_inscrit(CoteProfil::Gauche, "d/gros.bin.syncrust.tmp"));
        assert!(!r.est_temporaire_inscrit(CoteProfil::Droite, "d/autre.bin.syncrust.tmp"));
        assert!(!r.est_temporaire_inscrit(CoteProfil::Droite, "d/gros.bin"));
    }

    #[test]
    fn decision_pure() {
        let e = entree(100, 7);
        assert!(decider_reprise(Some(&e), 100, 7, Some(40)));
        // Pas d'entrée, pas de temporaire, temporaire vide, complet ou plus long.
        assert!(!decider_reprise(None, 100, 7, Some(40)));
        assert!(!decider_reprise(Some(&e), 100, 7, None));
        assert!(!decider_reprise(Some(&e), 100, 7, Some(0)));
        assert!(!decider_reprise(Some(&e), 100, 7, Some(100)));
        assert!(!decider_reprise(Some(&e), 100, 7, Some(150)));
        // Source modifiée (taille ou date).
        assert!(!decider_reprise(Some(&e), 101, 7, Some(40)));
        assert!(!decider_reprise(Some(&e), 100, 8, Some(40)));
    }

    fn profil(dossier: &Path) -> Profil {
        let mut p = Profil::nouveau(
            "essai reprise",
            dossier.join("g"),
            Path::new("sftp://h/x"),
            crate::profil::Mode::Sauvegarde,
        );
        p.dossier_etat = Some(dossier.join("etat"));
        p
    }

    #[test]
    fn aller_retour_purge_et_couple_de_dossiers() {
        let dir = tempfile::tempdir().unwrap();
        let p = profil(dir.path());
        let chemin = chemin_registre(&p).unwrap();
        assert!(chemin.ends_with("essai_reprise.reprise.json"));
        // Rien à écrire : aucun fichier créé.
        let r = RegistreReprise::charger(&p).unwrap();
        r.enregistrer(&p).unwrap();
        assert!(!chemin.exists());

        let mut r = RegistreReprise::charger(&p).unwrap();
        let t = maintenant_secondes();
        r.inscrire(CoteProfil::Droite, "a.bin", 100, 7, t);
        r.inscrire(
            CoteProfil::Gauche,
            "a.bin",
            50,
            3,
            t - (PURGE_JOURS + 1) * 86_400,
        );
        r.inscrire(CoteProfil::Droite, "a.bin", 100, 7, t); // remplacée, pas doublée
        assert_eq!(r.nombre(), 2);
        r.enregistrer(&p).unwrap();
        assert!(chemin.is_file());
        assert!(!chemin.with_extension("json.tmp").exists());

        // Relu : l'entrée trop ancienne est purgée.
        let mut r2 = RegistreReprise::charger(&p).unwrap();
        assert_eq!(r2.nombre(), 1);
        assert_eq!(
            r2.chercher(CoteProfil::Droite, "a.bin")
                .unwrap()
                .taille_source,
            100
        );
        assert!(r2.chercher(CoteProfil::Gauche, "a.bin").is_none());

        // Autre couple de dossiers : ignoré.
        let autre = Profil {
            droite: "sftp://h/y".into(),
            ..p.clone()
        };
        assert!(RegistreReprise::charger(&autre).unwrap().est_vide());

        // Registre vidé : fichier supprimé.
        r2.retirer(CoteProfil::Droite, "a.bin");
        r2.enregistrer(&p).unwrap();
        assert!(!chemin.exists());

        // Illisible : vide, sans erreur.
        fs::write(&chemin, "pas du json").unwrap();
        assert!(RegistreReprise::charger(&p).unwrap().est_vide());
    }

    #[test]
    fn sans_emplacement_d_etat_rien_n_est_ecrit() {
        let p = Profil::nouveau(
            "x",
            Path::new("g"),
            Path::new("d"),
            crate::profil::Mode::Sauvegarde,
        );
        assert!(chemin_registre(&p).is_none());
        let mut r = RegistreReprise::charger(&p).unwrap();
        r.inscrire(CoteProfil::Droite, "a", 1, 1, 1);
        r.enregistrer(&p).unwrap();
    }
}
