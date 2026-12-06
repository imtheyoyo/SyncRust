//! Compression et chiffrement de la destination (ZIP).
//!
//! Lot 0 : signatures figées en BOUCHON. Le lot D ajoute les sous-modules
//! (`par_fichier`, `unique`, `horodatage`) et les implémentations de
//! [`Emplacement`].

use crate::emplacement::Emplacement;
use crate::erreur::{Erreur, Result};
use crate::profil::{ModeCompression, Profil};
use crate::secrets::Coffre;
use std::path::Path;

/// Entrée d'une archive (lecture du répertoire central).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntreeArchive {
    /// Nom tel qu'il est stocké dans l'archive.
    pub nom: String,
    pub est_dossier: bool,
    pub taille: u64,
    pub taille_compressee: u64,
    /// Date de modification, en secondes Unix.
    pub mtime: i64,
    pub chiffree: bool,
}

/// Ouvre la destination décrite par `p.compression` (profil développé).
/// `Ok(None)` sans compression. Bouchon : toute compression est refusée.
pub fn ouvrir_destination(
    p: &Profil,
    coffre: Option<&Coffre>,
) -> Result<Option<Box<dyn Emplacement>>> {
    let _ = coffre;
    match p.compression.mode {
        ModeCompression::Aucune => Ok(None),
        _ => Err(Erreur::Archive(
            "la compression n'est pas encore disponible dans cette version".into(),
        )),
    }
}

/// Liste les entrées d'une archive ; `verifier` relit et déchiffre chaque
/// entrée avec le mot de passe `mdp` ou, à défaut, celui du coffre. Bouchon.
pub fn lister_archive(
    chemin: &Path,
    coffre: Option<&Coffre>,
    mdp: Option<&str>,
    verifier: bool,
) -> Result<Vec<EntreeArchive>> {
    let _ = (chemin, coffre, mdp, verifier);
    Err(Erreur::Archive(
        "la lecture d'archives n'est pas encore disponible dans cette version".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    #[test]
    fn sans_compression_pas_de_destination() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        assert!(ouvrir_destination(&p, None).unwrap().is_none());
    }

    #[test]
    fn compression_refusee_par_le_bouchon() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.compression.mode = ModeCompression::Unique;
        assert!(matches!(
            ouvrir_destination(&p, None),
            Err(Erreur::Archive(_))
        ));
    }
}
