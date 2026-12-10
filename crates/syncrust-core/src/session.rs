//! Options de lancement et session d'exécution.
//!
//! Une [`Session`] vit le temps d'une exécution : elle possède les instantanés
//! VSS et les connexions réseau, et les libère à sa destruction (`Drop` des
//! champs), même en cas d'erreur ou de panique. Les champs sont déclarés dans
//! l'ordre inverse de leur création : instantanés, puis connexions.

use crate::profil::Profil;
use crate::reseau::Connexion;
use crate::secrets::Coffre;
use crate::securite::Capacites;
use crate::vss::Instantanes;
use std::path::PathBuf;
use std::sync::Arc;

/// Options d'une exécution qui ne sont pas dans le profil.
#[derive(Debug, Clone, Default)]
pub struct OptionsLancement {
    /// Lignes détaillées (une par fichier) dans le journal.
    pub verbeux: bool,
    /// La console est interactive (la CLI peut relancer l'exécution élevée et
    /// demander un mot de passe). Toujours faux pour le serveur MCP.
    pub interactif: bool,
    /// Coffre de secrets (identifiants réseau, mots de passe d'archive).
    pub coffre: Option<Arc<Coffre>>,
    /// Si présent (serveur MCP), tout accès par lien reste dans ce dossier.
    pub confinement: Option<PathBuf>,
    /// Préfixes UNC (`\\hote\partage`) autorisés quand `confinement` est présent.
    pub racines_reseau: Vec<String>,
    /// Les instantanés VSS sont autorisés. Faux (valeur par défaut) : un profil
    /// qui les demande (`verrous.vss` autre que `non`) est refusé. La CLI et
    /// [`crate::lancer`] l'activent ; le serveur MCP seulement avec
    /// `--autoriser-vss`.
    pub autoriser_vss: bool,
}

/// Ressources d'une exécution.
pub struct Session {
    /// Racine où lire le côté gauche (la racine vivante, ou celle d'un instantané).
    pub racine_lecture_gauche: PathBuf,
    /// Racine où lire le côté droit.
    pub racine_lecture_droite: PathBuf,
    pub instantanes: Instantanes,
    pub connexions: Vec<Connexion>,
    pub securite: Capacites,
}

impl Session {
    /// Session sans ressource : lecture directe des dossiers du profil, aucun
    /// instantané, aucune connexion, aucune copie de sécurité (comportement v0.2).
    pub fn locale(p: &Profil) -> Session {
        Session {
            racine_lecture_gauche: p.gauche.clone(),
            racine_lecture_droite: p.droite.clone(),
            instantanes: Instantanes::aucun(),
            connexions: Vec::new(),
            securite: Capacites::inactives(),
        }
    }

    /// Libère les instantanés tout de suite (avant le programme « après ») et
    /// remet les racines de lecture sur les dossiers vivants. Les connexions
    /// restent ouvertes jusqu'à la destruction de la session.
    pub fn liberer_instantanes(&mut self, p: &Profil) {
        self.instantanes = Instantanes::aucun();
        self.racine_lecture_gauche = p.gauche.clone();
        self.racine_lecture_droite = p.droite.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    #[test]
    fn session_locale_lit_les_dossiers_du_profil() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        let mut s = Session::locale(&p);
        assert_eq!(s.racine_lecture_gauche, PathBuf::from("g"));
        assert_eq!(s.racine_lecture_droite, PathBuf::from("d"));
        assert!(s.connexions.is_empty() && !s.securite.actif);
        s.racine_lecture_gauche = PathBuf::from("snap");
        s.liberer_instantanes(&p);
        assert_eq!(s.racine_lecture_gauche, PathBuf::from("g"));
    }

    #[test]
    fn options_par_defaut_sont_restrictives() {
        let o = OptionsLancement::default();
        assert!(!o.interactif && !o.autoriser_vss && o.confinement.is_none());
    }
}
