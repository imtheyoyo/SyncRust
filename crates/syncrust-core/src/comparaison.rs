//! Comparaison de deux éléments par taille et date uniquement (jamais le contenu).

use crate::profil::Profil;
use crate::scan::Entree;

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
}

/// Compare deux fichiers.
pub fn comparer(gauche: &Entree, droite: &Entree, tolerance: &Tolerance) -> EtatComparaison {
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
        }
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
}
