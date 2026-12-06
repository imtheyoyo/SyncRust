//! Liens symboliques, jonctions et liens physiques.
//!
//! Lot 0 : signatures figées. [`supprimer_lien`] est COMPLET (il sert au
//! serveur MCP et au miroir) ; le reste est en BOUCHON, écrit par le lot A.
//!
//! Invariants (plan v0.3 §3.1) :
//! - on n'écrit et ne supprime jamais À TRAVERS un lien (règle v0.2 maintenue) ;
//! - en `copier_lien`, remplacer ou supprimer un lien n'agit que sur LE LIEN :
//!   `remove_file` pour un lien de fichier, `remove_dir` pour un lien de dossier
//!   ou une jonction, jamais `remove_dir_all`, jamais la cible ;
//! - `suivre` : anti-récursion obligatoire (chemins canoniques), garde de
//!   profondeur de 64 liens suivis ;
//! - les liens ne sont jamais mis en version ;
//! - un lien physique n'est créé que vers un fichier de la destination, via un
//!   temporaire puis un renommage.

use crate::journal::Journal;
use crate::profil::Versions;
use crate::scan::{Lien, NatureLien};
use std::io;
use std::path::Path;

/// Recrée à `dst` le lien de `src` (`src` est le chemin de LECTURE, éventuellement
/// dans un instantané). `racines` = racines VIVANTES source et destination :
/// avec `corriger`, une cible absolue située sous la racine source est réécrite
/// sous la racine destination. Le dossier parent de `dst` a déjà été contrôlé
/// (aucun lien traversé) ; un lien ou un élément existant à `dst` est remplacé
/// selon les règles du plan. Renvoie la nature du lien créé. Bouchon : toujours
/// en erreur.
pub fn copier_lien(
    src: &Path,
    dst: &Path,
    racines: (&Path, &Path),
    corriger: bool,
) -> Result<NatureLien, String> {
    let _ = (src, dst, racines, corriger);
    Err("copie de liens non disponible dans cette version".to_string())
}

/// Supprime LE LIEN `chemin` sans jamais toucher à sa cible. Refuse (erreur
/// `InvalidInput`) tout élément qui n'est pas un lien symbolique ou une
/// jonction. Complet dès le lot 0.
pub fn supprimer_lien(chemin: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(chemin)?;
    if !meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "l'élément n'est pas un lien",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        // Un lien (ou une jonction) de dossier se supprime comme un dossier
        // vide : `remove_dir` ne suit pas le lien.
        if meta.file_type().is_symlink_dir() {
            return std::fs::remove_dir(chemin);
        }
    }
    std::fs::remove_file(chemin)
}

/// Réécrit une cible ABSOLUE située sous `racine_src` pour qu'elle pointe sous
/// `racine_dst` (fonction pure). `None` : aucune correction (cible relative,
/// ou hors de `racine_src`). Bouchon : toujours `None`.
pub fn corriger_cible(cible: &str, racine_src: &str, racine_dst: &str) -> Option<String> {
    let _ = (cible, racine_src, racine_dst);
    None
}

/// Décision de suivi d'un lien en mode `suivre`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionSuivi {
    Suivre,
    /// Ignoré, avec la raison (devient un avertissement).
    Ignorer(String),
}

/// Décide s'il faut suivre un lien (fonction pure, chemins canoniques) :
/// `cible` est la cible, `racine` la racine scannée, `suivis` les cibles déjà
/// suivies, `ancetres` les chemins physiques de l'élément courant, `marqueur`
/// vrai si la cible contient le marqueur `syncrust.scan`. Bouchon : ignore.
pub fn decider_suivi(
    cible: &str,
    racine: &str,
    suivis: &[String],
    ancetres: &[String],
    marqueur: bool,
) -> DecisionSuivi {
    let _ = (cible, racine, suivis, ancetres, marqueur);
    DecisionSuivi::Ignorer("suivi de liens non disponible dans cette version".to_string())
}

/// Analyse un tampon de point d'analyse (`REPARSE_DATA_BUFFER`) : lien
/// symbolique ou point de montage (jonction). Fonction pure. Bouchon : `None`.
pub fn analyser_reparse(tampon: &[u8]) -> Option<Lien> {
    let _ = tampon;
    None
}

/// Construit le tampon `REPARSE_DATA_BUFFER` d'une jonction vers `cible`
/// (fonction pure). Bouchon : tampon vide.
pub fn tampon_jonction(cible: &str) -> Vec<u8> {
    let _ = cible;
    Vec::new()
}

/// Bilan de [`creer_liens_physiques`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResultatLiensPhysiques {
    /// Liens physiques créés (ou à créer, en simulation).
    pub crees: usize,
    pub erreurs: Vec<String>,
    pub avertissements: Vec<String>,
}

/// Accroche d'exécution des liens physiques, appelée UNE fois après les
/// copies avec `Plan::groupes_liens_physiques` (chemins relatifs sous
/// `racine_dst`). Lot A : pour chaque membre sauf le premier (référence),
/// créer `<nom>.syncrust.tmp` par `fs::hard_link` vers la référence, créer la
/// version de l'ancien fichier selon `versions` si besoin, puis renommer.
/// En simulation, ne rien écrire. Bouchon : avertit si des groupes existent.
pub fn creer_liens_physiques(
    groupes: &[Vec<String>],
    racine_dst: &Path,
    versions: &Versions,
    simulation: bool,
    journal: &mut Journal,
) -> ResultatLiensPhysiques {
    let _ = (racine_dst, versions, simulation, journal);
    let mut r = ResultatLiensPhysiques::default();
    if !groupes.is_empty() {
        r.avertissements.push(
            "liens physiques : non disponible dans cette version, fichiers copiés séparément"
                .to_string(),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn supprimer_lien_supprime_le_lien_seul() {
        let d = tempfile::tempdir().unwrap();
        let cible = d.path().join("cible");
        std::fs::create_dir(&cible).unwrap();
        std::fs::write(cible.join("f.txt"), b"x").unwrap();
        let lien = d.path().join("lien");
        std::os::unix::fs::symlink(&cible, &lien).unwrap();
        supprimer_lien(&lien).unwrap();
        assert!(std::fs::symlink_metadata(&lien).is_err());
        assert!(cible.join("f.txt").exists());
        // Lien de fichier.
        let lf = d.path().join("lf");
        std::os::unix::fs::symlink(cible.join("f.txt"), &lf).unwrap();
        supprimer_lien(&lf).unwrap();
        assert!(cible.join("f.txt").exists());
    }

    #[test]
    fn supprimer_lien_refuse_un_element_ordinaire() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f.txt");
        std::fs::write(&f, b"x").unwrap();
        let e = supprimer_lien(&f).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(f.exists());
        let sous = d.path().join("sous");
        std::fs::create_dir(&sous).unwrap();
        assert!(supprimer_lien(&sous).is_err());
        assert!(sous.exists());
        assert!(supprimer_lien(&d.path().join("absent")).is_err());
    }

    #[test]
    fn bouchons_sans_effet() {
        assert!(corriger_cible("C:\\a", "C:\\", "D:\\").is_none());
        assert!(analyser_reparse(&[0; 8]).is_none());
        assert!(tampon_jonction("C:\\a").is_empty());
        let mut j = Journal::new();
        let r = creer_liens_physiques(&[], Path::new("d"), &Versions::default(), false, &mut j);
        assert_eq!(r, ResultatLiensPhysiques::default());
    }
}
