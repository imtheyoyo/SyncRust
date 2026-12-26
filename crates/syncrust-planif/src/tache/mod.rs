//! Couche B : tâches du Planificateur de tâches de Windows
//! (`docs/PLAN_v0.5.md` §5.2).
//!
//! - [`Planificateur`] : accès à la bibliothèque des tâches. Implémentations :
//!   `PlanificateurWindows` (COM `ITaskService`, lot C, Windows seulement) et
//!   [`PlanificateurMemoire`] (tests Linux, CI de la logique, MCP hors Windows).
//! - [`generer_xml`] (lot C) : XML de tâche (schéma 1.3), pur.
//! - [`diagnostiquer`] (lot C) : état d'une tâche relue, pur.
//!
//! Le mot de passe Windows du mode `mot_de_passe` ne vit que dans
//! [`CompteTache::MotDePasse`] (effacé à la destruction) : jamais stocké,
//! journalisé, affiché ni passé sur une ligne de commande.

pub mod gestion;
mod lecture;
mod memoire;
pub(crate) mod xml;

#[cfg(windows)]
mod com;

pub use lecture::{
    analyser, autre_installation, date_enregistrement, diagnostiquer, duree_secondes,
    memes_chemins, ChampsTache,
};
pub use memoire::PlanificateurMemoire;
pub use xml::{
    arguments_action, assainir_nom, avec_date_enregistrement, chemin_tache, chemin_tache_veille,
    duree_minutes, duree_repetition, echapper, empreinte_planification, generer_xml,
    generer_xml_veille, guillemets, id_du_profil, nom_tache, normaliser_dossier, resume_calendrier,
    PREFIXE_RACINE,
};

#[cfg(windows)]
pub use com::PlanificateurWindows;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use syncrust_core::Result;
use zeroize::Zeroizing;

/// Dossier imposé des tâches de recette du serveur MCP (constante, jamais un
/// paramètre).
pub const DOSSIER_TESTS_MCP: &str = r"\SyncRust\Tests";

/// SID fictif utilisé hors Windows (tests, MCP sur le faux planificateur).
pub const SID_FICTIF: &str = "S-1-5-21-1000-1000-1000-1001";

/// SID de l'utilisateur courant (principal des tâches) : jeton du processus
/// sous Windows, [`SID_FICTIF`] ailleurs.
pub fn utilisateur_sid() -> Result<String> {
    #[cfg(windows)]
    {
        com::sid_utilisateur_courant()
    }
    #[cfg(not(windows))]
    {
        Ok(SID_FICTIF.to_string())
    }
}

/// Accès à la bibliothèque des tâches. Les chemins sont complets
/// (`\SyncRust\Photos (9f1c2b7e)`), les dossiers aussi (`\SyncRust`).
pub trait Planificateur {
    /// Tâches du dossier (non récursif).
    fn lister(&self, dossier: &str) -> Result<Vec<TacheLue>>;
    /// Crée ou remplace la tâche `chemin` (dossier créé au besoin).
    fn enregistrer(&self, chemin: &str, xml: &str, compte: &CompteTache) -> Result<TacheLue>;
    /// Supprime la tâche.
    fn supprimer(&self, chemin: &str) -> Result<()>;
    /// Lance la tâche maintenant (`IRegisteredTask::Run`).
    fn executer(&self, chemin: &str) -> Result<()>;
    /// Active ou désactive la tâche.
    fn activer(&self, chemin: &str, actif: bool) -> Result<()>;
    /// Supprime le dossier s'il ne contient plus aucune tâche.
    fn supprimer_dossier_si_vide(&self, dossier: &str) -> Result<()>;
}

/// Compte d'enregistrement d'une tâche.
pub enum CompteTache {
    /// Utilisateur connecté (`InteractiveToken`).
    Connecte,
    /// Connecté ou non : mot de passe Windows saisi sans écho, passé
    /// directement à `RegisterTask`, effacé à la destruction.
    MotDePasse { mot_de_passe: Zeroizing<String> },
    /// Connecté ou non, sans mot de passe (S4U).
    SansMotDePasse,
}

impl std::fmt::Debug for CompteTache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Jamais le mot de passe.
        f.write_str(match self {
            CompteTache::Connecte => "Connecte",
            CompteTache::MotDePasse { .. } => "MotDePasse(***)",
            CompteTache::SansMotDePasse => "SansMotDePasse",
        })
    }
}

/// État d'exécution d'une tâche, tel que le Planificateur le rapporte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EtatTache {
    Inconnu,
    Desactivee,
    EnFile,
    Prete,
    EnCours,
}

/// Tâche relue dans la bibliothèque.
#[derive(Debug, Clone, PartialEq)]
pub struct TacheLue {
    pub chemin: String,
    /// XML renvoyé par le Planificateur (`IRegisteredTask::Xml`), reformaté
    /// par lui : à comparer champ par champ, jamais en texte brut.
    pub xml: String,
    pub etat: EtatTache,
    pub derniere_execution: Option<DateTime<Local>>,
    pub prochaine_execution: Option<DateTime<Local>>,
    /// Code de la dernière exécution (0 à 3 pour SyncRust ; HRESULT sinon).
    pub dernier_resultat: Option<i32>,
    /// Élément `<Data>` SyncRust ; absent : tâche étrangère (jamais modifiée).
    pub donnees: Option<DonneesSyncRust>,
}

/// Genre d'une tâche SyncRust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenreTache {
    /// Exécution d'un profil.
    #[default]
    Profil,
    /// Lancement de la veille à l'ouverture de session (`\SyncRust\Veille`).
    Veille,
}

/// Contenu JSON de l'élément `<Data>` d'une tâche SyncRust :
/// `{"syncrust":1,"type":"profil","id":"…","profil":"…","exe":"…","empreinte":"…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DonneesSyncRust {
    /// Version du format (1).
    pub syncrust: u32,
    #[serde(rename = "type", default)]
    pub genre: GenreTache,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Chemin absolu du profil.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profil: Option<String>,
    /// Chemin absolu de l'exécutable de l'action.
    pub exe: String,
    /// SHA-256 de la planification normalisée (diagnostic `a_mettre_a_jour`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empreinte: Option<String>,
}

impl DonneesSyncRust {
    /// Lit l'élément `<Data>` d'un XML de tâche : `None` si absent, illisible
    /// ou non SyncRust (tâche étrangère).
    pub fn depuis_xml(xml: &str) -> Option<DonneesSyncRust> {
        let doc = roxmltree::Document::parse(xml).ok()?;
        let data = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "Data")?;
        let d: DonneesSyncRust = serde_json::from_str(data.text()?.trim()).ok()?;
        (d.syncrust >= 1).then_some(d)
    }
}

/// Forme de l'action d'une tâche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormeAction {
    /// `syncrustw.exe run "<profil absolu>" --declencheur planificateur
    /// [--journaux D] [--donnees D]`.
    Cli {
        journaux: Option<PathBuf>,
        donnees: Option<PathBuf>,
    },
    /// Tâche de recette du serveur MCP (P15) :
    /// `syncrust-mcp.exe --racine R <options du serveur> --executer
    /// "<profil relatif>" --declencheur planificateur`.
    Mcp {
        racine: PathBuf,
        options: Vec<String>,
        profil_relatif: String,
    },
    /// `syncrustw.exe veille [--donnees D]` (tâche d'ouverture de session,
    /// §5.6).
    Veille { donnees: Option<PathBuf> },
}

/// Exécutable et arguments de l'action d'une tâche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CibleAction {
    /// Chemin absolu de l'exécutable (`syncrustw.exe` ou `syncrust-mcp.exe`).
    pub exe: PathBuf,
    /// Dossier de travail (dossier de l'exécutable).
    pub dossier_travail: PathBuf,
    pub forme: FormeAction,
}

/// Diagnostic d'une tâche (`PLAN_v0.5.md` §5.2, tableau des états).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EtatDiagnostic {
    Ok,
    Orpheline,
    AMettreAJour,
    Modifiee,
    CheminObsolete,
    /// Tâche valide d'une autre installation de SyncRust : jamais réparée.
    AutreInstallation,
    /// Profil présent mais illisible, ou sur un lecteur ou un partage absent :
    /// jamais supprimée.
    Illisible,
    Desactivee,
    Etrangere,
}

/// Résultat de [`diagnostiquer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub etat: EtatDiagnostic,
    /// Champs modifiés hors SyncRust (`modifiee`) : `declencheur`, `compte`,
    /// `action`…
    pub champs: Vec<String>,
    /// Explication lisible.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn donnees_relues_dans_le_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Author>SyncRust</Author></RegistrationInfo>
  <Data>{"syncrust":1,"id":"abc","profil":"C:\\p.toml","exe":"C:\\syncrustw.exe","empreinte":"e"}</Data>
</Task>"#;
        let d = DonneesSyncRust::depuis_xml(xml).unwrap();
        assert_eq!(d.genre, GenreTache::Profil);
        assert_eq!(d.id.as_deref(), Some("abc"));
        assert_eq!(d.profil.as_deref(), Some(r"C:\p.toml"));
        assert!(DonneesSyncRust::depuis_xml("<Task><Data>autre</Data></Task>").is_none());
        assert!(DonneesSyncRust::depuis_xml("<Task/>").is_none());
        assert!(DonneesSyncRust::depuis_xml("pas du xml").is_none());
    }

    #[test]
    fn mot_de_passe_jamais_affiche() {
        let c = CompteTache::MotDePasse {
            mot_de_passe: Zeroizing::new("secret-42".into()),
        };
        assert_eq!(format!("{c:?}"), "MotDePasse(***)");
    }
}
