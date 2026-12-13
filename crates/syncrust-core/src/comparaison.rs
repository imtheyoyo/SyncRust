//! Comparaison de deux éléments par taille et date ; le contenu n'est haché
//! que sur demande (`methode_lente`).

use crate::profil::Profil;
use crate::scan::Entree;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Tolérance sur les dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tolerance {
    /// Écart accepté en secondes.
    pub secondes: i64,
    /// Accepte aussi un écart d'une heure (3600 s) ± tolérance.
    pub heure: bool,
}

impl Tolerance {
    pub fn depuis_profil(profil: &Profil) -> Self {
        Tolerance {
            secondes: profil.tolerance_s,
            heure: profil.tolerance_heure,
        }
    }

    /// Deux dates sont-elles égales selon la tolérance ?
    pub fn dates_egales(&self, a: i64, b: i64) -> bool {
        let ecart = (a - b).abs();
        ecart <= self.secondes || (self.heure && (ecart - 3600).abs() <= self.secondes)
    }
}

impl Default for Tolerance {
    fn default() -> Self {
        Tolerance {
            secondes: 2,
            heure: true,
        }
    }
}

/// Résultat de la comparaison de deux fichiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EtatComparaison {
    Identique,
    GaucheRecent,
    DroiteRecent,
    /// Dates égales (selon la tolérance) mais tailles différentes : conflit.
    TailleDiffMemeDate,
    /// v0.4 : l'une des dates n'est pas fiable (`Entree::date_approx`) et les
    /// tailles diffèrent : on ne peut pas dire quel côté est le plus récent.
    DateNonFiable,
}

/// Compare deux fichiers.
///
/// v0.4, `docs/PLAN_v0.4.md` §4.4 : si l'une des deux dates n'est pas fiable
/// (`Entree::date_approx`), les dates ne sont PAS comparées. Tailles égales :
/// [`EtatComparaison::Identique`] (présumé, décision P4) ; tailles différentes :
/// [`EtatComparaison::DateNonFiable`].
pub fn comparer(gauche: &Entree, droite: &Entree, tolerance: &Tolerance) -> EtatComparaison {
    if gauche.date_approx || droite.date_approx {
        return if gauche.taille == droite.taille {
            EtatComparaison::Identique
        } else {
            EtatComparaison::DateNonFiable
        };
    }
    if tolerance.dates_egales(gauche.mtime, droite.mtime) {
        if gauche.taille == droite.taille {
            EtatComparaison::Identique
        } else {
            EtatComparaison::TailleDiffMemeDate
        }
    } else if gauche.mtime > droite.mtime {
        EtatComparaison::GaucheRecent
    } else {
        EtatComparaison::DroiteRecent
    }
}

/// Empreinte blake3 du contenu d'un fichier, lu en flux (mémoire constante).
pub fn hacher_fichier(chemin: &Path) -> io::Result<blake3::Hash> {
    let mut fichier = File::open(chemin)?;
    let mut hacheur = blake3::Hasher::new();
    let mut tampon = vec![0u8; 64 * 1024];
    loop {
        let n = fichier.read(&mut tampon)?;
        if n == 0 {
            break;
        }
        hacheur.update(&tampon[..n]);
    }
    Ok(hacheur.finalize())
}

/// Deux fichiers ont-ils exactement le même contenu ? (comparaison par hachage)
pub fn contenus_identiques(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(hacher_fichier(a)? == hacher_fichier(b)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(taille: u64, mtime: i64) -> Entree {
        Entree {
            chemin_relatif: "f".into(),
            est_dossier: false,
            taille,
            mtime,
            attributs: 0,
            lecture_seule: false,
            ..Default::default()
        }
    }

    #[test]
    fn date_approximative_ne_compare_que_les_tailles() {
        let t = Tolerance::default();
        let approx = |taille, mtime| Entree {
            date_approx: true,
            ..f(taille, mtime)
        };
        // Tailles égales : identique présumé, quelles que soient les dates.
        assert_eq!(
            comparer(&f(5, 1000), &approx(5, 9_000_000), &t),
            EtatComparaison::Identique
        );
        assert_eq!(
            comparer(&approx(5, 0), &f(5, 1000), &t),
            EtatComparaison::Identique
        );
        // Tailles différentes : jamais « plus récent ».
        assert_eq!(
            comparer(&f(5, 1000), &approx(6, 9_000_000), &t),
            EtatComparaison::DateNonFiable
        );
        assert_eq!(
            comparer(&approx(6, 1000), &f(5, 1000), &t),
            EtatComparaison::DateNonFiable
        );
    }

    #[test]
    fn identique_dans_la_tolerance() {
        let t = Tolerance::default();
        assert_eq!(
            comparer(&f(5, 1000), &f(5, 1002), &t),
            EtatComparaison::Identique
        );
        assert_eq!(
            comparer(&f(5, 1000), &f(5, 998), &t),
            EtatComparaison::Identique
        );
        assert_ne!(
            comparer(&f(5, 1000), &f(5, 1003), &t),
            EtatComparaison::Identique
        );
    }

    #[test]
    fn ecart_dune_heure() {
        let t = Tolerance::default();
        assert_eq!(
            comparer(&f(5, 5000), &f(5, 8600), &t),
            EtatComparaison::Identique
        );
        assert_eq!(
            comparer(&f(5, 5000), &f(5, 1401), &t),
            EtatComparaison::Identique
        );
        assert_eq!(
            comparer(&f(5, 5000), &f(5, 8603), &t),
            EtatComparaison::DroiteRecent
        );
        let sans = Tolerance {
            secondes: 2,
            heure: false,
        };
        assert_eq!(
            comparer(&f(5, 5000), &f(5, 8600), &sans),
            EtatComparaison::DroiteRecent
        );
    }

    #[test]
    fn taille_differente_meme_date_est_un_conflit() {
        let t = Tolerance::default();
        assert_eq!(
            comparer(&f(5, 1000), &f(6, 1001), &t),
            EtatComparaison::TailleDiffMemeDate
        );
        assert_eq!(
            comparer(&f(5, 1000), &f(6, 4600), &t),
            EtatComparaison::TailleDiffMemeDate
        );
    }

    #[test]
    fn le_plus_recent_gagne() {
        let t = Tolerance::default();
        assert_eq!(
            comparer(&f(5, 2000), &f(5, 1000), &t),
            EtatComparaison::GaucheRecent
        );
        assert_eq!(
            comparer(&f(9, 1000), &f(5, 2000), &t),
            EtatComparaison::DroiteRecent
        );
    }

    #[test]
    fn hachage_detecte_un_contenu_different() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, c) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
        std::fs::write(&a, b"abcdef").unwrap();
        std::fs::write(&b, b"abcdeg").unwrap();
        std::fs::write(&c, b"abcdef").unwrap();
        assert!(!contenus_identiques(&a, &b).unwrap());
        assert!(contenus_identiques(&a, &c).unwrap());
        assert!(contenus_identiques(&a, &d.path().join("absent")).is_err());
    }
}
