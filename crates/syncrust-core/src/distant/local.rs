//! Côté local vu comme un emplacement (lot B, `docs/PLAN_v0.4.md` §5.2), quand
//! l'autre côté du profil est distant.
//!
//! Mêmes garanties qu'`executer.rs` : temporaire voisin, refus d'écrire à
//! travers un lien, lecture seule retirée puis rétablie, date posée, version
//! créée après le temporaire complet et avant le renommage, lecture des
//! sources par `LecteurSource` (verrous, VSS), noms invalides sous Windows
//! refusés. `lister` reprend le scan disque v0.3.
//!
//! Lot 0 : constructeur et corps provisoires (« non implémenté »). Le lot B
//! peut enrichir le constructeur (lecteur, options de scan) : son seul
//! appelant est le moteur (`moteur::preparer_et_executer_distant`).

use crate::emplacement::{
    Ecriture, Emplacement, ErreurEmplacement, MetaSource, OptionsEcriture, Source,
};
use crate::erreur::{Erreur, Result};
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::scan::ResultatScan;
use std::path::PathBuf;

/// Dossier local d'un profil dont l'autre côté est distant.
#[derive(Debug, Clone)]
pub struct EmplacementLocal {
    /// Racine vivante (écritures).
    pub racine: PathBuf,
    /// Racine de lecture (racine vivante, ou celle d'un instantané VSS).
    pub racine_lecture: PathBuf,
}

const NON_IMPLEMENTE: &str = "non implémenté (lot B)";

impl EmplacementLocal {
    pub fn nouveau(racine: PathBuf, racine_lecture: PathBuf) -> EmplacementLocal {
        EmplacementLocal {
            racine,
            racine_lecture,
        }
    }
}

impl Emplacement for EmplacementLocal {
    fn description(&self) -> String {
        self.racine.display().to_string()
    }

    fn lister(&mut self, _filtre: &Filtre) -> Result<ResultatScan> {
        Err(Erreur::Distant(format!(
            "scan de {} comme emplacement : {NON_IMPLEMENTE}",
            self.racine.display()
        )))
    }

    fn creer_dossier(&mut self, _chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        Err(ErreurEmplacement::simple(NON_IMPLEMENTE))
    }

    fn ecrire_fichier(
        &mut self,
        _chemin: &str,
        _source: &mut dyn Source,
        _meta: &MetaSource,
        _options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        Err(ErreurEmplacement::simple(NON_IMPLEMENTE))
    }

    fn supprimer(
        &mut self,
        _chemin: &str,
        _est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        Err(ErreurEmplacement::simple(NON_IMPLEMENTE))
    }

    fn finaliser(&mut self, _journal: &mut Journal) -> std::result::Result<(), String> {
        Ok(())
    }

    fn abandonner(&mut self) {}
}
