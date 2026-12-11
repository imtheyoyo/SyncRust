//! Client SFTP (lot D) : runtime tokio `current_thread` propre à chaque
//! connexion (appels `block_on`, jamais depuis un contexte tokio), contrôle de
//! la clé d'hôte par `syncrust_core::distant::hotes_connus::decider_cle_hote`,
//! authentification par mot de passe ou par clé (+ phrase), lecture et écriture
//! en pipeline, `fsetstat`, `posix-rename@openssh.com` ou mise de côté.
//!
//! Lot 0 : module vide (point d'entrée réservé au lot D).
