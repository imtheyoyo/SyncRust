//! `syncrust planifier` et `syncrust deplanifier` (lot C) : tâche du
//! Planificateur de tâches de Windows d'un profil (`docs/PLAN_v0.5.md` §5.2).

use clap::{Args, ValueEnum};
use std::path::PathBuf;

/// Compte de la tâche.
#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum CompteArg {
    /// Seulement quand l'utilisateur est connecté.
    Connecte,
    /// Connecté ou non, mot de passe Windows saisi sans écho (jamais stocké).
    MotDePasse,
    /// Connecté ou non, sans mot de passe (S4U).
    SansMotDePasse,
}

/// Arguments de `syncrust planifier`.
#[derive(Args, Debug)]
pub struct ArgsPlanifier {
    pub profil: PathBuf,
    /// Compte de la tâche (défaut : `[planification] compte` du profil).
    #[arg(long, value_enum)]
    pub compte: Option<CompteArg>,
    /// Affiche le XML de la tâche sans l'enregistrer.
    #[arg(long)]
    pub xml: bool,
    /// Ajoute l'identifiant au profil sans demander confirmation.
    #[arg(long)]
    pub oui: bool,
}

/// `syncrust planifier` (lot C).
pub fn planifier(a: ArgsPlanifier) -> Result<i32, String> {
    let _ = a;
    Err("syncrust planifier : non implémenté (lot C)".into())
}

/// `syncrust deplanifier` (lot C).
pub fn deplanifier(profil: PathBuf) -> Result<i32, String> {
    let _ = profil;
    Err("syncrust deplanifier : non implémenté (lot C)".into())
}
