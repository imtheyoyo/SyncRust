//! Fabrique des emplacements distants (lot D) : choisit le client selon le
//! protocole de l'URL et l'ouvre (connexion, TLS ou clé d'hôte,
//! authentification). Injectée par la CLI et le serveur MCP dans
//! `OptionsLancement::distant`.
//!
//! Lot 0 : les clients ne sont pas encore écrits ; l'ouverture renvoie une
//! `Erreur::Distant` claire, avant toute écriture.

use syncrust_core::distant::{CibleDistante, ContexteDistant, FabriqueDistant, Ouverture};
use syncrust_core::{Erreur, Journal, OptionsDistant, Protocole, Result};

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
        let _ = (options, ctx, journal);
        let lot = match cible.protocole {
            Protocole::Sftp => "client SFTP non implémenté (lot D)",
            Protocole::Ftp | Protocole::FtpsExplicite | Protocole::FtpsImplicite => {
                "client FTP/FTPS non implémenté (lot C)"
            }
        };
        Err(Erreur::Distant(format!("{} : {lot}", cible.description())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ouverture_provisoire_refusee_clairement() {
        let ctx = ContexteDistant {
            simulation: true,
            plan_seul: false,
            coffre: None,
            dossier_donnees: None,
            confinement: None,
        };
        for (url, lot) in [("sftp://h/x", "lot D"), ("ftpes://h/x", "lot C")] {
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
            assert!(matches!(&e, Erreur::Distant(m) if m.contains(lot)), "{e}");
        }
    }
}
