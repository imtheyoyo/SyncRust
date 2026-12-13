//! Ligne de commande de SyncRust, en bibliothèque (v0.5, P2).
//!
//! Deux binaires l'utilisent : `syncrust` (console) et `syncrustw`
//! (sous-système Windows, sans console, pour les tâches planifiées et la
//! veille). Voir [`principal`].

mod elevation;
mod hote;
mod secret;

use clap::{Parser, Subcommand, ValueEnum};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Action, Erreur, Mode, OptionsLancement, Profil,
};

#[derive(Parser)]
#[command(
    name = "syncrust",
    version,
    about = "Sauvegarde et synchronisation de dossiers"
)]
struct Cli {
    #[command(subcommand)]
    commande: Commande,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Sauvegarde,
    Miroir,
    Synchro,
}

#[derive(Subcommand)]
enum Commande {
    /// Exécute un profil (journal écrit dans le dossier `journaux` à côté du profil).
    Run {
        profil: PathBuf,
        /// Simulation : aucune modification sur disque.
        #[arg(long)]
        simulation: bool,
        /// Dossier des journaux (défaut : `journaux` à côté du profil).
        #[arg(long)]
        journaux: Option<PathBuf>,
        /// Ne jamais relancer l'exécution en administrateur (profil avec `elevation = "toujours"`).
        #[arg(long)]
        sans_elevation: bool,
    },
    /// Gère le coffre de secrets (identifiants réseau, mots de passe d'archive).
    Secret {
        #[command(subcommand)]
        action: secret::CommandeSecret,
    },
    /// Gère les hôtes SFTP connus (clés d'hôte mémorisées).
    Hote {
        /// Dossier des données (défaut : `data` à côté de l'exécutable).
        #[arg(long, global = true)]
        donnees: Option<PathBuf>,
        #[command(subcommand)]
        action: hote::CommandeHote,
    },
    /// Affiche le plan d'actions sans rien exécuter.
    Plan { profil: PathBuf },
    /// Crée un profil TOML.
    Init {
        profil: PathBuf,
        #[arg(long)]
        gauche: PathBuf,
        #[arg(long)]
        droite: PathBuf,
        #[arg(long, value_enum, default_value = "sauvegarde")]
        mode: ModeArg,
    },
}

/// Binaire appelant : la console change la façon de signaler une erreur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binaire {
    /// `syncrust.exe` : erreurs sur la sortie d'erreur.
    Console,
    /// `syncrustw.exe` : aucune console ; une erreur survenue avant le journal
    /// du profil est écrite dans `data\journaux\lancement_*.jsonl`.
    SansConsole,
}

/// Point d'entrée commun des deux binaires : analyse la ligne de commande,
/// exécute la commande et rend le code de sortie (0, 1, 2 ou 3).
pub fn principal(binaire: Binaire) -> ExitCode {
    let _ = binaire;
    match executer() {
        Ok(code) => ExitCode::from(code as u8),
        Err(m) => {
            eprintln!("Erreur : {m}");
            ExitCode::from(2)
        }
    }
}

fn executer() -> Result<i32, String> {
    match Cli::parse().commande {
        Commande::Init {
            profil,
            gauche,
            droite,
            mode,
        } => {
            let mode = match mode {
                ModeArg::Sauvegarde => Mode::Sauvegarde,
                ModeArg::Miroir => Mode::Miroir,
                ModeArg::Synchro => Mode::Synchro,
            };
            let nom = profil
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("profil")
                .to_string();
            Profil::nouveau(&nom, gauche, droite, mode)
                .sauver(&profil)
                .map_err(|e| e.to_string())?;
            println!("Profil créé : {}", profil.display());
            Ok(0)
        }
        Commande::Secret { action } => secret::executer(action),
        Commande::Hote { donnees, action } => hote::executer(donnees, action),
        Commande::Plan { profil } => {
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let options = OptionsLancement {
                coffre: secret::coffre_pour_profil(&p)?,
                autoriser_vss: true,
                distant: Some(Arc::new(syncrust_distant::Fabrique)),
                ..OptionsLancement::default()
            };
            let (plan, avert_scan) = calculer_plan(&p, &options).map_err(|e| e.to_string())?;
            for a in &plan.actions {
                match a {
                    Action::CopierGaucheVersDroite(c) => println!("G->D  {c}"),
                    Action::CopierDroiteVersGauche(c) => println!("D->G  {c}"),
                    Action::SupprimerGauche(c) => println!("SUPPR G  {c}"),
                    Action::SupprimerDroite(c) => println!("SUPPR D  {c}"),
                    Action::CreerDossierGauche(c) => println!("DOSSIER G  {c}"),
                    Action::CreerDossierDroite(c) => println!("DOSSIER D  {c}"),
                    Action::Conflit(c, r) => println!("CONFLIT  {c} ({r})"),
                    Action::CopierLienGaucheVersDroite(c) => println!("LIEN G->D  {c}"),
                    Action::CopierLienDroiteVersGauche(c) => println!("LIEN D->G  {c}"),
                    Action::CopierSecuriteGaucheVersDroite(c) => println!("SECURITE G->D  {c}"),
                    Action::CopierSecuriteDroiteVersGauche(c) => println!("SECURITE D->G  {c}"),
                }
            }
            for a in avert_scan.iter().chain(&plan.avertissements) {
                println!("Avertissement : {a}");
            }
            Ok(0)
        }
        Commande::Run {
            profil,
            simulation,
            journaux,
            sans_elevation,
        } => {
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let dossier = journaux.unwrap_or_else(|| {
                profil
                    .parent()
                    .map(|d| d.join("journaux"))
                    .unwrap_or_else(|| PathBuf::from("journaux"))
            });
            std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
            let interactif = !sans_elevation
                && std::io::stdin().is_terminal()
                && std::io::stdout().is_terminal();
            let options = OptionsLancement {
                interactif,
                coffre: secret::coffre_pour_profil(&p)?,
                autoriser_vss: true,
                distant: Some(Arc::new(syncrust_distant::Fabrique)),
                ..OptionsLancement::default()
            };
            let r = match lancer_avec_options(&p, simulation, &dossier, &options) {
                Ok(r) => r,
                // Élévation requise : relance élevée seulement dans une console
                // interactive (jamais en tâche planifiée ni via le serveur MCP).
                Err(Erreur::ElevationRequise(m)) if interactif => {
                    eprintln!("{m}");
                    return elevation::relancer_elevee();
                }
                Err(e) => return Err(e.to_string()),
            };
            println!(
                "Copies : {}  Suppressions : {}  Dossiers créés : {}  Versions : {}  Erreurs : {}  Conflits : {}{}",
                r.copies, r.suppressions, r.dossiers_crees, r.versions_creees, r.erreurs.len(), r.conflits.len(),
                if simulation { "  (simulation)" } else { "" }
            );
            if r.reprises + r.reconnexions + r.dates_non_posees + r.cles_hote_memorisees > 0 {
                println!(
                    "Distant : {} reprise(s) ({} octet(s) repris), {} reconnexion(s), {} date(s) non posée(s), {} clé(s) d'hôte mémorisée(s)",
                    r.reprises, r.octets_repris, r.reconnexions, r.dates_non_posees, r.cles_hote_memorisees
                );
            }
            if let Some(a) = &r.abandon {
                eprintln!("{a}");
            }
            Ok(code_retour(&r))
        }
    }
}
