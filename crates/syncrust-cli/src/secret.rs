//! Sous-commande `syncrust secret` : gestion du coffre de secrets (identifiants
//! réseau, mots de passe d'archive).
//!
//! Lot 0 : BOUCHON (commandes reconnues, aucune n'agit). Le lot C écrit le
//! corps : saisie sans écho (`rpassword`) ou entrée standard, écriture du coffre
//! `data\secrets\`. Un mot de passe n'est jamais affiché ni journalisé.

use clap::Subcommand;
use std::sync::Arc;
use syncrust_core::{Coffre, Profil};

#[derive(Subcommand)]
pub enum CommandeSecret {
    /// Enregistre (ou remplace) un secret ; le mot de passe est saisi sans écho.
    Definir {
        /// Nom du secret, tel qu'il est cité dans le profil.
        nom: String,
        #[arg(long)]
        utilisateur: Option<String>,
    },
    /// Liste les noms des secrets (jamais leurs valeurs).
    Lister,
    /// Supprime un secret.
    Supprimer { nom: String },
}

/// Exécute une commande `secret`. Bouchon : erreur claire.
pub fn executer(commande: CommandeSecret) -> Result<i32, String> {
    match commande {
        CommandeSecret::Definir { nom, utilisateur } => {
            let _ = (nom, utilisateur);
        }
        CommandeSecret::Lister => {}
        CommandeSecret::Supprimer { nom } => {
            let _ = nom;
        }
    }
    Err("le coffre de secrets n'est pas encore disponible dans cette version".to_string())
}

/// Coffre à passer au moteur pour ce profil (protection `fichier_cle` ou
/// `mot_de_passe`, d'après `profil.secrets`). Bouchon : aucun coffre.
pub fn coffre_pour_profil(profil: &Profil) -> Result<Option<Arc<Coffre>>, String> {
    let _ = profil;
    Ok(None)
}
