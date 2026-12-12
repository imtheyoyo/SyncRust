//! Table des dates distantes (lot A, `docs/PLAN_v0.4.md` §4.3) :
//! `<dossier_etat>/<nom>.dates_distantes.json`, à côté de l'état de base.
//!
//! Quand un serveur ne conserve pas la date posée, la table associe à chaque
//! fichier écrit sa date observée sur le serveur et la date de référence (celle
//! du contenu source) ; au scan, la date observée est remplacée par la date de
//! référence tant que le fichier n'a pas changé sur le serveur.
//!
//! Lot 0 : type et signatures provisoires (table toujours vide, aucune
//! écriture). Le lot A en fixe le contenu.

use crate::distant::CoteProfil;
use crate::erreur::Result;
use crate::profil::Profil;
use crate::scan::CarteEntrees;

/// Table des dates distantes d'un profil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableDates {}

impl TableDates {
    /// Charge la table du profil (absente : vide).
    pub fn charger(profil: &Profil) -> Result<TableDates> {
        let _ = profil;
        Ok(TableDates::default())
    }

    /// Remplace, dans les entrées d'un côté distant, les dates observées par
    /// les dates de référence connues.
    pub fn substituer(&self, cote: CoteProfil, entrees: &mut CarteEntrees) {
        let _ = (cote, entrees);
    }

    /// Enregistre la table (exécution réelle seulement).
    pub fn enregistrer(&self, profil: &Profil) -> Result<()> {
        let _ = profil;
        Ok(())
    }
}
