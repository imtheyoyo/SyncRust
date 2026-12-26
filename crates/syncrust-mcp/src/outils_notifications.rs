//! Outils MCP de la v0.5, lot D : notifications.
//!
//! - Le notificateur réel (`syncrust-notif`) est injecté dans chaque
//!   exécution du serveur ([`notificateur`], appelé par
//!   `outils::options_lancement`). Ses destinations réseau sont **limitées
//!   aux récepteurs de test démarrés par ce processus** (`127.0.0.1`, ports
//!   exacts HTTP, SMTP et SMTPS) : toute autre URL de webhook ou tout autre
//!   serveur SMTP est refusé avant connexion (« destination de notification
//!   non autorisée »). Sans récepteurs démarrés, aucune destination réseau.
//!   Une tâche de recette (`--executer`) reçoit ces ports par
//!   `--recepteurs-test`, posé par le serveur dans l'action de la tâche.
//!   Les toasts sont permis.
//! - `syncrust_notifier_essai {profil, canal?}` : notification d'essai, sans
//!   les filtres (`quand`, simulation, `pas_manuel`) ; pour un toast, rend
//!   aussi le XML et le résultat de l'affichage.

use crate::outils::{assainir_texte, charger, formes_racine, Config};
use crate::outils_secrets::coffre_mcp;
use crate::outils_serveurs_test::recepteurs_actifs;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use syncrust_core::ConfigGlobale;
use syncrust_notif::{Canal, Destination, NotificateurSyncRust, Restrictions};

/// Destinations permises : récepteurs de test actifs (ou transmis à une tâche
/// de recette), sinon aucune.
pub fn restrictions(cfg: &Config) -> Restrictions {
    let hote = "127.0.0.1".to_string();
    Restrictions::seulement(match recepteurs_actifs().or(cfg.recepteurs_test) {
        Some(r) => vec![
            Destination::Http {
                hote: hote.clone(),
                port: r.http,
            },
            Destination::Smtp {
                hote: hote.clone(),
                port: r.smtp,
            },
            Destination::Smtp {
                hote,
                port: r.smtps,
            },
        ],
        None => Vec::new(),
    })
}

/// Notificateur du serveur : configuration et coffre de la racine,
/// destinations limitées aux récepteurs de test, chemins relatifs à la racine.
pub fn notificateur(
    racine: &Path,
    cfg: &Config,
    config: Arc<ConfigGlobale>,
    coffre: Arc<syncrust_core::Coffre>,
) -> NotificateurSyncRust {
    NotificateurSyncRust::nouveau(config, Some(coffre), restrictions(cfg)).avec_base(racine)
}

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    vec![json!({
        "name": "syncrust_notifier_essai",
        "description": "Envoie une notification d'essai pour un profil de la racine (exécution fictive réussie, code 0), SANS les filtres quand, pas_en_simulation et pas_manuel. canal : toast, webhook ou email (défaut : tous les canaux actifs du profil). Destinations limitées aux récepteurs de test démarrés (syncrust_serveurs_test_demarrer) ; toute autre est refusée avant connexion. Rend, par canal, reussi et message (sans secret) ; pour un toast, aussi le XML généré et le résultat de l'affichage (« affiché » ou la raison).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "profil": {"type": "string", "description": "Fichier profil (.toml), dans la racine"},
                "canal": {"type": "string", "enum": ["toast", "webhook", "email"]}
            },
            "required": ["profil"]
        }
    })]
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    match nom {
        "syncrust_notifier_essai" => Some(essai(args, racine, cfg)),
        _ => None,
    }
}

fn essai(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let canal = match a.get("canal").and_then(Value::as_str) {
        None => None,
        Some(n) => Some(
            Canal::depuis_nom(n)
                .ok_or_else(|| format!("canal inconnu : « {n} » (toast, webhook ou email)"))?,
        ),
    };
    let (profil, _) = charger(racine, a, cfg)?;
    let config = Arc::new(ConfigGlobale::charger(&racine.join("data")).map_err(|e| e.to_string())?);
    let n = notificateur(racine, cfg, config, coffre_mcp(racine)?);
    let resultats = n.essayer(&profil, canal);
    if resultats.is_empty() {
        return Err(match canal {
            Some(c) => format!("le profil n'a pas de canal {} actif", c.nom()),
            None => "le profil n'a aucun canal de notification actif".to_string(),
        });
    }
    let formes = formes_racine(racine);
    let v: Vec<Value> = resultats
        .into_iter()
        .map(|r| {
            let mut o = json!({
                "canal": r.resultat.canal,
                "reussi": r.resultat.reussi,
                "message": assainir_texte(&formes, &r.resultat.message),
            });
            if let Some(x) = r.xml {
                o["xml"] = Value::String(x);
                o["resultat"] = Value::String(r.resultat.message.clone());
            }
            o
        })
        .collect();
    Ok(json!({ "resultats": v }))
}
