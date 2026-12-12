//! Fabrique des emplacements distants : choisit le client selon le protocole
//! de l'URL (FTP, FTPS ou SFTP) et l'ouvre (connexion, TLS ou clé d'hôte,
//! authentification). Injectée par la CLI et le serveur MCP dans
//! `OptionsLancement::distant`.

use syncrust_core::distant::{CibleDistante, ContexteDistant, FabriqueDistant, Ouverture};
use syncrust_core::{Journal, OptionsDistant, Protocole, Result};

/// Fabrique réelle (FTP, FTPS, SFTP).
#[derive(Debug, Clone, Copy, Default)]
pub struct Fabrique;

impl FabriqueDistant for Fabrique {
    fn ouvrir(
        &self,
        cible: &CibleDistante,
        options: &OptionsDistant,
        ctx: &ContexteDistant,
        journal: &mut Journal,
    ) -> Result<Ouverture> {
        match cible.protocole {
            Protocole::Sftp => crate::sftp::ouvrir(cible, options, ctx, journal),
            Protocole::Ftp | Protocole::FtpsExplicite | Protocole::FtpsImplicite => {
                crate::ftp::ouvrir(cible, options, ctx, journal)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::single_element_loop)] // FTP et SFTP désormais routés vers leurs clients
    fn ouverture_provisoire_refusee_clairement() {
        let ctx = ContexteDistant {
            simulation: true,
            plan_seul: false,
            coffre: None,
            dossier_donnees: None,
            confinement: None,
        };
        for (url, lot) in [("sftp://h/x", "identifiant vide")] {
            let cible = syncrust_core::analyser_url(url).unwrap().unwrap();
            let e = Fabrique
                .ouvrir(
                    &cible,
                    &OptionsDistant::default(),
                    &ctx,
                    &mut Journal::new(),
                )
                .err()
                .unwrap();
            assert!(
                matches!(&e, syncrust_core::Erreur::Distant(m) if m.contains(lot)),
                "{e}"
            );
        }
    }
}
