//! Cœur de SyncRust : profils, scan, comparaison, plan d'actions, garde-fou,
//! exécution, état de base et journal.
//!
//! Enchaînement typique : [`lancer`] fait scan → plan → garde → exécution →
//! état → journal. Chaque étape reste utilisable séparément. Depuis la v0.3,
//! [`lancer_avec_options`] ajoute une [`Session`] (instantanés, connexions
//! réseau, sécurité) autour de cet enchaînement ; voir `docs/ARCHITECTURE.md`.
//! Depuis la v0.4, un côté peut être un emplacement distant (FTP, FTPS, SFTP) :
//! voir le module [`distant`] et `docs/PLAN_v0.4.md`.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod comparaison;
pub mod compression;
pub mod config_globale;
pub mod distant;
pub mod elevation;
pub mod emplacement;
pub mod en_usage;
pub mod erreur;
pub mod etat;
pub mod exclusion;
pub mod executer;
pub mod filtre;
pub mod garde;
pub mod historique;
pub mod interruption;
pub mod journal;
pub mod liens;
pub mod moteur;
pub mod notification;
pub mod plan;
pub mod privileges;
pub mod profil;
pub mod profil_v05;
pub mod programmes;
pub mod reseau;
pub mod scan;
pub mod secrets;
pub mod securite;
pub mod session;
pub mod variables;
pub mod verrous;
pub mod versions;
pub mod volumes;
pub mod vss;
pub mod win;

pub use comparaison::{comparer, contenus_identiques, hacher_fichier, EtatComparaison, Tolerance};
pub use config_globale::{CompteSmtp, ConfigGlobale, SecuriteSmtp};
pub use distant::{
    analyser_url, CibleDistante, ContexteDistant, CoteProfil, FabriqueDistant, Ouverture,
    PrefixeDistant, Protocole, Racine,
};
pub use emplacement::{
    Capacites, Ecriture, ElementDistant, Emplacement, ErreurEmplacement, MetaSource, NatureElement,
    OptionsEcriture, Source,
};
pub use erreur::{Erreur, Result};
pub use etat::{Etat, FichierVu};
pub use exclusion::{CleProfil, PriseVerrou, VerrouProfil};
pub use executer::{code_retour, executer, Rapport};
pub use filtre::{avertissements_barre_oblique, filtrer_tailles, Filtre};
pub use garde::{verifier, verifier_tout, Abandon, GardeFou};
pub use journal::Journal;
pub use moteur::{calculer_plan, est_confine, lancer, lancer_avec, lancer_avec_options};
pub use notification::{FinExecution, Notificateur, NotificateurMemoire, ResultatNotification};
pub use plan::{
    planifier, planifier_a, planifier_avec, Action, ComparateurContenu, ComparateurDisque, Conflit,
    Plan,
};
pub use profil::{
    champs_inconnus, message_champ_inconnu, Attributs, AutoInc, Chiffrement, Compression,
    ConnexionReseau, Copie, DecisionDeuxCotes, DecisionUnCote, Decisions, Distant, Elevation,
    EmplacementVersions, Encodage, Garde, Liens, Mode, ModeCompression, ModeFtp, ModeListe,
    ModeVss, OptionsDistant, PoseDate, PremierContact, Profil, Programme, ProtectionSecrets,
    QuandApres, QuandVersionner, Reseau, ResolutionConflit, Secrets, Securite, TraitementLien,
    TypeFiltre, Verrous, Versions,
};
pub use profil_v05::{
    inserer_id, CompteProfil, Declencheur, FenetreHoraire, GenreDeclencheur, Notifications,
    OptionsJournal, Planification, Quand, Raccourci, TypePlanification,
};
pub use programmes::{
    codes_acceptes, lancer_programme, lancer_programme_avec_env, ResultatProgramme,
};
pub use scan::{
    combiner_scans, ignorer_selon_attributs, retirer_ecartes_par_attributs, scanner, scanner_avec,
    scanner_avec_reserves, scanner_detaille, scanner_profil, scanner_profil_avec_avertissements,
    Entree, IdentiteFichier, Lien, NatureLien, OptionsScan, ResultatScan,
};
pub use secrets::{Coffre, Protection, Secret};
pub use session::{Declenchement, ModeVerrou, OptionsLancement, Session};
pub use variables::{
    autoinc_courant, autoinc_incrementer, developper, developper_profil, developper_profil_verifie,
    developper_verifie, Contexte,
};
