//! Quand notifier (`docs/PLAN_v0.5.md` §6.1) : décision pure, testée sous Linux.

use syncrust_core::profil_v05::Quand;
use syncrust_core::{Declenchement, FinExecution, Notifications};

/// Canal de notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Canal {
    Toast,
    Webhook,
    Email,
}

impl Canal {
    /// Nom du canal (événement `notification` du journal, CLI, MCP).
    pub fn nom(self) -> &'static str {
        match self {
            Canal::Toast => "toast",
            Canal::Webhook => "webhook",
            Canal::Email => "email",
        }
    }

    /// Canal d'après son nom (`toast`, `webhook`, `email`).
    pub fn depuis_nom(nom: &str) -> Option<Canal> {
        match nom.trim().to_ascii_lowercase().as_str() {
            "toast" => Some(Canal::Toast),
            "webhook" => Some(Canal::Webhook),
            "email" | "e-mail" | "courriel" => Some(Canal::Email),
            _ => None,
        }
    }
}

/// Vrai si l'exécution a été lancée à la main (CLI sans `--declencheur`, ou
/// serveur MCP sans déclencheur simulé) : filtre `pas_manuel`.
pub fn est_manuel(d: &Declenchement) -> bool {
    matches!(d, Declenchement::Manuel | Declenchement::Mcp)
}

/// Décision d'un canal : `quand_canal` (surcharge du canal) ou
/// `notifications.quand`, puis `pas_en_simulation` et `pas_manuel`.
pub fn doit_notifier(
    n: &Notifications,
    quand_canal: Option<Quand>,
    code: i32,
    simulation: bool,
    declencheur: &Declenchement,
) -> bool {
    let quand = quand_canal.unwrap_or(n.quand);
    if !quand.atteint(code) {
        return false;
    }
    if simulation && n.pas_en_simulation {
        return false;
    }
    !(n.pas_manuel && est_manuel(declencheur))
}

/// [`doit_notifier`] appliqué à une fin d'exécution.
pub fn doit_notifier_fin(fin: &FinExecution<'_>, quand_canal: Option<Quand>) -> bool {
    doit_notifier(
        &fin.profil.notifications,
        quand_canal,
        fin.code,
        fin.simulation,
        fin.declencheur,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_des_canaux() {
        for c in [Canal::Toast, Canal::Webhook, Canal::Email] {
            assert_eq!(Canal::depuis_nom(c.nom()), Some(c));
        }
        assert_eq!(Canal::depuis_nom("pushover"), None);
    }
}
