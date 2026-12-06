//! Instantanés VSS (Volume Shadow Copy).
//!
//! Lot 0 : types et signatures figés, [`chemin_dans_instantane`] complet ;
//! [`Instantanes`] est un BOUCHON (aucun instantané n'est jamais créé). Le lot B
//! écrit le code réel (`IVssBackupComponents` sur un thread COM dédié).
//!
//! Invariants (plan v0.3 §3.1) :
//! - contexte NON persistant, sans writers, libéré automatiquement par Windows
//!   (`VSS_CTX_FILE_SHARE_BACKUP`, `VSS_BT_COPY`) : jamais d'instantané orphelin ;
//! - aucun instantané en simulation ni pour `plan` ;
//! - on lit dans un instantané, on n'y écrit jamais ;
//! - libération juste après l'exécution, avant le programme « après » ;
//! - chemin réseau ou volume non pris en charge : un avertissement, puis on
//!   continue sans VSS.

use crate::journal::Journal;
use crate::profil::{ModeVss, Profil};
use crate::session::OptionsLancement;
use std::path::{Path, PathBuf};

/// Instantanés créés pour une exécution (libérés à la destruction).
#[derive(Debug, Default)]
pub struct Instantanes {
    /// Correspondance volume vivant → racine de l'instantané (lot B : remplie
    /// par la création ; vide pour [`Instantanes::aucun`]).
    racines: Vec<(PathBuf, PathBuf)>,
}

impl Instantanes {
    /// Aucun instantané : toute lecture est directe.
    pub fn aucun() -> Self {
        Instantanes::default()
    }

    /// Crée les instantanés demandés par `p.verrous.vss` (mode `toujours`
    /// seulement ; jamais en simulation). Bouchon : n'en crée aucun et le dit
    /// au journal.
    pub fn preparer(p: &Profil, simulation: bool, o: &OptionsLancement, j: &mut Journal) -> Self {
        let _ = o;
        if p.verrous.vss != ModeVss::Non {
            if simulation {
                j.info("Simulation : aucun instantané VSS n'est créé");
            } else {
                j.avertissement(
                    "VSS : non disponible dans cette version, lecture directe des fichiers",
                );
            }
        }
        Instantanes::aucun()
    }

    /// Chemin de lecture équivalent à `racine` : celui de l'instantané qui
    /// couvre son volume, sinon `racine` elle-même.
    pub fn racine_lecture(&self, racine: &Path) -> PathBuf {
        for (volume, instantane) in &self.racines {
            if let Ok(reste) = racine.strip_prefix(volume) {
                return instantane.join(reste);
            }
        }
        racine.to_path_buf()
    }

    /// Mode `si_verrouille` : chemin dans un instantané du fichier vivant
    /// `chemin_vivant`, créé à la demande. Bouchon : toujours en erreur.
    pub fn couvrir(&self, chemin_vivant: &Path) -> Result<PathBuf, String> {
        let _ = chemin_vivant;
        Err("VSS non disponible dans cette version".to_string())
    }
}

/// Chemin de `chemin` (absolu, sur le volume monté en `point_montage`) dans
/// l'instantané d'objet périphérique `peripherique` (fonction pure) :
/// `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1`, `C:\` et `C:\a\b.txt`
/// donnent `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1\a\b.txt`. `None` si
/// `chemin` n'est pas sous `point_montage` (comparaison sans casse, par
/// composants entiers).
pub fn chemin_dans_instantane(
    peripherique: &str,
    point_montage: &str,
    chemin: &str,
) -> Option<String> {
    let mont = point_montage.trim_end_matches(['\\', '/']);
    let tete: String = chemin.chars().take(mont.chars().count()).collect();
    if tete.to_lowercase() != mont.to_lowercase() {
        return None;
    }
    let reste = &chemin[tete.len()..];
    // Frontière de composant : rien, ou un séparateur.
    if !reste.is_empty() && !reste.starts_with(['\\', '/']) {
        return None;
    }
    let reste = reste.trim_start_matches(['\\', '/']);
    let base = peripherique.trim_end_matches(['\\', '/']);
    Some(if reste.is_empty() {
        format!("{base}\\")
    } else {
        format!("{base}\\{}", reste.replace('/', "\\"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: &str = "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1";

    #[test]
    fn chemin_sous_le_point_de_montage() {
        assert_eq!(
            chemin_dans_instantane(DEV, "C:\\", "C:\\a\\b.txt").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\a\\b.txt")
        );
        assert_eq!(
            chemin_dans_instantane(&format!("{DEV}\\"), "c:", "C:/a/b").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\a\\b")
        );
        assert_eq!(
            chemin_dans_instantane(DEV, "C:\\", "C:\\").as_deref(),
            Some("\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy1\\")
        );
    }

    #[test]
    fn chemin_hors_du_point_de_montage() {
        assert_eq!(chemin_dans_instantane(DEV, "C:\\", "D:\\a"), None);
        assert_eq!(chemin_dans_instantane(DEV, "C:\\Mnt", "C:\\Mnt2\\a"), None);
        assert_eq!(chemin_dans_instantane(DEV, "C:\\Mnt\\x", "C:\\Mnt"), None);
    }

    #[test]
    fn bouchon_sans_instantane() {
        let i = Instantanes::aucun();
        assert_eq!(i.racine_lecture(Path::new("/a/b")), PathBuf::from("/a/b"));
        assert!(i.couvrir(Path::new("/a/b")).is_err());
    }

    #[test]
    fn racine_lecture_remplace_le_volume() {
        let i = Instantanes {
            racines: vec![(PathBuf::from("/vol"), PathBuf::from("/snap"))],
        };
        assert_eq!(
            i.racine_lecture(Path::new("/vol/d/x")),
            PathBuf::from("/snap/d/x")
        );
        assert_eq!(
            i.racine_lecture(Path::new("/autre/x")),
            PathBuf::from("/autre/x")
        );
    }
}
