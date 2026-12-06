//! Fonction de haut niveau : scan, plan, garde, exécution, état et journal.

use crate::erreur::{Erreur, Result};
use crate::etat::Etat;
use crate::executer::{executer, Rapport};
use crate::garde;
use crate::journal::{horodatage_compact_maintenant, Journal};
use crate::plan::planifier;
use crate::profil::{Mode, Profil};
use crate::scan::scanner_profil;
use crate::variables::{autoinc_incrementer, developper_profil, Contexte};
use std::fs;
use std::path::Path;

/// Lance un profil (journal non verbeux). Voir [`lancer_avec`].
pub fn lancer(profil: &Profil, simulation: bool, dossier_journaux: &Path) -> Result<Rapport> {
    lancer_avec(profil, simulation, dossier_journaux, false)
}

/// Lance un profil de bout en bout. Une erreur d'exécution fichier par fichier
/// ou un abandon du garde-fou ne sont pas des `Err` : ils sont décrits dans le
/// [`Rapport`] (voir [`crate::code_retour`]). Le journal est toujours écrit
/// dans `dossier_journaux`, même en simulation.
pub fn lancer_avec(
    profil: &Profil,
    simulation: bool,
    dossier_journaux: &Path,
    verbeux: bool,
) -> Result<Rapport> {
    let mut journal = Journal::new().avec_verbeux(verbeux);
    journal.info("Début");
    journal.info(&format!("Profil : {}", profil.nom));
    journal.info(&format!("Mode : {}", profil.mode.nom()));
    journal.info(&format!(
        "Simulation : {}",
        if simulation { "oui" } else { "non" }
    ));

    let chemin_journal = dossier_journaux.join(format!(
        "{}_{}.log",
        profil.nom_fichier(),
        horodatage_compact_maintenant()
    ));

    let mut rapport = match preparer_et_executer(profil, simulation, &mut journal) {
        Ok(r) => r,
        Err(e) => {
            journal.erreur(&e.to_string());
            journal.info("Fin (échec)");
            let _ = journal.ecrire_fichier(&chemin_journal);
            return Err(e);
        }
    };
    journal.info("Fin");
    match journal.ecrire_fichier(&chemin_journal) {
        Ok(()) => rapport.journal = Some(chemin_journal),
        Err(e) => rapport
            .avertissements
            .push(format!("Écriture du journal impossible : {e}")),
    }
    Ok(rapport)
}

fn preparer_et_executer(
    profil: &Profil,
    simulation: bool,
    journal: &mut Journal,
) -> Result<Rapport> {
    let profil_brut = profil;
    let profil = &developper_profil(profil, &Contexte::depuis_profil(profil));
    journal.info(&format!("Gauche : {}", profil.gauche.display()));
    journal.info(&format!("Droite : {}", profil.droite.display()));
    if !profil.gauche.is_dir() {
        return Err(Erreur::Profil(format!(
            "le dossier de gauche n'existe pas : {}",
            profil.gauche.display()
        )));
    }
    if !profil.droite.exists() && !simulation {
        fs::create_dir_all(&profil.droite).map_err(|e| Erreur::io(&profil.droite, e))?;
    }
    verifier_dossiers_distincts(profil)?;

    let (gauche, droite) = scanner_profil(profil)?;
    journal.info(&format!(
        "Éléments analysés : {} à gauche, {} à droite",
        gauche.len(),
        droite.len()
    ));

    let mut avertissements = Vec::new();
    let base = if profil.mode == Mode::Synchro {
        match Etat::charger(profil) {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("État de base illisible, traité comme première exécution : {e}");
                journal.avertissement(&msg);
                avertissements.push(msg);
                None
            }
        }
    } else {
        None
    };
    if profil.mode == Mode::Synchro && crate::etat::chemin_etat(profil).is_none() {
        let msg = "Aucun emplacement d'état de base : les suppressions ne seront jamais propagées";
        journal.avertissement(msg);
        avertissements.push(msg.to_string());
    }

    let plan = planifier(profil, &gauche, &droite, base.as_ref());

    // Total concerné : tous les éléments des deux côtés (une destination dont
    // tout le contenu disparaît sans rien recevoir de la source est bloquée).
    let total = gauche.len() + droite.len();
    if let Err(abandon) = garde::verifier(&plan, total, profil.garde_suppression_pct) {
        let msg = abandon.to_string();
        journal.erreur(&msg);
        incrementer_compteur(profil_brut, simulation, true, journal);
        return Ok(Rapport {
            abandon: Some(msg),
            simulation,
            avertissements,
            ..Rapport::default()
        });
    }

    let mut rapport = executer(profil, &plan, simulation, journal);
    rapport.avertissements.extend(avertissements);
    incrementer_compteur(profil_brut, simulation, rapport.abandon.is_some(), journal);
    Ok(rapport)
}

/// Incrémente `%AUTOINC%` en fin d'exécution ; une erreur n'est qu'un avertissement.
fn incrementer_compteur(profil: &Profil, simulation: bool, abandon: bool, journal: &mut Journal) {
    if let Err(e) = autoinc_incrementer(profil, simulation, abandon) {
        journal.avertissement(&format!("Compteur AUTOINC non mis à jour : {e}"));
    }
}

/// Refuse un couple de dossiers identiques ou imbriqués.
fn verifier_dossiers_distincts(profil: &Profil) -> Result<()> {
    let (Ok(g), Ok(d)) = (profil.gauche.canonicalize(), profil.droite.canonicalize()) else {
        return Ok(());
    };
    if g.starts_with(&d) || d.starts_with(&g) {
        return Err(Erreur::Profil(
            "les dossiers gauche et droite sont identiques ou imbriqués".into(),
        ));
    }
    Ok(())
}
