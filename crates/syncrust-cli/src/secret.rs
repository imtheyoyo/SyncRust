//! Sous-commande `syncrust secret` : gestion du coffre de secrets (identifiants
//! réseau, mots de passe d'archive).
//!
//! `ajouter` (alias `definir`), `lister` (noms seulement) et `supprimer`. Le mot
//! de passe d'un secret est saisi sans écho (`rpassword`) dans une console
//! interactive, ou lu sur la première ligne de l'entrée standard (scripts) ;
//! jamais en argument de ligne de commande, jamais affiché ni journalisé.
//!
//! Deux protections, au choix (`--protection`, ou celle d'un profil avec
//! `--profil`) : `fichier-cle` (défaut, coffre `data\secrets\coffre.toml` et
//! fichier-clé voisin) ou `mot-de-passe` (coffre `coffre-maitre.toml`, mot de
//! passe maître pris dans la variable `SYNCRUST_MOT_DE_PASSE_MAITRE` ou saisi).

use clap::{Args, Subcommand, ValueEnum};
use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::secrets::{
    dossier_secrets, mot_de_passe_maitre_env, Zeroizing, FICHIER_COFFRE_MAITRE,
    VARIABLE_MOT_DE_PASSE_MAITRE,
};
use syncrust_core::{Chiffrement, Coffre, Profil, Protection, ProtectionSecrets, Secret};

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq, Debug)]
pub enum ProtectionArg {
    /// Clé aléatoire rangée à côté du coffre (défaut ; tâches planifiées sans saisie).
    FichierCle,
    /// Mot de passe maître (variable d'environnement ou saisie).
    MotDePasse,
}

impl From<ProtectionSecrets> for ProtectionArg {
    fn from(p: ProtectionSecrets) -> Self {
        match p {
            ProtectionSecrets::FichierCle => ProtectionArg::FichierCle,
            ProtectionSecrets::MotDePasse => ProtectionArg::MotDePasse,
        }
    }
}

/// Choix du coffre visé.
#[derive(Args, Clone)]
pub struct OptionsCoffre {
    /// Protection du coffre visé (défaut : fichier-cle).
    #[arg(long, value_enum)]
    protection: Option<ProtectionArg>,
    /// Prend la protection indiquée par `secrets.protection` de ce profil.
    #[arg(long, conflicts_with = "protection")]
    profil: Option<PathBuf>,
    /// Dossier des coffres (défaut : `data\secrets` à côté de l'exécutable).
    #[arg(long)]
    dossier: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum CommandeSecret {
    /// Enregistre (ou remplace) un secret ; le mot de passe est saisi sans écho
    /// (ou lu sur l'entrée standard si elle n'est pas une console).
    #[command(alias = "definir")]
    Ajouter {
        /// Nom du secret, tel qu'il est cité dans le profil.
        nom: String,
        /// Identifiant (laisser vide pour un mot de passe d'archive).
        #[arg(long)]
        utilisateur: Option<String>,
        #[command(flatten)]
        coffre: OptionsCoffre,
    },
    /// Liste les noms des secrets (jamais leurs valeurs).
    Lister {
        #[command(flatten)]
        coffre: OptionsCoffre,
    },
    /// Supprime un secret.
    Supprimer {
        nom: String,
        #[command(flatten)]
        coffre: OptionsCoffre,
    },
}

/// Exécute une commande `secret`.
pub fn executer(commande: CommandeSecret) -> Result<i32, String> {
    match commande {
        CommandeSecret::Ajouter {
            nom,
            utilisateur,
            coffre,
        } => {
            let mut c = ouvrir(&coffre)?;
            let mdp = saisir_mot_de_passe_du_secret()?;
            let existait = c.lire(&nom).is_ok();
            c.definir(
                &nom,
                Secret::nouveau(utilisateur.as_deref().unwrap_or(""), &mdp),
            )
            .map_err(|e| e.to_string())?;
            println!(
                "Secret « {nom} » {}.",
                if existait { "remplacé" } else { "enregistré" }
            );
            Ok(0)
        }
        CommandeSecret::Lister { coffre } => {
            let c = ouvrir(&coffre)?;
            let noms = c.noms();
            if noms.is_empty() {
                println!("Aucun secret enregistré.");
            }
            for n in noms {
                println!("{n}");
            }
            Ok(0)
        }
        CommandeSecret::Supprimer { nom, coffre } => {
            let mut c = ouvrir(&coffre)?;
            if c.supprimer(&nom).map_err(|e| e.to_string())? {
                println!("Secret « {nom} » supprimé.");
                Ok(0)
            } else {
                eprintln!("Secret « {nom} » introuvable.");
                Ok(1)
            }
        }
    }
}

/// Ouvre le coffre désigné par les options de la ligne de commande.
fn ouvrir(o: &OptionsCoffre) -> Result<Coffre, String> {
    let protection = match (&o.profil, o.protection) {
        (Some(chemin), _) => Profil::charger(chemin)
            .map_err(|e| e.to_string())?
            .secrets
            .protection
            .into(),
        (None, Some(p)) => p,
        (None, None) => ProtectionArg::FichierCle,
    };
    let dossier = match &o.dossier {
        Some(d) => d.clone(),
        None => dossier_secrets()
            .ok_or_else(|| "dossier de l'exécutable introuvable (data\\secrets)".to_string())?,
    };
    ouvrir_dossier(&dossier, protection)
}

fn ouvrir_dossier(dossier: &Path, protection: ProtectionArg) -> Result<Coffre, String> {
    let p = match protection {
        ProtectionArg::FichierCle => Protection::FichierCle,
        ProtectionArg::MotDePasse => {
            let nouveau = !dossier.join(FICHIER_COFFRE_MAITRE).exists();
            Protection::MotDePasse(mot_de_passe_maitre(nouveau)?)
        }
    };
    Coffre::ouvrir(dossier, p).map_err(|e| e.to_string())
}

fn console_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Mot de passe maître : variable d'environnement, sinon saisie (avec
/// confirmation à la création du coffre) dans une console interactive.
fn mot_de_passe_maitre(creation: bool) -> Result<Zeroizing<String>, String> {
    if let Some(m) = mot_de_passe_maitre_env() {
        return Ok(m);
    }
    if !console_interactive() {
        return Err(format!(
            "mot de passe maître requis : définissez la variable d'environnement \
             {VARIABLE_MOT_DE_PASSE_MAITRE} (exécution non interactive)"
        ));
    }
    let m = invite("Mot de passe maître : ")?;
    if m.is_empty() {
        return Err("le mot de passe maître ne peut pas être vide".to_string());
    }
    if creation {
        let confirmation = invite("Confirmez le mot de passe maître : ")?;
        if *m != *confirmation {
            return Err("les deux mots de passe maîtres diffèrent".to_string());
        }
    }
    Ok(m)
}

/// Saisie sans écho sur la console.
fn invite(texte: &str) -> Result<Zeroizing<String>, String> {
    rpassword::prompt_password(texte)
        .map(Zeroizing::new)
        .map_err(|e| format!("saisie impossible : {e}"))
}

/// Mot de passe du secret : saisi sans écho (deux fois) dans une console, sinon
/// première ligne de l'entrée standard.
fn saisir_mot_de_passe_du_secret() -> Result<Zeroizing<String>, String> {
    if std::io::stdin().is_terminal() {
        let m = invite("Mot de passe du secret : ")?;
        let confirmation = invite("Confirmez le mot de passe : ")?;
        if *m != *confirmation {
            return Err("les deux mots de passe diffèrent".to_string());
        }
        return Ok(m);
    }
    let mut ligne = Zeroizing::new(String::new());
    std::io::stdin()
        .lock()
        .read_line(&mut ligne)
        .map_err(|e| format!("lecture de l'entrée standard impossible : {e}"))?;
    while ligne.ends_with(['\n', '\r']) {
        ligne.pop();
    }
    if ligne.is_empty() {
        return Err("aucun mot de passe reçu sur l'entrée standard".to_string());
    }
    Ok(ligne)
}

/// Le profil cite-t-il des secrets (identifiant réseau, mot de passe d'archive) ?
pub fn profil_utilise_des_secrets(p: &Profil) -> bool {
    let reseau = [&p.reseau.gauche, &p.reseau.droite]
        .into_iter()
        .flatten()
        .any(|c| !c.identifiant.trim().is_empty());
    let archive = p.compression.chiffrement != Chiffrement::Aucun
        && !p.compression.mot_de_passe.trim().is_empty();
    let distant = [&p.distant.gauche, &p.distant.droite]
        .into_iter()
        .flatten()
        .any(|d| !d.identifiant.trim().is_empty() || !d.phrase_cle.trim().is_empty());
    reseau || archive || distant
}

/// Coffre à passer au moteur pour ce profil (protection `fichier_cle` ou
/// `mot_de_passe`, d'après `profil.secrets`). `None` si le profil ne cite aucun
/// secret : le coffre n'est alors ni ouvert ni demandé. L'ouverture n'écrit
/// jamais rien (simulation et `plan` restent sans écriture).
pub fn coffre_pour_profil(profil: &Profil) -> Result<Option<Arc<Coffre>>, String> {
    if !profil_utilise_des_secrets(profil) {
        return Ok(None);
    }
    let dossier = dossier_secrets()
        .ok_or_else(|| "dossier de l'exécutable introuvable (data\\secrets)".to_string())?;
    let c = ouvrir_dossier(&dossier, profil.secrets.protection.into())?;
    Ok(Some(Arc::new(c)))
}

/// Ouvre le coffre du profil (protection d'après `profil.secrets`), sans
/// condition.
pub fn ouvrir_pour_profil(profil: &Profil) -> Result<Arc<Coffre>, String> {
    let dossier = dossier_secrets()
        .ok_or_else(|| "dossier de l'exécutable introuvable (data\\secrets)".to_string())?;
    Ok(Arc::new(ouvrir_dossier(
        &dossier,
        profil.secrets.protection.into(),
    )?))
}

/// Vrai si les notifications du profil citent des entrées du coffre
/// (`url_coffre`, `jeton_coffre`, compte SMTP authentifié).
pub fn notifications_citent_des_secrets(
    profil: &Profil,
    config: &syncrust_core::ConfigGlobale,
) -> bool {
    syncrust_planif::tache::gestion::secrets_cites(profil, Some(config))
        .iter()
        .any(|s| *s == "webhook" || *s == "SMTP")
}

#[cfg(test)]
mod tests {
    use super::*;
    use syncrust_core::{ConnexionReseau, Mode};

    #[test]
    fn profil_distant_avec_identifiant_utilise_le_coffre() {
        let mut p = Profil::nouveau("t", "g", "sftp://nas/x", Mode::Sauvegarde);
        assert!(!profil_utilise_des_secrets(&p));
        p.distant.droite = Some(syncrust_core::OptionsDistant {
            identifiant: "nas".into(),
            ..Default::default()
        });
        assert!(profil_utilise_des_secrets(&p));
    }

    #[test]
    fn profil_sans_secret_n_ouvre_aucun_coffre() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        assert!(!profil_utilise_des_secrets(&p));
        assert!(coffre_pour_profil(&p).unwrap().is_none());
    }

    #[test]
    fn secrets_cites_detectes() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.reseau.droite = Some(ConnexionReseau::default());
        assert!(!profil_utilise_des_secrets(&p), "section sans identifiant");
        p.reseau.droite = Some(ConnexionReseau {
            identifiant: "nas".into(),
            ..Default::default()
        });
        assert!(profil_utilise_des_secrets(&p));
        let mut q = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        q.compression.mot_de_passe = "archive".into();
        assert!(!profil_utilise_des_secrets(&q), "pas de chiffrement");
        q.compression.chiffrement = Chiffrement::Aes256;
        assert!(profil_utilise_des_secrets(&q));
    }

    #[test]
    fn protection_du_profil() {
        assert_eq!(
            ProtectionArg::from(ProtectionSecrets::MotDePasse),
            ProtectionArg::MotDePasse
        );
        assert_eq!(
            ProtectionArg::from(ProtectionSecrets::FichierCle),
            ProtectionArg::FichierCle
        );
    }
}
