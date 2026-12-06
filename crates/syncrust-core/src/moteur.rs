//! Fonction de haut niveau : scan, plan, garde, exécution, état et journal.

use crate::erreur::{Erreur, Result};
use crate::etat::Etat;
use crate::executer::{executer, Rapport};
use crate::filtre::avertissements_barre_oblique;
use crate::garde;
use crate::journal::{horodatage_compact_maintenant, Journal};
use crate::plan::planifier;
use crate::profil::{Mode, Profil};
use crate::programmes::{self, DecisionAvant};
use crate::scan::scanner_profil_avec_avertissements;
use crate::variables::{autoinc_incrementer, developper_profil_verifie, Contexte};
use std::fs;
use std::path::{Component, Path, PathBuf};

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

    // Programme « avant » : avant tout accès aux dossiers (il peut les monter).
    let mut avertissements_avant = Vec::new();
    let mut abandon_avant = None;
    let ctx = Contexte::depuis_profil(profil);
    let profil_dev = match developper_profil_verifie(profil, &ctx) {
        Ok(p) => p,
        Err(e) => return Err(echec(&mut journal, &chemin_journal, e)),
    };
    if let Some(p) = &profil_dev.programme_avant {
        match programmes::executer_avant(p, simulation, &mut journal) {
            DecisionAvant::Continuer(avert) => avertissements_avant.extend(avert),
            DecisionAvant::Abandonner(msg) => abandon_avant = Some(msg),
        }
    }

    let mut rapport = match abandon_avant {
        Some(msg) => Rapport {
            abandon: Some(msg),
            simulation,
            ..Rapport::default()
        },
        None => match preparer_et_executer(profil, &ctx, simulation, &mut journal) {
            Ok(r) => r,
            Err(e) => return Err(echec(&mut journal, &chemin_journal, e)),
        },
    };
    rapport.avertissements.extend(avertissements_avant);
    // Programme « après » (exécution, échec ou abandon).
    let ctx_apres = ctx
        .avec_supplementaire(
            "PROFILEFAILED",
            if rapport.abandon.is_some() || !rapport.erreurs.is_empty() {
                "1"
            } else {
                "0"
            },
        )
        .avec_supplementaire("RUNRESULT", programmes::resultat_execution(&rapport));
    match developper_profil_verifie(profil, &ctx_apres) {
        Ok(dev) => {
            if let Some(p) = &dev.programme_apres {
                let avert = programmes::executer_apres(p, simulation, &rapport, &mut journal);
                rapport.avertissements.extend(avert);
            }
        }
        Err(e) => {
            let msg = format!("Programme « après » non exécuté : {e}");
            journal.avertissement(&msg);
            rapport.avertissements.push(msg);
        }
    }
    journal.info("Fin");
    match journal.ecrire_fichier(&chemin_journal) {
        Ok(()) => rapport.journal = Some(chemin_journal),
        Err(e) => rapport
            .avertissements
            .push(format!("Écriture du journal impossible : {e}")),
    }
    Ok(rapport)
}

/// Écrit l'erreur dans le journal (écriture au mieux) puis la rend à l'appelant.
fn echec(journal: &mut Journal, chemin_journal: &Path, e: Erreur) -> Erreur {
    journal.erreur(&e.to_string());
    journal.info("Fin (échec)");
    let _ = journal.ecrire_fichier(chemin_journal);
    e
}

/// `ctx` est le contexte créé une seule fois par `lancer_avec` : même instant
/// pour le programme « avant » et pour les chemins.
fn preparer_et_executer(
    profil: &Profil,
    ctx: &Contexte,
    simulation: bool,
    journal: &mut Journal,
) -> Result<Rapport> {
    let profil_brut = profil;
    let profil = &developper_profil_verifie(profil, ctx)?;
    // Les exclusions de versions suivent les mêmes règles que les exclusions :
    // un motif invalide ou qui exclurait tout est une erreur, pas un oubli silencieux.
    crate::filtre::Filtre::nouveau(
        crate::profil::TypeFiltre::Dos,
        &[],
        &profil.versions.exclusions,
    )?;
    // Motifs v0.1 de type chemin (`docs/old`) : signalés dans le journal seulement
    // (pas dans le rapport : ce n'est pas une erreur d'exécution).
    for a in avertissements_barre_oblique(profil) {
        journal.avertissement(&a);
    }
    journal.info(&format!("Gauche : {}", profil.gauche.display()));
    journal.info(&format!("Droite : {}", profil.droite.display()));
    if !profil.gauche.is_dir() {
        return Err(Erreur::Profil(format!(
            "le dossier de gauche n'existe pas : {}",
            profil.gauche.display()
        )));
    }
    // Avant toute création de dossier, même si la droite n'existe pas encore.
    verifier_dossiers_distincts(profil)?;
    if !profil.droite.exists() && !simulation {
        fs::create_dir_all(&profil.droite).map_err(|e| Erreur::io(&profil.droite, e))?;
    }

    let (gauche, droite, reserves) = scanner_profil_avec_avertissements(profil)?;
    for r in &reserves {
        journal.avertissement(r);
    }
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

    // Garde-fou principal sur le total des deux côtés (une destination dont
    // tout le contenu disparaît sans rien recevoir de la source est bloquée),
    // puis garde-fous optionnels du profil.
    if let Err(abandon) = garde::verifier_tout(profil, &plan, &gauche, &droite) {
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

/// Chemin absolu normalisé, même s'il n'existe pas encore : normalisation
/// lexicale (`.` et `..`), puis le plus long préfixe existant est résolu
/// (liens, casse, `\\?\`) et le reste lui est rajouté.
fn chemin_absolu_normalise(chemin: &Path) -> PathBuf {
    let absolu = std::path::absolute(chemin).unwrap_or_else(|_| chemin.to_path_buf());
    let mut norm = PathBuf::new();
    for c in absolu.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            autre => norm.push(autre.as_os_str()),
        }
    }
    let mut existant = norm.clone();
    let mut reste = Vec::new();
    while !existant.exists() {
        match existant.file_name() {
            Some(n) => reste.push(n.to_os_string()),
            None => break,
        }
        if !existant.pop() {
            break;
        }
    }
    let mut resolu = existant.canonicalize().unwrap_or(existant);
    for n in reste.iter().rev() {
        resolu.push(n);
    }
    resolu
}

/// `chemin` est-il `base` ou situé dessous ? Sous Windows, la casse est ignorée.
fn est_sous(chemin: &Path, base: &Path) -> bool {
    let normaliser = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let t = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    t.to_lowercase()
                } else {
                    t
                }
            })
            .collect()
    };
    let (c, b) = (normaliser(chemin), normaliser(base));
    c.len() >= b.len() && c[..b.len()] == b[..]
}

/// Refuse un couple de dossiers identiques ou imbriqués, avant toute création
/// de dossier : la droite peut ne pas exister encore (`gauche\sous`).
fn verifier_dossiers_distincts(profil: &Profil) -> Result<()> {
    let g = chemin_absolu_normalise(&profil.gauche);
    let d = chemin_absolu_normalise(&profil.droite);
    if est_sous(&g, &d) || est_sous(&d, &g) {
        return Err(Erreur::Profil(
            "les dossiers gauche et droite sont identiques ou imbriqués".into(),
        ));
    }
    Ok(())
}
