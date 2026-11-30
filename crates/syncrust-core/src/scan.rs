//! Parcours d'un dossier : fichiers et sous-dossiers avec taille et date.

use crate::erreur::{Erreur, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Un élément (fichier ou dossier) trouvé lors du scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entree {
    /// Chemin relatif avec séparateur `/`, casse d'origine.
    pub chemin_relatif: String,
    pub est_dossier: bool,
    /// Taille en octets (0 pour un dossier).
    pub taille: u64,
    /// Date de modification en secondes depuis l'époque Unix.
    pub mtime: i64,
}

/// Clé de correspondance (insensible à la casse) d'un chemin relatif.
pub fn cle(chemin_relatif: &str) -> String {
    chemin_relatif.to_lowercase()
}

/// Construit l'ensemble des motifs d'exclusion (insensibles à la casse).
pub fn construire_exclusions(motifs: &[String]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for m in motifs {
        b.add(GlobBuilder::new(m).case_insensitive(true).build()?);
    }
    Ok(b.build()?)
}

/// Scanne `racine` et renvoie les éléments indexés par chemin relatif en minuscules.
/// Une racine inexistante donne un résultat vide. Les liens symboliques sont ignorés.
pub fn scanner(racine: &Path, exclusions: &[String]) -> Result<BTreeMap<String, Entree>> {
    let ensemble = construire_exclusions(exclusions)?;
    let mut resultat = BTreeMap::new();
    if racine.is_dir() {
        parcourir(racine, "", &ensemble, &mut resultat)?;
    }
    Ok(resultat)
}

fn parcourir(
    dossier: &Path,
    prefixe: &str,
    exclusions: &GlobSet,
    resultat: &mut BTreeMap<String, Entree>,
) -> Result<()> {
    let lecture = fs::read_dir(dossier).map_err(|e| Erreur::io(dossier, e))?;
    for element in lecture {
        let element = element.map_err(|e| Erreur::io(dossier, e))?;
        let nom = element.file_name().to_string_lossy().into_owned();
        let relatif = if prefixe.is_empty() {
            nom.clone()
        } else {
            format!("{prefixe}/{nom}")
        };
        if exclusions.is_match(&nom) || exclusions.is_match(&relatif) {
            continue;
        }
        let meta = element
            .metadata()
            .map_err(|e| Erreur::io(&element.path(), e))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let mtime = mtime_secondes(&meta);
        let est_dossier = meta.is_dir();
        resultat.insert(
            cle(&relatif),
            Entree {
                chemin_relatif: relatif.clone(),
                est_dossier,
                taille: if est_dossier { 0 } else { meta.len() },
                mtime,
            },
        );
        if est_dossier {
            parcourir(&element.path(), &relatif, exclusions, resultat)?;
        }
    }
    Ok(())
}

/// Reconstitue le chemin disque d'un chemin relatif normalisé.
pub fn joindre(racine: &Path, relatif: &str) -> std::path::PathBuf {
    let mut p = racine.to_path_buf();
    for morceau in relatif.split('/').filter(|m| !m.is_empty()) {
        p.push(morceau);
    }
    p
}

/// Date de modification en secondes Unix (négative avant 1970).
fn mtime_secondes(meta: &std::fs::Metadata) -> i64 {
    use std::time::UNIX_EPOCH;
    match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_fichiers_dossiers_et_exclusions() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Sous/Plus")).unwrap();
        fs::write(d.path().join("Sous/Plus/Fichier.TXT"), b"abc").unwrap();
        fs::write(d.path().join("base.db-wal"), b"x").unwrap();
        fs::write(d.path().join("a.SBSECOR"), b"x").unwrap();
        let r = scanner(
            d.path(),
            &["*.db-shm".into(), "*.db-wal".into(), "*.sbsecor".into()],
        )
        .unwrap();
        let cles: Vec<_> = r.keys().cloned().collect();
        assert_eq!(cles, vec!["sous", "sous/plus", "sous/plus/fichier.txt"]);
        let f = &r["sous/plus/fichier.txt"];
        assert_eq!(f.chemin_relatif, "Sous/Plus/Fichier.TXT");
        assert_eq!(f.taille, 3);
        assert!(!f.est_dossier);
        assert!(r["sous"].est_dossier);
    }

    #[test]
    fn racine_inexistante_donne_vide() {
        let d = tempfile::tempdir().unwrap();
        assert!(scanner(&d.path().join("absent"), &[]).unwrap().is_empty());
    }

    #[test]
    fn dossier_exclu_non_parcouru() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("tmp")).unwrap();
        fs::write(d.path().join("tmp/x.txt"), b"x").unwrap();
        let r = scanner(d.path(), &["tmp".into()]).unwrap();
        assert!(r.is_empty());
    }
}
