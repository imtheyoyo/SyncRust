//! Versionnage : avant de remplacer ou supprimer un fichier d'un côté
//! versionné, il est déplacé (renommage, même volume) dans un dossier `$SRV$`.
//!
//! Nom d'une version : `<nom> [AAAA-MM-JJ HHhMMmSSs].<ext>` (heure locale de
//! création de la version) ; en cas de collision, ` (2)`, ` (3)`… est ajouté
//! après l'horodatage. L'horodatage du nom sert à la purge.

use crate::erreur::{Erreur, Result};
use crate::profil::{EmplacementVersions, QuandVersionner, Versions};
use crate::scan::joindre;
use chrono::{Duration, Local, NaiveDateTime};
use std::fs;
use std::path::{Path, PathBuf};

/// Nom du dossier de versions.
pub const NOM_DOSSIER_VERSIONS: &str = "$SRV$";

/// Format de l'horodatage dans le nom d'une version.
const FORMAT_HORODATAGE: &str = "%Y-%m-%d %Hh%Mm%Ss";

/// Instant présent en heure locale (valeur à passer comme « maintenant »).
pub fn maintenant_local() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Vrai si le nom (d'un élément d'un dossier) est un dossier de versions.
pub fn est_dossier_versions(nom: &str) -> bool {
    nom.eq_ignore_ascii_case(NOM_DOSSIER_VERSIONS)
}

/// Indique si une opération doit conserver une version du fichier.
///
/// `cote_versionne` : le côté concerné est-il versionné (`versions.gauche` ou
/// `versions.droite`) ; `remplacement` : vrai pour un remplacement, faux pour
/// une suppression ; `chemin_relatif` : chemin du fichier (séparateur `/`).
pub fn doit_versionner(
    cfg: &Versions,
    cote_versionne: bool,
    remplacement: bool,
    chemin_relatif: &str,
) -> bool {
    if !cote_versionne {
        return false;
    }
    let quand_ok = match cfg.quand {
        QuandVersionner::RemplaceEtSupprime => true,
        QuandVersionner::Remplace => remplacement,
        QuandVersionner::Supprime => !remplacement,
    };
    quand_ok && !est_exclu(&cfg.exclusions, chemin_relatif)
}

/// Dossier de versions d'un fichier.
///
/// `par_dossier` : `<dossier du fichier>/$SRV$` ; `racine` :
/// `<racine>/$SRV$/<dossier relatif du fichier>`.
pub fn dossier_versions(racine: &Path, chemin_relatif: &str, cfg: &Versions) -> PathBuf {
    let parent_relatif = match chemin_relatif.rfind('/') {
        Some(i) => &chemin_relatif[..i],
        None => "",
    };
    match cfg.emplacement {
        EmplacementVersions::ParDossier => {
            joindre(racine, parent_relatif).join(NOM_DOSSIER_VERSIONS)
        }
        EmplacementVersions::Racine => {
            let base = racine.join(NOM_DOSSIER_VERSIONS);
            if parent_relatif.is_empty() {
                base
            } else {
                joindre(&base, parent_relatif)
            }
        }
    }
}

/// Sépare un nom de fichier en (radical, extension avec le point ou vide).
fn separer_nom(nom: &str) -> (&str, &str) {
    match nom.rfind('.') {
        Some(i) if i > 0 => (&nom[..i], &nom[i..]),
        _ => (nom, ""),
    }
}

fn nom_fichier(chemin_relatif: &str) -> &str {
    chemin_relatif.rsplit('/').next().unwrap_or(chemin_relatif)
}

/// Déplace `<racine>/<chemin_relatif>` dans son dossier de versions et renvoie
/// le chemin de la version. Le fichier n'est jamais copié ni supprimé : un
/// simple renommage. En cas d'échec, le fichier reste à sa place.
pub fn creer_version(
    racine: &Path,
    chemin_relatif: &str,
    cfg: &Versions,
    maintenant: NaiveDateTime,
) -> Result<PathBuf> {
    creer_version_avec_detail(racine, chemin_relatif, cfg, maintenant).map(|(chemin, _)| chemin)
}

/// Comme [`creer_version`] ; renvoie aussi, si le dossier de versions vient
/// d'être créé et n'a pas pu être caché (Windows), un message de détail à
/// porter au journal (l'échec n'empêche pas la mise en version).
pub fn creer_version_avec_detail(
    racine: &Path,
    chemin_relatif: &str,
    cfg: &Versions,
    maintenant: NaiveDateTime,
) -> Result<(PathBuf, Option<String>)> {
    let source = joindre(racine, chemin_relatif);
    let dossier = dossier_versions(racine, chemin_relatif, cfg);
    fs::create_dir_all(&dossier).map_err(|e| Erreur::io(&dossier, e))?;
    // Masquage idempotent, à chaque création de version : couvre aussi un `$SRV$`
    // déjà existant. Avec `emplacement = racine`, le dossier `<racine>/$SRV$`
    // lui-même est caché, pas seulement ses sous-dossiers.
    let mut a_masquer = vec![dossier.clone()];
    if cfg.emplacement == EmplacementVersions::Racine {
        let base = racine.join(NOM_DOSSIER_VERSIONS);
        if base != dossier {
            a_masquer.push(base);
        }
    }
    let detail = a_masquer.iter().find_map(|d| {
        masquer_dossier(d)
            .err()
            .map(|e| format!("Dossier de versions non caché ({}) : {e}", d.display()))
    });
    let (radical, ext) = separer_nom(nom_fichier(chemin_relatif));
    let horodatage = maintenant.format(FORMAT_HORODATAGE).to_string();
    let mut n = 1u32;
    loop {
        let suffixe = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let cible = dossier.join(format!("{radical} [{horodatage}]{suffixe}{ext}"));
        if fs::symlink_metadata(&cible).is_err() {
            fs::rename(&source, &cible).map_err(|e| Erreur::io(&source, e))?;
            return Ok((cible, detail));
        }
        n += 1;
    }
}

/// Une version existante d'un fichier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionExistante {
    pub chemin: PathBuf,
    pub date: NaiveDateTime,
}

/// Liste les versions d'un fichier, de la plus récente à la plus ancienne.
pub fn lister_versions(
    racine: &Path,
    chemin_relatif: &str,
    cfg: &Versions,
) -> Result<Vec<VersionExistante>> {
    let dossier = dossier_versions(racine, chemin_relatif, cfg);
    let Ok(lecture) = fs::read_dir(&dossier) else {
        return Ok(Vec::new());
    };
    let (radical, ext) = separer_nom(nom_fichier(chemin_relatif));
    let mut versions = Vec::new();
    for element in lecture {
        let element = element.map_err(|e| Erreur::io(&dossier, e))?;
        let nom = element.file_name().to_string_lossy().into_owned();
        if let Some((date, n)) = lire_horodatage(&nom, radical, ext) {
            versions.push((
                n,
                VersionExistante {
                    chemin: element.path(),
                    date,
                },
            ));
        }
    }
    // Plus récente d'abord ; à date égale, le plus grand suffixe numérique
    // (` (10)` après ` (9)`, pas de suffixe = 1) est le plus récent.
    versions.sort_by(|a, b| {
        b.1.date
            .cmp(&a.1.date)
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| b.1.chemin.cmp(&a.1.chemin))
    });
    Ok(versions.into_iter().map(|(_, v)| v).collect())
}

/// Extrait l'horodatage et le numéro (suffixe ` (n)`, 1 sans suffixe) d'un nom
/// de version de `radical` + `ext`.
fn lire_horodatage(nom: &str, radical: &str, ext: &str) -> Option<(NaiveDateTime, u32)> {
    let nom_min = nom.to_lowercase();
    let debut = format!("{} [", radical.to_lowercase());
    let reste = nom_min.strip_prefix(&debut)?;
    let reste = reste.strip_suffix(&ext.to_lowercase())?;
    // `reste` = « AAAA-MM-JJ HHhMMmSSs] » éventuellement suivi de « (n) ».
    let (horodatage, fin) = reste.split_once(']')?;
    let numero = if fin.is_empty() {
        1
    } else {
        let n = fin.strip_prefix(" (").and_then(|f| f.strip_suffix(')'))?;
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        // Un nombre trop grand pour un u32 passe pour le plus récent.
        n.parse::<u32>().unwrap_or(u32::MAX)
    };
    let date = NaiveDateTime::parse_from_str(horodatage, FORMAT_HORODATAGE).ok()?;
    Some((date, numero))
}

/// Purge les versions d'un fichier : d'abord ne garde que les `max_versions`
/// plus récentes (0 = illimité), puis supprime celles de plus de `max_jours`
/// jours (0 = illimité, âge calculé depuis l'horodatage du nom). Renvoie le
/// nombre de versions supprimées.
pub fn purger(
    racine: &Path,
    chemin_relatif: &str,
    cfg: &Versions,
    maintenant: NaiveDateTime,
) -> Result<usize> {
    let versions = lister_versions(racine, chemin_relatif, cfg)?;
    let mut supprimees = 0;
    let limite = if cfg.max_jours == 0 {
        None
    } else {
        maintenant.checked_sub_signed(Duration::days(i64::from(cfg.max_jours)))
    };
    for (rang, v) in versions.iter().enumerate() {
        let trop_nombreuse = cfg.max_versions > 0 && rang >= cfg.max_versions as usize;
        let trop_ancienne = limite.is_some_and(|l| v.date < l);
        if trop_nombreuse || trop_ancienne {
            fs::remove_file(&v.chemin).map_err(|e| Erreur::io(&v.chemin, e))?;
            supprimees += 1;
        }
    }
    Ok(supprimees)
}

/// Rend le dossier de versions caché (attribut `FILE_ATTRIBUTE_HIDDEN`) sous
/// Windows ; sans effet ailleurs.
#[cfg(windows)]
fn masquer_dossier(dossier: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, INVALID_FILE_ATTRIBUTES,
    };
    let chemin: Vec<u16> = dossier
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `chemin` est une chaîne UTF-16 terminée par 0, vivante pendant
    // toute la durée des deux appels ; les fonctions ne la conservent pas et
    // ne reçoivent aucun autre pointeur.
    unsafe {
        let attributs = GetFileAttributesW(chemin.as_ptr());
        if attributs == INVALID_FILE_ATTRIBUTES {
            return Err(std::io::Error::last_os_error());
        }
        if SetFileAttributesW(chemin.as_ptr(), attributs | FILE_ATTRIBUTE_HIDDEN) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn masquer_dossier(_dossier: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Fichier exclu du versionnage : motifs DOS de `versions.exclusions`
/// (même moteur que les filtres du profil ; un motif invalide n'exclut rien).
fn est_exclu(exclusions: &[String], chemin_relatif: &str) -> bool {
    if exclusions.is_empty() {
        return false;
    }
    match crate::filtre::Filtre::nouveau(crate::profil::TypeFiltre::Dos, &[], exclusions) {
        Ok(f) => !f.retenir(chemin_relatif, false),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn date(a: i32, m: u32, j: u32, h: u32, mi: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(a, m, j)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
    }

    #[test]
    fn motifs_dos() {
        let ex = |m: &str, c: &str| est_exclu(&[m.to_string()], c);
        assert!(ex("*.tmp", "a/b.TMP"));
        assert!(ex("\\Sous\\*", "sous/f.txt"));
        assert!(ex("*\\cache\\*", "x/Cache/y.bin"));
        assert!(ex("\\a?.txt", "ab.txt"));
        assert!(!ex("\\a?.txt", "abc.txt"));
        assert!(!ex("*.tmp", "a/b.txt"));
        assert!(ex("*.log/*.tmp", "z.tmp"));
        assert!(!est_exclu(&[], "a.txt"));
    }

    #[test]
    fn noms_de_versions() {
        let t = date(2026, 3, 4, 5, 6, 7);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        let cfg = Versions::default();
        let v = creer_version(dir.path(), "a.txt", &cfg, t).unwrap();
        assert_eq!(
            v,
            dir.path()
                .join("$SRV$")
                .join("a [2026-03-04 05h06m07s].txt")
        );
        fs::write(dir.path().join("a.txt"), "y").unwrap();
        let v2 = creer_version(dir.path(), "a.txt", &cfg, t).unwrap();
        assert!(v2.ends_with("a [2026-03-04 05h06m07s] (2).txt"));
        fs::write(dir.path().join("sans_ext"), "z").unwrap();
        let v3 = creer_version(dir.path(), "sans_ext", &cfg, t).unwrap();
        assert!(v3.ends_with("sans_ext [2026-03-04 05h06m07s]"));
    }

    #[test]
    fn horodatage_relu() {
        let d = lire_horodatage("a [2026-03-04 05h06m07s] (12).txt", "a", ".txt");
        assert_eq!(d, Some((date(2026, 3, 4, 5, 6, 7), 12)));
        assert_eq!(
            lire_horodatage("a [2026-03-04 05h06m07s].txt", "a", ".txt"),
            Some((date(2026, 3, 4, 5, 6, 7), 1))
        );
        assert_eq!(
            lire_horodatage("a [2026-03-04 05h06m07s].txt", "a", ""),
            None
        );
        assert_eq!(
            lire_horodatage("b [2026-03-04 05h06m07s].txt", "a", ".txt"),
            None
        );
        assert_eq!(lire_horodatage("a [pas une date].txt", "a", ".txt"), None);
    }

    /// Crée un fichier-version vide `<nom>` dans le dossier de versions de `a.txt`.
    fn poser_version(racine: &Path, nom: &str) {
        let dossier = racine.join(NOM_DOSSIER_VERSIONS);
        fs::create_dir_all(&dossier).unwrap();
        fs::write(dossier.join(nom), nom).unwrap();
    }

    fn noms_restants(racine: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(racine.join(NOM_DOSSIER_VERSIONS))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn purge_garde_la_plus_recente_a_date_egale() {
        let dir = tempfile::tempdir().unwrap();
        let t = date(2026, 3, 4, 5, 6, 7);
        poser_version(dir.path(), "a [2026-03-04 05h06m07s].txt");
        poser_version(dir.path(), "a [2026-03-04 05h06m07s] (2).txt");
        let cfg = Versions {
            max_versions: 1,
            ..Versions::default()
        };
        assert_eq!(purger(dir.path(), "a.txt", &cfg, t).unwrap(), 1);
        assert_eq!(
            noms_restants(dir.path()),
            vec!["a [2026-03-04 05h06m07s] (2).txt"]
        );
    }

    #[test]
    fn purge_numero_10_apres_numero_9() {
        let dir = tempfile::tempdir().unwrap();
        let t = date(2026, 3, 4, 5, 6, 7);
        for n in ["", " (2)", " (9)", " (10)"] {
            poser_version(dir.path(), &format!("a [2026-03-04 05h06m07s]{n}.txt"));
        }
        let cfg = Versions {
            max_versions: 2,
            ..Versions::default()
        };
        let liste = lister_versions(dir.path(), "a.txt", &cfg).unwrap();
        let ordre: Vec<String> = liste
            .iter()
            .map(|v| v.chemin.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            ordre,
            vec![
                "a [2026-03-04 05h06m07s] (10).txt",
                "a [2026-03-04 05h06m07s] (9).txt",
                "a [2026-03-04 05h06m07s] (2).txt",
                "a [2026-03-04 05h06m07s].txt",
            ]
        );
        assert_eq!(purger(dir.path(), "a.txt", &cfg, t).unwrap(), 2);
        assert_eq!(
            noms_restants(dir.path()),
            vec![
                "a [2026-03-04 05h06m07s] (10).txt",
                "a [2026-03-04 05h06m07s] (9).txt"
            ]
        );
    }

    /// Avec `emplacement = racine`, le dossier `<racine>/$SRV$` lui-même est
    /// caché (Windows), y compris s'il existait déjà.
    #[cfg(windows)]
    #[test]
    fn emplacement_racine_cache_aussi_le_dossier_srv_de_la_racine() {
        use crate::profil::EmplacementVersions;
        use std::os::windows::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sous")).unwrap();
        fs::write(dir.path().join("sous").join("f.txt"), "x").unwrap();
        // `$SRV$` préexistant, non caché.
        fs::create_dir_all(dir.path().join(NOM_DOSSIER_VERSIONS)).unwrap();
        let cfg = Versions {
            emplacement: EmplacementVersions::Racine,
            ..Versions::default()
        };
        creer_version(dir.path(), "sous/f.txt", &cfg, date(2026, 3, 4, 5, 6, 7)).unwrap();
        for d in [
            dir.path().join(NOM_DOSSIER_VERSIONS),
            dir.path().join(NOM_DOSSIER_VERSIONS).join("sous"),
        ] {
            let attributs = fs::metadata(&d).unwrap().file_attributes();
            assert!(attributs & 0x2 != 0, "{} n'est pas caché", d.display());
        }
    }
}
