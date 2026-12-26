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
//! `--executer <profil relatif> [--declencheur planificateur]` (v0.5, P15) :
//! exécute un seul profil de la racine avec le confinement donné par les
//! autres options, puis sort avec le code de l'exécution (0 à 3), sans lire
//! l'entrée standard. C'est l'action des tâches de recette.
//!
//! `--recepteurs-test <http>,<smtp>,<smtps>` (v0.5, avec `--executer`
//! seulement) : ports, toujours sur 127.0.0.1, des récepteurs de test du serveur
//! qui a enregistré la tâche ; seules destinations permises aux webhooks et aux
//! e-mails de cette exécution. Ajouté par le serveur à l'action des tâches quand
//! ses récepteurs sont démarrés ; `--serveurs-test` n'est jamais recopié (la
//! tâche ne démarre aucun serveur et ne joint pas les serveurs FTP et SFTP).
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
    // Options de confinement telles que reçues : recopiées dans l'action des
    // tâches de recette (P15).
    let mut options_confinement: Vec<String> = Vec::new();
    let mut executer: Option<String> = None;
    let mut declencheur = String::from("planificateur");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--racine" => racine = args.next().map(PathBuf::from),
            "--executer" => match args.next() {
                Some(p) => executer = Some(p),
                None => {
                    eprintln!("Erreur : --executer attend un profil relatif à la racine.");
                    std::process::exit(2);
                }
            },
            "--declencheur" => match args.next() {
                Some(d) => declencheur = d,
                None => {
                    eprintln!("Erreur : --declencheur attend une valeur.");
                    std::process::exit(2);
                }
            },
            "--autoriser-programmes" => {
                config.autoriser_programmes = true;
                options_confinement.push(a.clone());
            }
            "--autoriser-vss" => {
                config.autoriser_vss = true;
                options_confinement.push(a.clone());
            }
            "--racine-reseau" => match args.next() {
                Some(r) if syncrust_core::reseau::racine_unc(&r).is_some() => {
                    options_confinement.push(a.clone());
                    options_confinement.push(r.clone());
                    config.racines_reseau.push(r)
                }
                _ => {
                    eprintln!(
                        "Erreur : --racine-reseau attend un partage de la forme \\\\hote\\partage."
                    );
                    std::process::exit(2);
                }
            },
            "--recepteurs-test" => {
                config.recepteurs_test = args
                    .next()
                    .as_deref()
                    .and_then(outils_serveurs_test::RecepteursActifs::depuis_argument);
                if config.recepteurs_test.is_none() {
                    eprintln!("Erreur : --recepteurs-test attend trois ports : http,smtp,smtps.");
                    std::process::exit(2);
                }
            }
            "--serveurs-test" => config.serveurs_test = true,
            "--autoriser-planificateur" => config.autoriser_planificateur = true,
            "--hote-distant" => {
                let texte = args.next();
                match texte
                    .as_deref()
                    .map(syncrust_core::PrefixeDistant::analyser)
                {
                    Some(Ok(p)) => {
                        options_confinement.push(a.clone());
                        options_confinement.extend(texte);
                        config.hotes_distants.push(p)
                    }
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
    outils_planificateur::memoriser_options(options_confinement);
    if config.recepteurs_test.is_some() && executer.is_none() {
        eprintln!("Erreur : --recepteurs-test ne vaut qu'avec --executer (tâches de recette).");
        std::process::exit(2);
    }

    // Mode exécution unique (tâches de recette, P15) : un profil, avec le
    // confinement de ce serveur, puis sortie avec le code (0 à 3).
    if let Some(profil) = executer {
        let code = outils_planificateur::executer_unique(&racine, &config, &profil, &declencheur);
        std::process::exit(code);
    }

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
