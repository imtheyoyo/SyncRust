//! Profil de synchronisation (fichier TOML).

use crate::erreur::{Erreur, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Mode de fonctionnement d'un profil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// La gauche écrase la droite ; rien n'est jamais supprimé à droite.
    Sauvegarde,
    /// Comme la sauvegarde, et les éléments présents seulement à droite sont supprimés.
    Miroir,
    /// Synchronisation bidirectionnelle avec état de base.
    Synchro,
}

impl Mode {
    /// Nom lisible du mode.
    pub fn nom(&self) -> &'static str {
        match self {
            Mode::Sauvegarde => "sauvegarde",
            Mode::Miroir => "miroir",
            Mode::Synchro => "synchro",
        }
    }
}

fn defaut_tolerance_s() -> i64 {
    2
}
fn defaut_vrai() -> bool {
    true
}
fn defaut_exclusions() -> Vec<String> {
    vec![
        "*.db-shm".to_string(),
        "*.db-wal".to_string(),
        "*.SBSECOR".to_string(),
    ]
}
fn defaut_garde() -> u32 {
    100
}

/// Profil de synchronisation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profil {
    /// Nom du profil (sert aux noms de journal et d'état).
    pub nom: String,
    /// Dossier de gauche (source en sauvegarde/miroir).
    pub gauche: PathBuf,
    /// Dossier de droite (destination en sauvegarde/miroir).
    pub droite: PathBuf,
    /// Mode de fonctionnement.
    pub mode: Mode,
    /// Tolérance sur les dates, en secondes.
    #[serde(default = "defaut_tolerance_s")]
    pub tolerance_s: i64,
    /// Si vrai, un écart d'exactement 3600 s (± tolérance) est considéré comme identique.
    #[serde(default = "defaut_vrai")]
    pub tolerance_heure: bool,
    /// Motifs d'exclusion (globs, insensibles à la casse).
    #[serde(default = "defaut_exclusions")]
    pub exclusions: Vec<String>,
    /// Seuil du garde-fou de suppression en % (0 = désactivé, 100 = tout supprimer interdit).
    #[serde(default = "defaut_garde")]
    pub garde_suppression_pct: u32,
    /// Dossier où ranger l'état de base (sinon à côté du fichier de profil).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dossier_etat: Option<PathBuf>,
    /// Chemin du fichier dont le profil a été chargé (non sérialisé).
    #[serde(skip)]
    pub chemin_fichier: Option<PathBuf>,
}

impl Profil {
    /// Crée un profil avec les valeurs par défaut.
    pub fn nouveau(
        nom: impl Into<String>,
        gauche: impl Into<PathBuf>,
        droite: impl Into<PathBuf>,
        mode: Mode,
    ) -> Self {
        Profil {
            nom: nom.into(),
            gauche: gauche.into(),
            droite: droite.into(),
            mode,
            tolerance_s: defaut_tolerance_s(),
            tolerance_heure: true,
            exclusions: defaut_exclusions(),
            garde_suppression_pct: defaut_garde(),
            dossier_etat: None,
            chemin_fichier: None,
        }
    }

    /// Charge un profil depuis un fichier TOML.
    pub fn charger(chemin: &Path) -> Result<Profil> {
        let texte = fs::read_to_string(chemin).map_err(|e| Erreur::io(chemin, e))?;
        let mut profil: Profil = toml::from_str(&texte)?;
        if profil.tolerance_s < 0 {
            return Err(Erreur::Profil(
                "tolerance_s ne peut pas être négative".into(),
            ));
        }
        profil.chemin_fichier = Some(chemin.to_path_buf());
        Ok(profil)
    }

    /// Enregistre le profil dans un fichier TOML.
    pub fn sauver(&self, chemin: &Path) -> Result<()> {
        let texte = toml::to_string_pretty(self)?;
        fs::write(chemin, texte).map_err(|e| Erreur::io(chemin, e))
    }

    /// Nom de profil utilisable dans un nom de fichier.
    pub fn nom_fichier(&self) -> String {
        let nom: String = self
            .nom
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if nom.is_empty() {
            "profil".to_string()
        } else {
            nom
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valeurs_par_defaut_a_la_lecture() {
        let toml = "nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"miroir\"\n";
        let p: Profil = toml::from_str(toml).unwrap();
        assert_eq!(p.tolerance_s, 2);
        assert!(p.tolerance_heure);
        assert_eq!(p.garde_suppression_pct, 100);
        assert_eq!(p.exclusions.len(), 3);
        assert_eq!(p.mode, Mode::Miroir);
        assert!(p.dossier_etat.is_none());
    }

    #[test]
    fn aller_retour_toml() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("p.toml");
        let mut p = Profil::nouveau("essai", "g", "d", Mode::Synchro);
        p.dossier_etat = Some(PathBuf::from("etat"));
        p.sauver(&f).unwrap();
        let mut relu = Profil::charger(&f).unwrap();
        assert_eq!(relu.chemin_fichier.as_deref(), Some(f.as_path()));
        relu.chemin_fichier = None;
        assert_eq!(relu, p);
    }

    #[test]
    fn nom_de_fichier_assaini() {
        let p = Profil::nouveau("a/b c", "g", "d", Mode::Sauvegarde);
        assert_eq!(p.nom_fichier(), "a_b_c");
    }
}
