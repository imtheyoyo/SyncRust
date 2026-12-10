//! Emplacement : destination qui n'est pas un dossier ordinaire (archive ZIP en
//! v0.3, FTP/SFTP en v0.4).
//!
//! Le trait est SYNCHRONE (pas d'asynchrone dans le cœur). Le disque local ne
//! passe PAS par ce trait : `executer.rs` garde ses copies sûres. Le trait ne
//! sert qu'à la destination quand la compression est activée.
//!
//! [`executer_vers_emplacement`] exécute un plan vers un emplacement : seules les
//! actions « gauche vers droite » (copies, créations de dossier) et les
//! suppressions à droite sont possibles, la source n'étant jamais modifiée
//! (`Profil::verifier_coherence` refuse les autres combinaisons).

use crate::erreur::Result;
use crate::executer::Rapport;
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::plan::{Action, Plan};
use crate::profil::{ModeCompression, Profil};
use crate::scan::{joindre, ResultatScan};
use crate::verrous::{LecteurSource, OrigineLecture};
use crate::versions;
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
    /// Nature d'un élément présent d'après le dernier [`Emplacement::lister`] :
    /// `Some(true)` dossier, `Some(false)` fichier, `None` s'il est absent ou
    /// inconnu. Sert à l'exécuteur à distinguer, en simulation comme en
    /// réel, un remplacement d'une création et un dossier d'un fichier (une
    /// action de suppression ne le dit pas). Défaut : `None`.
    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        let _ = chemin;
        None
    }
}

/// Exécute `plan` vers `dest` (lecture des sources par `lecteur`). Appelle
/// `dest.finaliser` en cas de succès, `dest.abandonner` en cas d'abandon
/// (`max_erreurs`) ou en simulation (le moteur n'y touche pas). Respecte la
/// simulation : aucun appel d'écriture, aucun fichier ouvert en lecture.
///
/// Une erreur sur un élément n'interrompt pas l'exécution (sauf au-delà de
/// `max_erreurs`) : l'élément garde son ancienne version à destination.
pub fn executer_vers_emplacement(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
) -> Rapport {
    let mut r = Rapport {
        simulation,
        ..Rapport::default()
    };
    for avert in &plan.avertissements {
        j.avertissement(avert);
    }
    let racine_lecture = lecteur.racine_lecture(&p.gauche);
    for (rang, action) in plan.actions.iter().enumerate() {
        match action {
            Action::CopierGaucheVersDroite(c) => {
                copier(p, &racine_lecture, c, simulation, lecteur, dest, &mut r, j)
            }
            Action::CreerDossierDroite(c) => creer_dossier(c, simulation, dest, &mut r, j),
            Action::SupprimerDroite(c) => supprimer(p, c, simulation, dest, &mut r, j),
            Action::Conflit(c, raison) => {
                let msg = format!("{c} : {raison}");
                j.avertissement(&format!("Conflit non résolu, {msg}"));
                r.conflits.push(msg);
            }
            autre => erreur(
                &mut r,
                j,
                format!(
                    "action non prise en charge vers {} : {autre:?}",
                    dest.description()
                ),
            ),
        }
        if let Some(max) = p.garde.max_erreurs {
            if r.erreurs.len() > max as usize {
                let msg = format!("Trop d'erreurs ({max}) : exécution interrompue");
                j.erreur(&msg);
                j.info(&format!(
                    "{} action(s) non exécutée(s)",
                    plan.actions.len() - rang - 1
                ));
                r.abandon = Some(msg);
                break;
            }
        }
    }
    if r.abandon.is_some() || simulation {
        dest.abandonner();
    } else if let Err(e) = dest.finaliser(j) {
        erreur(
            &mut r,
            j,
            format!("Finalisation de {} : {e}", dest.description()),
        );
    }
    j.info(&format!(
        "Résumé : {} copie(s), {} suppression(s), {} dossier(s) créé(s), {} octet(s), {} version(s), {} conflit(s), {} erreur(s)",
        r.copies,
        r.suppressions,
        r.dossiers_crees,
        r.octets,
        r.versions_creees,
        r.conflits.len(),
        r.erreurs.len()
    ));
    if r.lus_depuis_instantane > 0 {
        j.info(&format!(
            "Résumé v0.3 : {} lu(s) depuis un instantané",
            r.lus_depuis_instantane
        ));
    }
    r
}

fn erreur(r: &mut Rapport, j: &mut Journal, msg: String) {
    j.erreur(&msg);
    r.erreurs.push(msg);
}

/// Chemin relatif sous lequel la version d'un fichier est rangée : en mode
/// `par_fichier`, c'est celui de l'archive du fichier (`x.txt` donne `x.txt.zip`).
fn chemin_de_version(p: &Profil, chemin: &str) -> String {
    if p.compression.mode == ModeCompression::ParFichier {
        crate::compression::par_fichier::chemin_archive(chemin)
    } else {
        chemin.to_string()
    }
}

/// Une version de l'ancien contenu serait-elle conservée ? (`par_fichier` avec
/// `versions.droite` seulement : le mode `unique` n'a pas de versions.)
fn versionnerait(p: &Profil, chemin: &str, remplacement: bool) -> bool {
    p.compression.mode == ModeCompression::ParFichier
        && versions::doit_versionner(&p.versions, p.versions.droite, remplacement, chemin)
}

fn purger(p: &Profil, chemin: &str, r: &mut Rapport, j: &mut Journal) {
    if let Err(e) = versions::purger(
        &p.droite,
        &chemin_de_version(p, chemin),
        &p.versions,
        versions::maintenant_local(),
    ) {
        let msg = format!("Purge des versions de {chemin} (droite) impossible : {e}");
        j.avertissement(&msg);
        r.avertissements.push(msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn copier(
    p: &Profil,
    racine_lecture: &std::path::Path,
    chemin: &str,
    simulation: bool,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    let src = joindre(racine_lecture, chemin);
    j.detail(&format!("Copie (gauche -> droite) : {chemin}"));
    let remplace = dest.est_dossier(chemin) == Some(false);
    if simulation {
        match std::fs::metadata(&src) {
            Ok(m) => {
                r.copies += 1;
                r.octets += m.len();
                if remplace && versionnerait(p, chemin, true) {
                    r.versions_creees += 1;
                }
            }
            Err(e) => erreur(r, j, format!("Copie de {chemin} impossible : {e}")),
        }
        return;
    }
    let ouverture = lecteur.ouvrir(&src);
    // Réessais, instantané, privilège de sauvegarde : messages vers le journal.
    for m in lecteur.vider_messages() {
        match m.niveau {
            crate::verrous::Niveau::Info => j.info(&m.texte),
            crate::verrous::Niveau::Avertissement => j.avertissement(&m.texte),
        }
    }
    let mut lecture = match ouverture {
        Ok(l) => l,
        Err(e) => return erreur(r, j, format!("Copie de {chemin} impossible : {e}")),
    };
    // La date posée est celle du contenu RÉELLEMENT lu (instantané compris).
    let meta = MetaSource {
        taille: lecture.taille,
        mtime: lecture.mtime,
    };
    match dest.ecrire_fichier(chemin, &mut lecture.fichier, &meta) {
        Ok(e) => {
            r.copies += 1;
            r.octets += e.octets;
            if lecture.origine == OrigineLecture::Instantane {
                r.lus_depuis_instantane += 1;
            }
            if e.octets != meta.taille {
                let msg = format!(
                    "{chemin} : fichier modifié pendant la lecture ({} octets annoncés, {} lus)",
                    meta.taille, e.octets
                );
                j.avertissement(&msg);
                r.avertissements.push(msg);
            }
            if let Some(v) = e.version {
                r.versions_creees += 1;
                j.detail(&format!("Version conservée : {}", v.display()));
                purger(p, chemin, r, j);
            }
        }
        Err(m) => erreur(
            r,
            j,
            format!("Copie de {chemin} impossible : {m} (l'ancienne version est conservée)"),
        ),
    }
}

fn creer_dossier(
    chemin: &str,
    simulation: bool,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    j.detail(&format!("Création du dossier (droite) : {chemin}"));
    if simulation {
        r.dossiers_crees += 1;
        return;
    }
    match dest.creer_dossier(chemin) {
        Ok(()) => r.dossiers_crees += 1,
        Err(m) => erreur(
            r,
            j,
            format!("Création du dossier {chemin} impossible : {m}"),
        ),
    }
}

fn supprimer(
    p: &Profil,
    chemin: &str,
    simulation: bool,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    j.detail(&format!("Suppression (droite) : {chemin}"));
    let est_dossier = dest.est_dossier(chemin) == Some(true);
    if simulation {
        r.suppressions += 1;
        if !est_dossier && versionnerait(p, chemin, false) {
            r.versions_creees += 1;
        }
        return;
    }
    match dest.supprimer(chemin, est_dossier) {
        Ok(version) => {
            r.suppressions += 1;
            if let Some(v) = version {
                r.versions_creees += 1;
                j.detail(&format!("Version conservée : {}", v.display()));
                purger(p, chemin, r, j);
            }
        }
        Err(m) => erreur(r, j, format!("Suppression de {chemin} impossible : {m}")),
    }
}
