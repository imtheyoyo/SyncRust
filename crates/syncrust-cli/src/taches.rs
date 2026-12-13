//! `syncrust taches` (lot C) : liste, diagnostic et réparation des tâches
//! SyncRust du Planificateur (`docs/PLAN_v0.5.md` §5.2 et §5.3).

use clap::Subcommand;
use std::path::PathBuf;

/// Actions de `syncrust taches` (défaut : `lister`).
#[derive(Subcommand, Debug)]
pub enum CommandeTaches {
    /// Liste les tâches et leur diagnostic.
    Lister,
    /// Vérifie les tâches et signale les exécutions manquées.
    Verifier,
    /// Réenregistre les tâches à mettre à jour ou au chemin obsolète.
    Reparer,
    /// Supprime les tâches orphelines (après confirmation).
    NettoyerOrphelines {
        #[arg(long)]
        oui: bool,
    },
    /// Lance la tâche d'un profil maintenant.
    Executer { profil: PathBuf },
}

/// `syncrust taches` (lot C).
pub fn executer(c: Option<CommandeTaches>) -> Result<i32, String> {
    let _ = c;
    Err("syncrust taches : non implémenté (lot C)".into())
}
