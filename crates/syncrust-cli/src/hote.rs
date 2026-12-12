//! Sous-commande `syncrust hote` : hôtes SFTP connus (`data\hotes_connus`).
//!
//! Lot 0 : `lister` et `oublier` fonctionnent ; `verifier` (connexion sans
//! authentification, empreinte affichée, « Mémoriser ? (o/N) ») est réservé au
//! lot F.

use clap::Subcommand;
use std::path::PathBuf;
use syncrust_core::distant::hotes_connus::HotesConnus;

#[derive(Subcommand)]
pub enum CommandeHote {
    /// Liste les hôtes connus et leurs empreintes.
    Lister,
    /// Oublie un hôte (`[hote]:port`), par exemple après un changement légitime de clé.
    Oublier { hote: String },
    /// Se connecte sans s'authentifier, affiche l'empreinte de la clé d'hôte et
    /// propose de la mémoriser.
    Verifier { url: String },
}

fn dossier() -> Result<PathBuf, String> {
    syncrust_core::secrets::dossier_donnees()
        .ok_or_else(|| "dossier de l'exécutable introuvable (data)".to_string())
}

pub fn executer(c: CommandeHote) -> Result<i32, String> {
    match c {
        CommandeHote::Lister => {
            let h = HotesConnus::charger(&dossier()?).map_err(|e| e.to_string())?;
            for a in &h.avertissements {
                eprintln!("Avertissement : {a}");
            }
            for x in h.hotes() {
                println!("{}  {}  {}  {}", x.hote, x.algorithme, x.empreinte, x.date);
            }
            Ok(0)
        }
        CommandeHote::Oublier { hote } => {
            let d = dossier()?;
            let mut h = HotesConnus::charger(&d).map_err(|e| e.to_string())?;
            if !h.oublier(&hote) {
                eprintln!("Hôte inconnu : {hote}");
                return Ok(1);
            }
            h.enregistrer(&d).map_err(|e| e.to_string())?;
            println!("Hôte oublié : {hote}");
            Ok(0)
        }
        CommandeHote::Verifier { url } => {
            let _ = url;
            Err("syncrust hote verifier : non implémenté (lot F)".into())
        }
    }
}
