//! Serveurs FTP, FTPS (explicite et implicite) et SFTP de test de SyncRust
//! (lot E, `docs/PLAN_v0.4.md` §7).
//!
//! - écoute sur `127.0.0.1` UNIQUEMENT (adresse codée en dur, sans option) ;
//! - racines confinées (`serveurs_test/ftp/`, `serveurs_test/sftp/`), `..` et
//!   chemins absolus refusés, aucun lien créé ;
//! - pannes injectables (coupure après N octets, renommage écrasant refusé,
//!   absence de `MFMT`/`MLSD`/`SETSTAT`…).
//!
//! Utilisé par les tests d'intégration et par `syncrust-mcp`
//! (`--serveurs-test`), JAMAIS par `syncrust-cli` (contrôle en CI).
//!
//! Lot 0 : squelette compilable, sans serveur.
