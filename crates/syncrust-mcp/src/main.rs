//! Serveur MCP (stdio, JSON-RPC 2.0 une ligne par message) de SyncRust.
//!
//! Sert à tester et déboguer les versions : toutes les opérations de fichiers
//! sont confinées à un dossier racine de test (`--racine <dossier>`).
//!
//! Usage : `syncrust-mcp --racine C:\chemin\vers\_tests [--autoriser-programmes]
//! [--autoriser-vss] [--racine-reseau \\hote\partage]... [--autoriser-planificateur]`
//!
//! `--autoriser-programmes` : accepte les profils qui lancent des programmes
//! (`programme_avant`, `programme_apres`). Refusé par défaut ; à n'activer
//! qu'en connaissance de cause, car un profil peut alors exécuter des commandes.
//!
//! `--autoriser-vss` : accepte les profils qui demandent des instantanés VSS
//! (`verrous.vss` autre que `non`). Refusé par défaut ; le serveur doit en plus
//! être lancé en administrateur.
//!
//! `--racine-reseau \\hote\partage` (répétable) : autorise les chemins réseau
//! (UNC) sous ce préfixe pour `gauche`, `droite` et les sections `reseau`. Tout
//! chemin réseau est refusé par défaut.
//!
//! `--hote-distant <préfixe d'URL>` (répétable, ex. `sftp://nas.local:22/srv/recette`) :
//! autorise les emplacements distants (FTP, FTPS, SFTP) sous ce préfixe
//! (protocole, hôte et port égaux, chemin préfixe par composants). Toute URL
//! distante est refusée par défaut.
//!
//! `--serveurs-test` : active les outils des serveurs FTP/FTPS/SFTP de test
//! (127.0.0.1 seulement) ; leurs URL exactes sont alors autorisées.
//!
//! `--autoriser-planificateur` (v0.5) : active les outils du Planificateur de
//! tâches de Windows qui touchent le système, limités au dossier
//! `\SyncRust\Tests` (au plus 10 tâches, comptes `connecte` et
//! `sans_mot_de_passe` seulement). Coupée par défaut.

mod outils;
mod outils_distant;
mod outils_exclusion;
mod outils_journal;
mod outils_notifications;
mod outils_ntfs;
mod outils_planificateur;
mod outils_secrets;
mod outils_serveurs_test;
mod outils_veille;
mod outils_verrous;
mod outils_zip;

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut racine: Option<PathBuf> = None;
    let mut config = outils::Config::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--racine" => racine = args.next().map(PathBuf::from),
            "--autoriser-programmes" => config.autoriser_programmes = true,
            "--autoriser-vss" => config.autoriser_vss = true,
            "--racine-reseau" => match args.next() {
                Some(r) if syncrust_core::reseau::racine_unc(&r).is_some() => {
                    config.racines_reseau.push(r)
                }
                _ => {
                    eprintln!(
                        "Erreur : --racine-reseau attend un partage de la forme \\\\hote\\partage."
                    );
                    std::process::exit(2);
                }
            },
            "--serveurs-test" => config.serveurs_test = true,
            "--autoriser-planificateur" => config.autoriser_planificateur = true,
            "--hote-distant" => {
                match args
                    .next()
                    .map(|u| syncrust_core::PrefixeDistant::analyser(&u))
                {
                    Some(Ok(p)) => config.hotes_distants.push(p),
                    _ => {
                        eprintln!(
                            "Erreur : --hote-distant attend un préfixe d'URL ftp://, ftpes://, \
                             ftps:// ou sftp://hote[:port]/chemin, sans identifiant."
                        );
                        std::process::exit(2);
                    }
                }
            }
            "--version" => {
                println!("syncrust-mcp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {}
        }
    }
    let Some(racine) = racine else {
        eprintln!("Erreur : --racine <dossier de test> est obligatoire (toutes les opérations y sont confinées).");
        std::process::exit(2);
    };
    let racine = match std::fs::create_dir_all(&racine).and_then(|_| racine.canonicalize()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Erreur : dossier racine inutilisable : {e}");
            std::process::exit(2);
        }
    };

    let stdin = std::io::stdin();
    let mut sortie = std::io::stdout().lock();
    for ligne in stdin.lock().lines() {
        let Ok(ligne) = ligne else { break };
        if ligne.trim().is_empty() {
            continue;
        }
        let reponse = match serde_json::from_str::<Value>(&ligne) {
            Ok(msg) => traiter(&msg, &racine, &config),
            Err(e) => Some(erreur(Value::Null, -32700, &format!("JSON invalide : {e}"))),
        };
        if let Some(r) = reponse {
            let _ = writeln!(sortie, "{r}");
            let _ = sortie.flush();
        }
    }
}

fn erreur(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

/// Traite un message ; `None` pour une notification (pas de réponse).
fn traiter(msg: &Value, racine: &std::path::Path, config: &outils::Config) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let methode = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let resultat = match methode {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2024-11-05"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "syncrust-mcp", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": outils::liste()}),
        "tools/call" => {
            let nom = msg["params"]["name"].as_str().unwrap_or("");
            let args = &msg["params"]["arguments"];
            match outils::appeler(nom, args, racine, config) {
                Ok(v) => {
                    json!({"content":[{"type":"text","text":serde_json::to_string_pretty(&v).unwrap_or_default()}]})
                }
                Err(e) => json!({"isError":true,"content":[{"type":"text","text":e}]}),
            }
        }
        _ => return Some(erreur(id, -32601, "méthode inconnue")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":resultat}))
}
