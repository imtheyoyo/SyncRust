//! Cœur de SyncRust : profils, scan, comparaison, plan d'actions, garde-fou,
//! exécution, état de base et journal.
//!
//! Enchaînement typique : [`lancer`] fait scan → plan → garde → exécution →
//! état → journal. Chaque étape reste utilisable séparément.

pub mod comparaison;
pub mod erreur;
pub mod etat;
pub mod executer;
pub mod filtre;
pub mod garde;
pub mod journal;
pub mod moteur;
pub mod plan;
pub mod profil;
pub mod programmes;
pub mod scan;
pub mod variables;
pub mod versions;

pub use comparaison::{comparer, contenus_identiques, hacher_fichier, EtatComparaison, Tolerance};
pub use erreur::{Erreur, Result};
pub use etat::{Etat, FichierVu};
pub use executer::{code_retour, executer, Rapport};
pub use filtre::{avertissements_barre_oblique, filtrer_tailles, Filtre};
pub use garde::{verifier, verifier_tout, Abandon, GardeFou};
pub use journal::Journal;
pub use moteur::{lancer, lancer_avec};
pub use plan::{planifier, planifier_a, Action, Conflit, Plan};
pub use profil::{
    Attributs, AutoInc, Copie, DecisionDeuxCotes, DecisionUnCote, Decisions, EmplacementVersions,
    Garde, Mode, Profil, Programme, QuandApres, QuandVersionner, ResolutionConflit, TypeFiltre,
    Versions,
};
pub use programmes::{
    codes_acceptes, lancer_programme, lancer_programme_avec_env, ResultatProgramme,
};
pub use scan::{
    ignorer_selon_attributs, retirer_ecartes_par_attributs, scanner, scanner_avec_reserves,
    scanner_detaille, scanner_profil, scanner_profil_avec_avertissements, Entree,
};
pub use variables::{
    autoinc_courant, autoinc_incrementer, developper, developper_profil, developper_profil_verifie,
    developper_verifie, Contexte,
};
