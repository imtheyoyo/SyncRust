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
