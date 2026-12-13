//! Notifications de SyncRust (v0.5, `docs/PLAN_v0.5.md` §6) : toasts Windows,
//! webhooks (ureq) et e-mail du journal (lettre).
//!
//! [`NotificateurSyncRust`] implémente [`syncrust_core::Notificateur`] : la
//! CLI et le serveur MCP l'injectent dans le moteur
//! ([`syncrust_core::OptionsLancement::notificateur`]). Le cœur reste sans
//! réseau. Une notification n'est jamais bloquante et ne change pas le code
//! de retour (P5) ; aucun secret n'apparaît dans les messages.
//!
//! Modules : [`decision`] (quand notifier), [`gabarit`] (variables et
//! échappements), [`webhook`], [`email`], [`toast`], [`aumid`] (inscription
//! de l'identifiant des toasts sous HKCU, commande explicite seulement).

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod aumid;
pub mod decision;
pub mod email;
pub mod gabarit;
pub mod toast;
pub mod webhook;

pub use decision::Canal;

use chrono::Local;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::{
    Coffre, ConfigGlobale, Declenchement, FinExecution, Notificateur, Profil, Rapport,
    ResultatNotification,
};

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

impl Restrictions {
    /// Aucune restriction (CLI).
    pub fn aucune() -> Restrictions {
        Restrictions::default()
    }

    /// Seulement ces destinations (vide : aucune destination réseau).
    pub fn seulement(destinations: Vec<Destination>) -> Restrictions {
        Restrictions {
            destinations: Some(destinations),
        }
    }

    /// Webhook vers `hote:port` permis (hôte en minuscules).
    pub fn autorise_http(&self, hote: &str, port: u16) -> bool {
        self.destinations.as_ref().is_none_or(|v| {
            v.iter().any(|d| {
                matches!(d, Destination::Http { hote: h, port: p }
                    if h.eq_ignore_ascii_case(hote) && *p == port)
            })
        })
    }

    /// Serveur SMTP `hote:port` permis (hôte en minuscules).
    pub fn autorise_smtp(&self, hote: &str, port: u16) -> bool {
        self.destinations.as_ref().is_none_or(|v| {
            v.iter().any(|d| {
                matches!(d, Destination::Smtp { hote: h, port: p }
                    if h.eq_ignore_ascii_case(hote) && *p == port)
            })
        })
    }
}

/// Remplace chaque secret non vide de `secrets` par `***` dans `texte`, puis
/// tronque à `max` caractères (`…` ajouté).
pub fn masquer(texte: &str, secrets: &[&str], max: usize) -> String {
    let mut t = texte.to_string();
    for s in secrets.iter().filter(|s| s.len() >= 3) {
        t = t.replace(s, "***");
    }
    let t: String = t
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if t.chars().count() > max {
        let mut c: String = t.chars().take(max).collect();
        c.push('…');
        c
    } else {
        t
    }
}

/// Notificateur réel : toasts, webhooks et e-mail selon `[notifications]` du
/// profil et la configuration globale (comptes SMTP, AUMID).
pub struct NotificateurSyncRust {
    pub config: Arc<ConfigGlobale>,
    /// Coffre des secrets (`url_coffre`, `jeton_coffre`, identifiants SMTP).
    pub coffre: Option<Arc<Coffre>>,
    pub restrictions: Restrictions,
    /// Dossier de base des chemins de la configuration globale
    /// (`certificat_ac`) : dossier de l'exécutable (CLI), racine de test
    /// (MCP). `None` : dossier courant.
    pub base: Option<PathBuf>,
}

impl std::fmt::Debug for NotificateurSyncRust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificateurSyncRust")
            .field("restrictions", &self.restrictions)
            .finish_non_exhaustive()
    }
}

/// Résultat d'un essai de canal (CLI `notifications essayer`, MCP
/// `syncrust_notifier_essai`).
#[derive(Debug, Clone)]
pub struct ResultatEssai {
    pub resultat: ResultatNotification,
    /// XML du toast (canal toast seulement).
    pub xml: Option<String>,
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
            base: None,
        }
    }

    /// Fixe le dossier de base des chemins de la configuration globale.
    pub fn avec_base(mut self, base: impl Into<PathBuf>) -> Self {
        self.base = Some(base.into());
        self
    }

    fn base(&self) -> &Path {
        self.base.as_deref().unwrap_or(Path::new("."))
    }

    /// Notifie par les canaux retenus. `filtrer` : applique les règles
    /// `quand`, `pas_en_simulation` et `pas_manuel` (faux pour un essai).
    /// `seul` : un seul canal.
    fn envoyer(
        &self,
        fin: &FinExecution<'_>,
        filtrer: bool,
        seul: Option<Canal>,
    ) -> Vec<ResultatEssai> {
        let n = &fin.profil.notifications;
        let retenu = |c: Canal, quand| {
            seul.is_none_or(|s| s == c) && (!filtrer || decision::doit_notifier_fin(fin, quand))
        };
        let mut v = Vec::new();
        let ctx = gabarit::contexte(fin);
        let res = |canal: Canal, reussi: bool, message: String| ResultatNotification {
            canal: canal.nom().to_string(),
            reussi,
            message,
        };
        if let Some(t) = n.toast.as_ref().filter(|t| t.actif) {
            if retenu(Canal::Toast, t.quand) {
                let xml = toast::xml_toast(fin);
                let (ok, m) = toast::afficher(&self.config.notifications.aumid, &xml);
                v.push(ResultatEssai {
                    resultat: res(Canal::Toast, ok, m),
                    xml: Some(xml),
                });
            }
        }
        let plusieurs = n.webhook.len() > 1;
        for (i, w) in n.webhook.iter().enumerate() {
            if !retenu(Canal::Webhook, w.quand) {
                continue;
            }
            let prefixe = if plusieurs {
                format!("n° {} : ", i + 1)
            } else {
                String::new()
            };
            let (ok, m) = match webhook::preparer(w, &ctx, self.coffre.as_ref()) {
                Err(e) => (false, e),
                Ok(envoi) => match webhook::verifier_destination(&envoi.url, &self.restrictions) {
                    Err(e) => (false, e),
                    Ok(()) => webhook::envoyer(&envoi),
                },
            };
            v.push(ResultatEssai {
                resultat: res(Canal::Webhook, ok, format!("{prefixe}{m}")),
                xml: None,
            });
        }
        if let Some(e) = n.email.as_ref().filter(|e| e.actif) {
            if retenu(Canal::Email, e.quand) {
                let (ok, m) = self.email(e, fin, &ctx);
                v.push(ResultatEssai {
                    resultat: res(Canal::Email, ok, m),
                    xml: None,
                });
            }
        }
        v
    }

    fn email(
        &self,
        e: &syncrust_core::profil_v05::NotifEmail,
        fin: &FinExecution<'_>,
        ctx: &syncrust_core::Contexte,
    ) -> (bool, String) {
        let envoi = match email::preparer_transport(
            &e.compte,
            &self.config,
            self.base(),
            self.coffre.as_ref(),
            &self.restrictions,
        ) {
            Ok(x) => x,
            Err(m) => return (false, m),
        };
        let compte = match self.config.compte_smtp(&e.compte) {
            Ok(c) => c,
            Err(m) => return (false, m.to_string()),
        };
        match email::construire_message(e, compte, fin, ctx) {
            Ok((message, mention)) => {
                email::envoyer(&envoi, &message, e.a.len(), mention.as_deref())
            }
            Err(m) => (false, m),
        }
    }

    /// Envoie une notification d'essai pour `profil`, sans les filtres
    /// (`quand`, simulation, `pas_manuel`) : exécution fictive réussie, sans
    /// journal joint. `canal` : un seul canal ; `None` : tous ceux du profil.
    pub fn essayer(&self, profil: &Profil, canal: Option<Canal>) -> Vec<ResultatEssai> {
        let rapport = Rapport::default();
        let maintenant = Local::now();
        let declencheur = Declenchement::Manuel;
        let fin = FinExecution {
            profil,
            rapport: &rapport,
            code: 0,
            declencheur: &declencheur,
            simulation: false,
            debut: maintenant,
            fin: maintenant,
            journal_jsonl: None,
            journal_html: None,
        };
        self.envoyer(&fin, false, canal)
    }
}

impl Notificateur for NotificateurSyncRust {
    /// Canaux du profil retenus par la décision ; chaque résultat devient un
    /// événement `notification` du journal. Jamais bloquant au-delà des
    /// délais configurés, jamais de secret dans les messages.
    fn notifier(&self, fin: &FinExecution<'_>) -> Vec<ResultatNotification> {
        self.envoyer(fin, true, None)
            .into_iter()
            .map(|r| r.resultat)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrictions_exactes() {
        let r = Restrictions::seulement(vec![
            Destination::Http {
                hote: "127.0.0.1".into(),
                port: 8080,
            },
            Destination::Smtp {
                hote: "127.0.0.1".into(),
                port: 2525,
            },
        ]);
        assert!(r.autorise_http("127.0.0.1", 8080));
        assert!(!r.autorise_http("127.0.0.1", 8081));
        assert!(!r.autorise_http("localhost", 8080));
        assert!(!r.autorise_smtp("127.0.0.1", 8080));
        assert!(r.autorise_smtp("127.0.0.1", 2525));
        assert!(Restrictions::aucune().autorise_http("exemple.org", 443));
        assert!(!Restrictions::seulement(vec![]).autorise_smtp("h", 25));
    }

    #[test]
    fn masquage_et_troncature() {
        assert_eq!(masquer("a SECRET b", &["SECRET", ""], 200), "a *** b");
        assert_eq!(masquer("x\ny", &[], 200), "x y");
        assert_eq!(masquer("abcdef", &[], 3), "abc…");
    }
}
