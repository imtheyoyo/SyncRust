//! `syncrust veille` (lot F ; `installer` et `desinstaller` : lot G) : résident
//! qui surveille les déclencheurs internes des profils
//! (`docs/PLAN_v0.5.md` §5.4 et §5.6).
//!
//! - `syncrust veille [--profils <motif>]… [--donnees <dossier>]` : démarre la
//!   veille (une seule par dossier de données et par session) et rend la main
//!   à son arrêt ;
//! - `syncrust veille arreter` : demande l'arrêt de la veille en cours ;
//! - `syncrust veille etat` : affiche `data\veille\etat.json`.

use clap::Subcommand;
use std::path::PathBuf;
use syncrust_planif::veille::executant::exe_enfant;
use syncrust_planif::veille::instance::signaler_arret;
use syncrust_planif::veille::service::{
    executer_veille, lire_etat, resumer, veille_active, IssueService, OptionsService,
};

/// Actions de `syncrust veille` (sans action : démarre la veille).
#[derive(Subcommand, Debug)]
pub enum CommandeVeille {
    /// Arrête la veille en cours (événement nommé).
    Arreter,
    /// Affiche l'état de la veille (`data\veille\etat.json`).
    Etat,
    /// Crée la tâche `\SyncRust\Veille` (ouverture de session).
    Installer,
    /// Supprime la tâche `\SyncRust\Veille`.
    Desinstaller,
}

/// Dossier des données : `--donnees`, sinon `data` à côté de l'exécutable.
fn dossier_donnees(donnees: Option<PathBuf>) -> Result<PathBuf, String> {
    let d = donnees
        .or_else(syncrust_core::secrets::dossier_donnees)
        .ok_or("dossier des données introuvable (option --donnees)")?;
    Ok(std::path::absolute(&d).unwrap_or(d))
}

/// `syncrust veille` (lots F et G).
pub fn executer(
    profils: Vec<String>,
    donnees: Option<PathBuf>,
    c: Option<CommandeVeille>,
) -> Result<i32, String> {
    let explicite = donnees.is_some();
    let donnees = dossier_donnees(donnees)?;
    match c {
        None => {
            // Motifs relatifs au dossier de l'exécutable, c'est-à-dire le
            // parent de `data` (portable).
            let base = donnees
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let o = OptionsService {
                donnees: donnees.clone(),
                base,
                motifs: (!profils.is_empty()).then_some(profils),
                exe_enfant: exe_enfant().map_err(|e| e.to_string())?,
                donnees_enfant: explicite.then(|| donnees.clone()),
            };
            match executer_veille(o).map_err(|e| e.to_string())? {
                IssueService::Arretee => Ok(0),
                IssueService::DejaEnCours => Err(
                    "une veille est déjà en cours pour ce dossier de données (syncrust veille \
                     arreter pour l'arrêter)"
                        .into(),
                ),
            }
        }
        Some(CommandeVeille::Arreter) => {
            if signaler_arret(&donnees).map_err(|e| e.to_string())? {
                println!("Arrêt de la veille demandé.");
                Ok(0)
            } else {
                println!("Aucune veille en cours.");
                Ok(1)
            }
        }
        Some(CommandeVeille::Etat) => {
            let active = veille_active(&donnees).map_err(|e| e.to_string())?;
            match lire_etat(&donnees).map_err(|e| e.to_string())? {
                Some(f) => {
                    print!("{}", resumer(&f, active && f.active));
                    Ok(0)
                }
                None => {
                    println!("Aucune veille en cours (aucun état enregistré).");
                    Ok(1)
                }
            }
        }
        Some(CommandeVeille::Installer) | Some(CommandeVeille::Desinstaller) => {
            Err("syncrust veille installer|desinstaller : non implémenté (lot G)".into())
        }
    }
}
