//! Exécution du plan sur le disque (ou simulation sans aucune écriture).

use crate::etat;
use crate::journal::Journal;
use crate::plan::{Action, Plan};
use crate::profil::{Mode, Profil};
use crate::scan::joindre;
use serde::Serialize;
use std::fs;
use std::path::Path;

/// Bilan d'une exécution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rapport {
    pub copies: usize,
    pub suppressions: usize,
    pub dossiers_crees: usize,
    /// Octets copiés (ou à copier en simulation).
    pub octets: u64,
    pub erreurs: Vec<String>,
    /// Conflits non résolus, au format « chemin : raison ».
    pub conflits: Vec<String>,
    /// Anomalies non bloquantes (hors information de plan).
    pub avertissements: Vec<String>,
    /// Message du garde-fou si l'exécution a été abandonnée.
    pub abandon: Option<String>,
    pub simulation: bool,
    /// Fichier de journal écrit, le cas échéant.
    pub journal: Option<std::path::PathBuf>,
}

/// Code de retour : 0 succès, 1 avertissements/conflits, 2 erreurs, 3 abandon du garde-fou.
pub fn code_retour(rapport: &Rapport) -> i32 {
    if rapport.abandon.is_some() {
        3
    } else if !rapport.erreurs.is_empty() {
        2
    } else if !rapport.conflits.is_empty() || !rapport.avertissements.is_empty() {
        1
    } else {
        0
    }
}

/// Exécute le plan. En simulation, rien n'est écrit sur le disque.
/// En mode synchro, l'état de base est mis à jour si tout s'est bien passé.
pub fn executer(profil: &Profil, plan: &Plan, simulation: bool, journal: &mut Journal) -> Rapport {
    let mut r = Rapport {
        simulation,
        ..Rapport::default()
    };
    for avert in &plan.avertissements {
        journal.avertissement(avert);
    }
    for action in &plan.actions {
        match action {
            Action::CopierGaucheVersDroite(c) => copier(
                &profil.gauche,
                &profil.droite,
                c,
                "gauche -> droite",
                simulation,
                &mut r,
                journal,
            ),
            Action::CopierDroiteVersGauche(c) => copier(
                &profil.droite,
                &profil.gauche,
                c,
                "droite -> gauche",
                simulation,
                &mut r,
                journal,
            ),
            Action::CreerDossierGauche(c) => {
                creer_dossier(&profil.gauche, c, "gauche", simulation, &mut r, journal)
            }
            Action::CreerDossierDroite(c) => {
                creer_dossier(&profil.droite, c, "droite", simulation, &mut r, journal)
            }
            Action::SupprimerGauche(c) => {
                supprimer(&profil.gauche, c, "gauche", simulation, &mut r, journal)
            }
            Action::SupprimerDroite(c) => {
                supprimer(&profil.droite, c, "droite", simulation, &mut r, journal)
            }
            Action::Conflit(c, raison) => {
                let msg = format!("{c} : {raison}");
                journal.avertissement(&format!("Conflit non résolu, {msg}"));
                r.conflits.push(msg);
            }
        }
    }
    if profil.mode == Mode::Synchro && !simulation && r.erreurs.is_empty() {
        if let Err(e) = etat::enregistrer_apres_execution(profil, plan) {
            let msg = format!("Mise à jour de l'état de base impossible : {e}");
            journal.erreur(&msg);
            r.erreurs.push(msg);
        }
    }
    journal.info(&format!(
        "Résumé : {} copie(s), {} suppression(s), {} dossier(s) créé(s), {} octet(s), {} conflit(s), {} erreur(s)",
        r.copies,
        r.suppressions,
        r.dossiers_crees,
        r.octets,
        r.conflits.len(),
        r.erreurs.len()
    ));
    r
}

fn erreur(r: &mut Rapport, journal: &mut Journal, msg: String) {
    journal.erreur(&msg);
    r.erreurs.push(msg);
}

fn copier(
    src_racine: &Path,
    dst_racine: &Path,
    chemin: &str,
    sens: &str,
    simulation: bool,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    let src = joindre(src_racine, chemin);
    let dst = joindre(dst_racine, chemin);
    journal.detail(&format!("Copie ({sens}) : {chemin}"));
    let meta = match fs::metadata(&src) {
        Ok(m) => m,
        Err(e) => return erreur(r, journal, format!("Copie de {chemin} impossible : {e}")),
    };
    if simulation {
        r.copies += 1;
        r.octets += meta.len();
        return;
    }
    match copier_fichier(&src, &dst, &meta) {
        Ok(n) => {
            r.copies += 1;
            r.octets += n;
        }
        Err(e) => erreur(r, journal, format!("Copie de {chemin} impossible : {e}")),
    }
}

/// Copie vers un fichier temporaire voisin, restaure la date, puis renomme.
fn copier_fichier(src: &Path, dst: &Path, meta: &fs::Metadata) -> std::io::Result<u64> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut nom = dst.file_name().unwrap_or_default().to_os_string();
    nom.push(".syncrust.tmp");
    let tmp = dst.with_file_name(nom);
    let resultat = (|| {
        let n = fs::copy(src, &tmp)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&tmp)?
            .set_modified(meta.modified()?)?;
        fs::rename(&tmp, dst)?;
        Ok(n)
    })();
    if resultat.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    resultat
}

fn creer_dossier(
    racine: &Path,
    chemin: &str,
    cote: &str,
    simulation: bool,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    journal.detail(&format!("Création du dossier ({cote}) : {chemin}"));
    if simulation {
        r.dossiers_crees += 1;
        return;
    }
    match fs::create_dir_all(joindre(racine, chemin)) {
        Ok(()) => r.dossiers_crees += 1,
        Err(e) => erreur(
            r,
            journal,
            format!("Création du dossier {chemin} impossible : {e}"),
        ),
    }
}

fn supprimer(
    racine: &Path,
    chemin: &str,
    cote: &str,
    simulation: bool,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    journal.detail(&format!("Suppression ({cote}) : {chemin}"));
    if simulation {
        r.suppressions += 1;
        return;
    }
    let cible = joindre(racine, chemin);
    let res = match fs::symlink_metadata(&cible) {
        Ok(m) if m.is_dir() => fs::remove_dir(&cible),
        Ok(_) => fs::remove_file(&cible),
        Err(e) => Err(e),
    };
    match res {
        Ok(()) => r.suppressions += 1,
        Err(e) => erreur(
            r,
            journal,
            format!("Suppression de {chemin} impossible : {e}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_de_retour() {
        let mut r = Rapport::default();
        assert_eq!(code_retour(&r), 0);
        r.conflits.push("a : x".into());
        assert_eq!(code_retour(&r), 1);
        r.erreurs.push("e".into());
        assert_eq!(code_retour(&r), 2);
        r.abandon = Some("stop".into());
        assert_eq!(code_retour(&r), 3);
    }
}
