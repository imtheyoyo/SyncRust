//! Emplacements distants de SyncRust (v0.4) : clients FTP, FTPS (TLS explicite
//! `ftpes://` et implicite `ftps://`) et SFTP (`sftp://`).
//!
//! Ce crate est branché sur le moteur par injection : la CLI et le serveur MCP
//! passent une [`Fabrique`] dans `OptionsLancement::distant` ; le cœur
//! (`syncrust-core`) ne dépend ni du réseau, ni de tokio, ni de rustls, ni de
//! russh. Voir `docs/PLAN_v0.4.md` §1.
//!
//! - [`ftp`] : client FTP/FTPS synchrone (suppaftp), lot C ;
//! - [`sftp`] : client SFTP (russh, russh-sftp) derrière une API synchrone,
//!   un runtime tokio `current_thread` par connexion, lot D ;
//! - [`tls`] : configuration rustls (magasin du système ou épinglage SHA-256), lot C ;
//! - [`noms`] et [`masque`] : traduction des noms et masquage des secrets, communs aux deux clients.
//!
//! Lot 0 : squelette compilable. Les corps renvoient
//! `Erreur::Distant("… non implémenté (lot X)")`, jamais `todo!()`.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod fabrique;
pub mod ftp;
pub mod masque;
pub mod noms;
pub mod sftp;
pub mod tls;

pub use fabrique::Fabrique;
