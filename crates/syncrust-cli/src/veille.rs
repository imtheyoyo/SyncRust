//! `syncrust veille` (lot F ; `installer` et `desinstaller` : lot G) : résident
//! qui surveille les déclencheurs internes des profils
//! (`docs/PLAN_v0.5.md` §5.4 et §5.6).

use clap::Subcommand;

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

/// `syncrust veille` (lots F et G).
pub fn executer(profils: Vec<String>, c: Option<CommandeVeille>) -> Result<i32, String> {
    let _ = (profils, c);
    Err("syncrust veille : non implémenté (lots F et G)".into())
}
