//! `PlanificateurWindows` : COM `ITaskService` (lot C).
//!
//! Le lot 0 ne fige que le type ; toutes les méthodes renvoient
//! `Erreur::NonImplemente`.

use super::{CompteTache, Planificateur, TacheLue};
use syncrust_core::{Erreur, Result};

/// Planificateur de tâches de Windows (COM, fil dédié, lot C).
#[derive(Debug, Default)]
pub struct PlanificateurWindows {
    _prive: (),
}

impl PlanificateurWindows {
    /// Connexion au service (`CoInitializeEx` + `ITaskService::Connect`).
    pub fn connecter() -> Result<Self> {
        Err(non_implemente())
    }
}

fn non_implemente() -> Erreur {
    Erreur::NonImplemente("Planificateur de tâches de Windows (lot C)".into())
}

impl Planificateur for PlanificateurWindows {
    fn lister(&self, _dossier: &str) -> Result<Vec<TacheLue>> {
        Err(non_implemente())
    }
    fn enregistrer(&self, _chemin: &str, _xml: &str, _compte: &CompteTache) -> Result<TacheLue> {
        Err(non_implemente())
    }
    fn supprimer(&self, _chemin: &str) -> Result<()> {
        Err(non_implemente())
    }
    fn executer(&self, _chemin: &str) -> Result<()> {
        Err(non_implemente())
    }
    fn activer(&self, _chemin: &str, _actif: bool) -> Result<()> {
        Err(non_implemente())
    }
    fn supprimer_dossier_si_vide(&self, _dossier: &str) -> Result<()> {
        Err(non_implemente())
    }
}
