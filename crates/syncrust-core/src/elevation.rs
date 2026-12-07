//! Décision d'élévation (`elevation = indifferent | toujours | jamais`).
//!
//! La relance élevée est faite par la CLI seule (jamais par le serveur MCP ni
//! dans une exécution non interactive) : le moteur se contente de renvoyer
//! [`Erreur::ElevationRequise`], avant le programme « avant ».

use crate::erreur::{Erreur, Result};
use crate::privileges;
use crate::profil::{Elevation, Profil};

/// Issue de la comparaison entre l'élévation demandée et l'état du processus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Continuer,
    /// `toujours` et processus non élevé : relance (CLI) ou échec.
    ElevationRequise,
    /// `jamais` et processus élevé : échec.
    ElevationInterdite,
}

/// Décision pure.
pub fn decider(demande: Elevation, eleve: bool) -> Decision {
    match (demande, eleve) {
        (Elevation::Toujours, false) => Decision::ElevationRequise,
        (Elevation::Jamais, true) => Decision::ElevationInterdite,
        _ => Decision::Continuer,
    }
}

/// Vérifie l'élévation du processus courant pour `p`. À appeler AVANT le
/// programme « avant ».
pub fn verifier(p: &Profil) -> Result<()> {
    verifier_etat(p.elevation, privileges::est_eleve())
}

/// Comme [`verifier`], avec l'état d'élévation fourni (pur, testable sans
/// Windows).
pub fn verifier_etat(demande: Elevation, eleve: bool) -> Result<()> {
    match decider(demande, eleve) {
        Decision::Continuer => Ok(()),
        Decision::ElevationRequise => Err(Erreur::ElevationRequise(
            "le profil exige un processus élevé (elevation = \"toujours\") : lancez SyncRust \
             en administrateur. La ligne de commande propose de relancer elle-même dans une \
             console interactive ; le serveur MCP et les exécutions non interactives \
             n'ouvrent jamais d'invite d'élévation"
                .into(),
        )),
        Decision::ElevationInterdite => Err(Erreur::Profil(
            "le profil exige un processus non élevé (elevation = \"jamais\") : \
             relancez sans les droits d'administrateur"
                .into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_de_decision() {
        use Decision::*;
        use Elevation::*;
        assert_eq!(decider(Indifferent, false), Continuer);
        assert_eq!(decider(Indifferent, true), Continuer);
        assert_eq!(decider(Toujours, true), Continuer);
        assert_eq!(decider(Toujours, false), ElevationRequise);
        assert_eq!(decider(Jamais, false), Continuer);
        assert_eq!(decider(Jamais, true), ElevationInterdite);
    }

    #[test]
    fn verifier_etat_donne_l_erreur_attendue() {
        use Elevation::*;
        assert!(verifier_etat(Indifferent, false).is_ok());
        assert!(verifier_etat(Toujours, true).is_ok());
        assert!(verifier_etat(Jamais, false).is_ok());
        let e = verifier_etat(Toujours, false).unwrap_err();
        assert!(matches!(e, Erreur::ElevationRequise(_)), "{e}");
        assert!(e.to_string().contains("administrateur"));
        assert!(e.to_string().contains("MCP"), "message clair pour le MCP");
        let e = verifier_etat(Jamais, true).unwrap_err();
        assert!(matches!(e, Erreur::Profil(_)), "{e}");
    }

    #[test]
    fn verifier_indifferent_passe() {
        let p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Sauvegarde);
        assert!(verifier(&p).is_ok());
    }
}
