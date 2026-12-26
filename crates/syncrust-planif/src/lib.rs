//! Planification de SyncRust (v0.5, `docs/PLAN_v0.5.md` §1 et §5) :
//!
//! - [`tache`] : couche B, tâches du Planificateur de tâches de Windows
//!   (trait [`tache::Planificateur`], faux [`tache::PlanificateurMemoire`],
//!   XML et diagnostic au lot C) ;
//! - [`calendrier`] et [`manquees`] : occurrences d'une planification et
//!   exécutions manquées (lot C) ;
//! - [`veille`] : couche A, `syncrust veille` (moteur pur, sources,
//!   exécutant par processus enfant, service).
//!
//! Tout ce qui décide est pur et testé sous Linux ; seuls les adaptateurs
//! Windows (COM du Planificateur, fenêtre cachée, sondages) sont prouvés par
//! la CI Windows et la recette.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod calendrier;
pub mod manquees;
pub mod tache;
pub mod veille;

pub use calendrier::{occurrences, occurrences_tz};
pub use manquees::{manquees, manquees_tz};
pub use tache::{
    diagnostiquer, generer_xml, utilisateur_sid, CibleAction, CompteTache, Diagnostic,
    DonneesSyncRust, EtatDiagnostic, EtatTache, FormeAction, Planificateur, PlanificateurMemoire,
    TacheLue,
};
pub use veille::{
    Avis, Decision, Demande, EtatVeille, Evenement, Executant, ExecutantMemoire, ExecutionVeille,
    Horloge, HorlogeSimulee, HorlogeSysteme, Lancement, MoteurVeille, Pilote, ProfilInvalide,
    ProfilSurveille, SourceEvenements, SourceInjectee,
};
