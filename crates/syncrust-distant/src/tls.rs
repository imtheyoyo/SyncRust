//! Configuration TLS des clients FTPS (lot C) : vérificateur du système
//! (`rustls-platform-verifier`) ou épinglage SHA-256 du certificat ; jamais de
//! vérificateur complaisant (`docs/PLAN_v0.4.md` §6.2).
//!
//! Lot 0 : seul le fournisseur cryptographique est figé (ring, sans aws-lc-rs).

use std::sync::Arc;

/// Fournisseur cryptographique de toutes les configurations rustls de
/// SyncRust : `ring` (aucune bibliothèque système, aucun cmake ni NASM sous
/// Windows).
///
/// rustls est épinglé en 0.23.47 (`Cargo.toml` du workspace) : à partir de
/// 0.23.48, `crypto::ring::default_provider()` est déclaré obsolète sans
/// remplaçant non obsolète pour ring, ce qui casserait `clippy -D warnings`.
/// Toute configuration doit être construite avec
/// `ClientConfig::builder_with_provider(fournisseur_crypto())` (jamais avec le
/// fournisseur « par défaut du processus », qui dépend des fonctions activées).
pub fn fournisseur_crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_fournisseur_ring_permet_tls12_et_tls13() {
        let f = fournisseur_crypto();
        assert!(!f.cipher_suites.is_empty() && !f.kx_groups.is_empty());
        let config = rustls::ClientConfig::builder_with_provider(f)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12]);
        assert!(config.is_ok());
    }
}
