//! Emplacement : destination qui n'est pas un dossier ordinaire (archive ZIP en
//! v0.3, FTP/SFTP en v0.4).
//!
//! Le trait est SYNCHRONE (pas d'asynchrone dans le cœur). Le disque local ne
//! passe PAS par ce trait : `executer.rs` garde ses copies sûres. Le trait ne
//! sert qu'à la destination quand la compression est activée.
//!
//! Lot 0 : trait et types figés, [`executer_vers_emplacement`] en BOUCHON. Le
//! lot D écrit son corps.

use crate::erreur::Result;
use crate::executer::Rapport;
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::plan::Plan;
use crate::profil::Profil;
use crate::scan::ResultatScan;
use crate::verrous::LecteurSource;
use std::path::PathBuf;
use std::time::SystemTime;

/// Métadonnées de la source d'un fichier à écrire. `mtime` est la date du
/// contenu RÉELLEMENT lu (instantané compris), jamais une date « vivante ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetaSource {
    pub taille: u64,
    pub mtime: SystemTime,
}

/// Résultat d'une écriture dans un emplacement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ecriture {
    /// Octets écrits (selon l'emplacement : octets non compressés lus).
    pub octets: u64,
    /// Version de l'ancien contenu conservée (`$SRV$`), le cas échéant.
    pub version: Option<PathBuf>,
}

/// Destination abstraite. Les chemins sont relatifs, séparés par `/`.
pub trait Emplacement {
    /// Description lisible, pour le journal (sans secret).
    fn description(&self) -> String;
    /// Éléments présents, avec le filtre du profil. Un emplacement inexistant
    /// donne un résultat vide.
    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan>;
    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), String>;
    /// Écrit (ou remplace) un fichier avec le flux `source`.
    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn std::io::Read,
        meta: &MetaSource,
    ) -> std::result::Result<Ecriture, String>;
    /// Supprime un élément ; renvoie la version conservée le cas échéant.
    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, String>;
    /// Termine l'exécution (ex. remplacement atomique d'une archive).
    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String>;
    /// Abandonne l'exécution : l'état précédent de l'emplacement reste intact.
    fn abandonner(&mut self);
}

/// Exécute `plan` vers `dest` (lecture des sources par `lecteur`). Appelle
/// `dest.finaliser` en cas de succès, `dest.abandonner` en cas d'abandon (le
/// moteur n'y touche pas). Respecte la simulation (aucune écriture).
///
/// Bouchon : n'écrit rien, signale une erreur et abandonne.
pub fn executer_vers_emplacement(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
) -> Rapport {
    let _ = (p, plan, lecteur);
    let msg = format!(
        "écriture vers {} non disponible dans cette version",
        dest.description()
    );
    j.erreur(&msg);
    dest.abandonner();
    Rapport {
        simulation,
        erreurs: vec![msg],
        ..Rapport::default()
    }
}
