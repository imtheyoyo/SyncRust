//! Registre de reprise d'une exécution à l'autre (lot B, `docs/PLAN_v0.4.md`
//! §5.3) : `<dossier_etat>/<nom>.reprise.json`, à côté de l'état de base.
//!
//! Lot 0 : type et signatures provisoires (registre toujours vide, aucune
//! écriture). Le lot B en fixe le contenu et la décision pure `decider_reprise`.

use crate::erreur::Result;
use crate::profil::Profil;

/// Registre de reprise d'un profil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistreReprise {}

impl RegistreReprise {
    /// Charge le registre du profil (absent : vide).
    pub fn charger(profil: &Profil) -> Result<RegistreReprise> {
        let _ = profil;
        Ok(RegistreReprise::default())
    }

    /// Enregistre le registre (exécution réelle seulement).
    pub fn enregistrer(&self, profil: &Profil) -> Result<()> {
        let _ = profil;
        Ok(())
    }
}
