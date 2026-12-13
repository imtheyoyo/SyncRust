//! Sous-commande `syncrust hote` : hôtes SFTP connus (`data\hotes_connus`).
//!
//! - `lister` : hôtes mémorisés, avec algorithme, empreinte et date ;
//! - `oublier` : retire un hôte (changement légitime de clé) ;
//! - `verifier <url sftp>` : se connecte SANS s'authentifier (aucun identifiant
//!   n'est lu ni envoyé), affiche l'empreinte de la clé d'hôte, la compare à
//!   l'hôte connu et propose de la mémoriser. À comparer avec l'empreinte
//!   donnée par l'administrateur du serveur avant de répondre « o ».

use clap::Subcommand;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use syncrust_core::distant::hotes_connus::HotesConnus;
use syncrust_core::distant::Protocole;
use syncrust_core::{analyser_url, CibleDistante};

#[derive(Subcommand)]
pub enum CommandeHote {
    /// Liste les hôtes connus et leurs empreintes.
    Lister,
    /// Oublie un hôte (`[hote]:port`), par exemple après un changement légitime de clé.
    Oublier { hote: String },
    /// Se connecte sans s'authentifier, affiche l'empreinte de la clé d'hôte et
    /// propose de la mémoriser (« Mémoriser ? (o/N) »).
    Verifier {
        /// URL SFTP du serveur, par exemple `sftp://nas.local:22/` (le chemin est ignoré).
        url: String,
        /// Mémorise sans poser la question (hôte inconnu seulement) : à réserver
        /// aux scripts qui ont déjà comparé l'empreinte.
        #[arg(long)]
        oui: bool,
        /// Délai de connexion en secondes.
        #[arg(long, default_value_t = 15)]
        delai: u32,
    },
}

fn dossier(donnees: Option<PathBuf>) -> Result<PathBuf, String> {
    match donnees {
        Some(d) => Ok(d),
        None => syncrust_core::secrets::dossier_donnees()
            .ok_or_else(|| "dossier de l'exécutable introuvable (data)".to_string()),
    }
}

/// Cible SFTP d'une URL (`Err` : message pour l'utilisateur, sans l'URL qui
/// pourrait citer un identifiant).
fn cible_sftp(url: &str) -> Result<CibleDistante, String> {
    match analyser_url(url) {
        Ok(Some(c)) if c.protocole == Protocole::Sftp => Ok(c),
        Ok(Some(_)) => Err("seul sftp:// a une clé d'hôte à vérifier".into()),
        Ok(None) => Err("attendu : une URL sftp://hote[:port]/".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Réponse « o » à la question de mémorisation (entrée standard).
fn confirmer() -> bool {
    print!("Mémoriser cette clé ? (o/N) ");
    let _ = std::io::stdout().flush();
    let mut ligne = String::new();
    if std::io::stdin().lock().read_line(&mut ligne).is_err() {
        return false;
    }
    matches!(
        ligne.trim().to_lowercase().as_str(),
        "o" | "oui" | "y" | "yes"
    )
}

pub fn executer(donnees: Option<PathBuf>, c: CommandeHote) -> Result<i32, String> {
    match c {
        CommandeHote::Lister => {
            let h = HotesConnus::charger(&dossier(donnees)?).map_err(|e| e.to_string())?;
            for a in &h.avertissements {
                eprintln!("Avertissement : {a}");
            }
            for x in h.hotes() {
                println!("{}  {}  {}  {}", x.hote, x.algorithme, x.empreinte, x.date);
            }
            Ok(0)
        }
        CommandeHote::Oublier { hote } => {
            let d = dossier(donnees)?;
            let mut h = HotesConnus::charger(&d).map_err(|e| e.to_string())?;
            if !h.oublier(&hote) {
                eprintln!("Hôte inconnu : {hote}");
                return Ok(1);
            }
            h.enregistrer(&d).map_err(|e| e.to_string())?;
            println!("Hôte oublié : {hote}");
            Ok(0)
        }
        CommandeHote::Verifier { url, oui, delai } => {
            let cible = cible_sftp(&url)?;
            let d = dossier(donnees)?;
            let mut hotes = HotesConnus::charger(&d).map_err(|e| e.to_string())?;
            let algorithme = hotes
                .chercher(&cible.cle_hote())
                .map(|h| h.algorithme.clone());
            let recue = syncrust_distant::sftp::lire_cle_hote(&cible, delai, algorithme.as_deref())
                .map_err(|e| e.to_string())?;
            println!("Hôte : {}", recue.hote);
            println!("Algorithme : {}", recue.algorithme);
            println!("Empreinte : {}", recue.empreinte);
            match hotes.chercher(&recue.hote) {
                Some(connu) if connu.meme_cle(&recue) => {
                    println!("Cette clé est déjà mémorisée ({}).", connu.date);
                    Ok(0)
                }
                Some(connu) => {
                    eprintln!(
                        "ATTENTION : la clé de {} A CHANGÉ (mémorisée : {} {}). Ne mémorisez \
                         rien avant d'avoir compris pourquoi ; si le changement est légitime : \
                         syncrust hote oublier {}",
                        recue.hote, connu.algorithme, connu.empreinte, recue.hote
                    );
                    Ok(1)
                }
                None => {
                    if oui || (std::io::stdin().is_terminal() && confirmer()) {
                        hotes.ajouter(recue.clone());
                        hotes.enregistrer(&d).map_err(|e| e.to_string())?;
                        println!("Clé mémorisée pour {}.", recue.hote);
                        Ok(0)
                    } else {
                        println!(
                            "Clé non mémorisée (répondez « o » dans une console, ou utilisez --oui)."
                        );
                        Ok(1)
                    }
                }
            }
        }
    }
}
