//! `syncrust journal` (lot A) : lecture d'un journal (`.jsonl` ou ancien
//! `.log`) et rotation à la demande (`docs/PLAN_v0.5.md` §4.4 et §4.5).

use clap::{Subcommand, ValueEnum};
use std::path::PathBuf;

/// Format de sortie.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum FormatJournal {
    Texte,
    Html,
    Json,
    Resume,
}

/// Actions de `syncrust journal`.
#[derive(Subcommand, Debug)]
pub enum CommandeJournal {
    /// Applique la rotation des journaux d'un profil.
    Purger { profil: PathBuf },
}

/// `syncrust journal` (lot A).
pub fn executer(
    action: Option<CommandeJournal>,
    cible: Option<PathBuf>,
    format: FormatJournal,
    ouvrir: bool,
) -> Result<i32, String> {
    let _ = (action, cible, format, ouvrir);
    Err("syncrust journal : non implémenté (lot A)".into())
}
