//! Notifications de SyncRust (v0.5, `docs/PLAN_v0.5.md` §6) : toasts Windows,
//! webhooks (ureq) et e-mail du journal (lettre).
//!
//! [`NotificateurSyncRust`] implémente [`syncrust_core::Notificateur`] : la
//! CLI et le serveur MCP l'injectent dans le moteur
//! ([`syncrust_core::OptionsLancement::notificateur`]). Le cœur reste sans
//! réseau. Une notification n'est jamais bloquante et ne change pas le code
//! de retour (P5) ; aucun secret n'apparaît dans les messages.
//!
//! Le lot 0 fige les types ; les canaux arrivent au lot D.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod aumid;

use std::sync::Arc;
use syncrust_core::{Coffre, ConfigGlobale, FinExecution, Notificateur, ResultatNotification};

/// Destination réseau autorisée (serveur MCP : récepteurs de test seulement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    /// Webhook : hôte et port exacts.
    Http { hote: String, port: u16 },
    /// Serveur SMTP : hôte et port exacts.
    Smtp { hote: String, port: u16 },
}

/// Restrictions des notifications (serveur MCP, §8.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restrictions {
    /// `None` (CLI) : toutes les destinations ; `Some` : seulement celles-ci,
    /// toute autre est refusée avant connexion (« destination de notification
    /// non autorisée »).
    pub destinations: Option<Vec<Destination>>,
}

/// Notificateur réel : toasts, webhooks et e-mail selon `[notifications]` du
/// profil et la configuration globale (comptes SMTP, AUMID).
pub struct NotificateurSyncRust {
    pub config: Arc<ConfigGlobale>,
    /// Coffre des secrets (`url_coffre`, `jeton_coffre`, identifiants SMTP).
    pub coffre: Option<Arc<Coffre>>,
    pub restrictions: Restrictions,
}

impl std::fmt::Debug for NotificateurSyncRust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificateurSyncRust")
            .field("restrictions", &self.restrictions)
            .finish_non_exhaustive()
    }
}

impl NotificateurSyncRust {
    pub fn nouveau(
        config: Arc<ConfigGlobale>,
        coffre: Option<Arc<Coffre>>,
        restrictions: Restrictions,
    ) -> Self {
        NotificateurSyncRust {
            config,
            coffre,
            restrictions,
        }
    }
}

impl Notificateur for NotificateurSyncRust {
    /// Lot D. Le lot 0 ne notifie rien (aucun canal livré).
    fn notifier(&self, fin: &FinExecution<'_>) -> Vec<ResultatNotification> {
        let _ = fin;
        Vec::new()
    }
}
