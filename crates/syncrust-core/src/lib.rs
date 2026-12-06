//! Cœur de SyncRust : profils, scan, comparaison, plan d'actions, garde-fou,
//! exécution, état de base et journal.
//!
//! Enchaînement typique : [`lancer`] fait scan → plan → garde → exécution →
//! état → journal. Chaque étape reste utilisable séparément.

pub mod comparaison;
pub mod erreur;
pub mod etat;
pub mod executer;
pub mod garde;
pub mod journal;
pub mod moteur;
pub mod plan;
pub mod profil;
pub mod programmes;
pub mod scan;
pub mod versions;

pub use comparaison::{comparer, EtatComparaison, Tolerance};
pub use erreur::{Erreur, Result};
pub use etat::{Etat, FichierVu};
pub use executer::{code_retour, executer, Rapport};
pub use garde::{verifier, Abandon};
pub use journal::Journal;
pub use moteur::{lancer, lancer_avec};
pub use plan::{planifier, Action, Conflit, Plan};
pub use profil::{
    Attributs, AutoInc, Copie, DecisionDeuxCotes, DecisionUnCote, Decisions, EmplacementVersions,
    Garde, Mode, Profil, Programme, QuandApres, QuandVersionner, ResolutionConflit, TypeFiltre,
    Versions,
};
pub use programmes::{
    codes_acceptes, lancer_programme, lancer_programme_avec_env, ResultatProgramme,
};
pub use scan::{scanner, Entree};
