//! Type d'erreur commun du cœur.

use std::path::{Path, PathBuf};
use thiserror::Error;

/// Erreurs possibles du cœur de SyncRust.
#[derive(Debug, Error)]
pub enum Erreur {
    /// Erreur d'entrée/sortie liée à un chemin.
    #[error("Erreur d'E/S sur {chemin} : {source}")]
    Io {
        chemin: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// Profil invalide ou configuration incohérente.
    #[error("Profil invalide : {0}")]
    Profil(String),
    /// Lecture TOML impossible.
    #[error("Lecture TOML impossible : {0}")]
    Toml(#[from] toml::de::Error),
    /// Écriture TOML impossible.
    #[error("Écriture TOML impossible : {0}")]
    TomlEcriture(#[from] toml::ser::Error),
    /// Erreur JSON (fichier d'état).
    #[error("Erreur JSON : {0}")]
    Json(#[from] serde_json::Error),
    /// Motif de filtre invalide (expression régulière incorrecte).
    #[error("Motif de filtre invalide : {0}")]
    Motif(String),
    /// Le profil exige un processus élevé (administrateur) et il ne l'est pas.
    /// La CLI peut relancer l'exécution élevée ; le serveur MCP échoue.
    #[error("Élévation requise : {0}")]
    ElevationRequise(String),
    /// Connexion ou chemin réseau impossible.
    #[error("Erreur réseau : {0}")]
    Reseau(String),
    /// Résolution d'un volume (étiquette, numéro de série) impossible.
    #[error("Volume : {0}")]
    Volume(String),
    /// Secret (identifiant, mot de passe) introuvable ou coffre inutilisable.
    /// Le message ne contient jamais de mot de passe.
    #[error("Secret : {0}")]
    Secret(String),
    /// Archive (ZIP) illisible, non reconnue ou impossible à écrire.
    #[error("Archive : {0}")]
    Archive(String),
    /// Emplacement distant (v0.4) : connexion, authentification, clé d'hôte,
    /// certificat, client absent ou hôte non autorisé. Le message ne contient
    /// jamais de secret.
    #[error("Distant : {0}")]
    Distant(String),
    /// Planificateur de tâches de Windows ou veille (v0.5) : tâche absente,
    /// enregistrement refusé, déclencheur inutilisable. Le message ne contient
    /// jamais de mot de passe.
    #[error("Planification : {0}")]
    Planification(String),
    /// Exécution interrompue entre deux dossiers du scan (v0.5) : échéance
    /// dépassée ou annulation. Le moteur la transforme en abandon (code 3) ;
    /// le message est « durée maximale dépassée » ou « exécution annulée ».
    #[error("{0}")]
    Interrompue(String),
    /// Fonction prévue par le plan de version mais pas encore livrée (le
    /// message cite le lot qui la livre). Jamais renvoyée par une version
    /// publiée.
    #[error("Non implémenté : {0}")]
    NonImplemente(String),
}

impl Erreur {
    /// Construit une erreur d'E/S en y associant le chemin concerné.
    pub fn io(chemin: &Path, source: std::io::Error) -> Self {
        Erreur::Io {
            chemin: chemin.to_path_buf(),
            source,
        }
    }
}

/// Résultat standard du cœur.
pub type Result<T> = std::result::Result<T, Erreur>;
