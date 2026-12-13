//! `syncrust notifications` (lot D) : essai d'un canal, inscription et retrait
//! de l'identifiant des toasts sous HKCU (P1, commande explicite seulement :
//! `syncrust_notif::aumid`).

use clap::Subcommand;
use std::path::PathBuf;

/// Actions de `syncrust notifications`.
#[derive(Subcommand, Debug)]
pub enum CommandeNotifications {
    /// Envoie une notification d'essai pour un profil.
    Essayer {
        profil: PathBuf,
        /// `toast`, `webhook` ou `email` (défaut : tous les canaux du profil).
        #[arg(long)]
        canal: Option<String>,
    },
    /// Inscrit l'identifiant des toasts (une clé sous HKCU).
    Enregistrer,
    /// Retire l'identifiant des toasts.
    Desenregistrer,
}

/// `syncrust notifications` (lot D).
pub fn executer(c: CommandeNotifications) -> Result<i32, String> {
    let _ = c;
    Err("syncrust notifications : non implémenté (lot D)".into())
}
