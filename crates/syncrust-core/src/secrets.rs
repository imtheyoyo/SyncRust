//! Secrets (identifiants réseau, mots de passe d'archive) et coffre.
//!
//! Lot 0 : API figée et coffre EN MÉMOIRE ([`Coffre::en_memoire`]), utilisé par
//! les tests. Le coffre chiffré sur disque (`data\secrets\coffre.toml`,
//! AES-256-GCM, clé en fichier ou dérivée d'un mot de passe maître) est écrit
//! par le lot C dans [`Coffre::ouvrir`].
//!
//! Invariants : un mot de passe n'apparaît JAMAIS dans un journal, un rapport,
//! un message d'erreur ni la sortie MCP ; [`Secret`] n'implémente ni
//! `Serialize` ni un `Debug` qui le montre, et son mot de passe est effacé de
//! la mémoire à la destruction.

use crate::erreur::{Erreur, Result};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Identifiant et mot de passe.
pub struct Secret {
    utilisateur: String,
    mot_de_passe: Zeroizing<String>,
}

impl Secret {
    pub fn nouveau(u: &str, mdp: &str) -> Secret {
        Secret {
            utilisateur: u.to_string(),
            mot_de_passe: Zeroizing::new(mdp.to_string()),
        }
    }

    /// Nom d'utilisateur (non secret : il peut être journalisé).
    pub fn utilisateur(&self) -> &str {
        &self.utilisateur
    }

    /// Mot de passe : à ne transmettre qu'à l'API qui en a besoin, jamais à un
    /// message ni à un journal.
    pub fn mot_de_passe(&self) -> &str {
        &self.mot_de_passe
    }
}

impl Clone for Secret {
    fn clone(&self) -> Self {
        Secret::nouveau(&self.utilisateur, &self.mot_de_passe)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secret")
            .field("utilisateur", &self.utilisateur)
            .field("mot_de_passe", &"<masqué>")
            .finish()
    }
}

/// Protection d'un coffre sur disque.
pub enum Protection {
    /// Clé aléatoire de 32 octets rangée à côté du coffre (`coffre.cle`).
    FichierCle,
    /// Clé dérivée (Argon2id) d'un mot de passe maître.
    MotDePasse(Zeroizing<String>),
}

impl fmt::Debug for Protection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Protection::FichierCle => f.write_str("FichierCle"),
            Protection::MotDePasse(_) => f.write_str("MotDePasse(<masqué>)"),
        }
    }
}

/// Ensemble de secrets nommés.
#[derive(Debug, Default)]
pub struct Coffre {
    secrets: BTreeMap<String, Secret>,
}

impl Coffre {
    /// Coffre vide, jamais écrit sur disque (tests, serveur MCP sans coffre).
    pub fn en_memoire() -> Coffre {
        Coffre::default()
    }

    /// Ouvre (ou crée) le coffre chiffré du `dossier` (`data\secrets\`).
    /// Lot 0 : bouchon, toujours en erreur. Le lot C le remplace.
    pub fn ouvrir(dossier: &Path, p: Protection) -> Result<Coffre> {
        let _ = (dossier, p);
        Err(Erreur::Secret(
            "le coffre chiffré n'est pas encore disponible dans cette version".into(),
        ))
    }

    /// Secret nommé. Erreur « introuvable » sans jamais citer de valeur.
    pub fn lire(&self, nom: &str) -> Result<&Secret> {
        self.secrets
            .get(nom)
            .ok_or_else(|| Erreur::Secret(format!("secret « {nom} » introuvable dans le coffre")))
    }

    /// Crée ou remplace un secret. Le nom ne peut pas être vide.
    pub fn definir(&mut self, nom: &str, s: Secret) -> Result<()> {
        if nom.trim().is_empty() {
            return Err(Erreur::Secret(
                "le nom d'un secret ne peut pas être vide".into(),
            ));
        }
        self.secrets.insert(nom.to_string(), s);
        Ok(())
    }

    /// Supprime un secret ; vrai s'il existait.
    pub fn supprimer(&mut self, nom: &str) -> Result<bool> {
        Ok(self.secrets.remove(nom).is_some())
    }

    /// Noms des secrets, triés (jamais leurs valeurs).
    pub fn noms(&self) -> Vec<String> {
        self.secrets.keys().cloned().collect()
    }
}

/// Dossier des données portables : `<dossier de l'exécutable>\data`.
pub fn dossier_donnees() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|d| d.join("data"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_masque_le_mot_de_passe() {
        let s = Secret::nouveau("alice", "tres-secret-123");
        let texte = format!("{s:?}");
        assert!(!texte.contains("tres-secret-123"));
        assert!(texte.contains("alice"));
        let p = Protection::MotDePasse(Zeroizing::new("maitre-456".into()));
        assert!(!format!("{p:?}").contains("maitre-456"));
    }

    #[test]
    fn coffre_en_memoire() {
        let mut c = Coffre::en_memoire();
        assert!(c.noms().is_empty());
        c.definir("nas", Secret::nouveau("u", "p")).unwrap();
        c.definir("archive", Secret::nouveau("", "zip")).unwrap();
        assert_eq!(c.noms(), vec!["archive", "nas"]);
        assert_eq!(c.lire("nas").unwrap().utilisateur(), "u");
        assert_eq!(c.lire("nas").unwrap().mot_de_passe(), "p");
        assert!(c.supprimer("nas").unwrap());
        assert!(!c.supprimer("nas").unwrap());
        let e = c.lire("nas").unwrap_err().to_string();
        assert!(e.contains("introuvable") && e.contains("nas"));
    }

    #[test]
    fn nom_vide_refuse_et_erreur_sans_valeur() {
        let mut c = Coffre::en_memoire();
        assert!(c.definir("  ", Secret::nouveau("u", "p")).is_err());
        c.definir("x", Secret::nouveau("u", "mdp-unique")).unwrap();
        let e = c.lire("y").unwrap_err().to_string();
        assert!(!e.contains("mdp-unique"));
    }

    #[test]
    fn ouvrir_est_un_bouchon() {
        let d = tempfile::tempdir().unwrap();
        assert!(Coffre::ouvrir(d.path(), Protection::FichierCle).is_err());
    }

    #[test]
    fn dossier_donnees_a_cote_de_l_executable() {
        let d = dossier_donnees().unwrap();
        assert_eq!(d.file_name().unwrap(), "data");
    }
}
