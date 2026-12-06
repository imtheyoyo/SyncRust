//! Ligne de commande de SyncRust.

use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::process::ExitCode;
use syncrust_core::{
    code_retour, developper_profil_verifie, lancer, planifier, scanner_profil, Action, Contexte,
    Etat, Mode, Profil,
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

fn main() -> ExitCode {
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
        Commande::Plan { profil } => {
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let p = developper_profil_verifie(&p, &Contexte::depuis_profil(&p))
                .map_err(|e| e.to_string())?;
            let (g, d) = scanner_profil(&p).map_err(|e| e.to_string())?;
            let base = Etat::charger(&p).map_err(|e| e.to_string())?;
            let plan = planifier(&p, &g, &d, base.as_ref());
            for a in &plan.actions {
                match a {
                    Action::CopierGaucheVersDroite(c) => println!("G->D  {c}"),
                    Action::CopierDroiteVersGauche(c) => println!("D->G  {c}"),
                    Action::SupprimerGauche(c) => println!("SUPPR G  {c}"),
                    Action::SupprimerDroite(c) => println!("SUPPR D  {c}"),
                    Action::CreerDossierGauche(c) => println!("DOSSIER G  {c}"),
                    Action::CreerDossierDroite(c) => println!("DOSSIER D  {c}"),
                    Action::Conflit(c, r) => println!("CONFLIT  {c} ({r})"),
                }
            }
            for a in &plan.avertissements {
                println!("Avertissement : {a}");
            }
            Ok(0)
        }
        Commande::Run {
            profil,
            simulation,
            journaux,
        } => {
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let dossier = journaux.unwrap_or_else(|| {
                profil
                    .parent()
                    .map(|d| d.join("journaux"))
                    .unwrap_or_else(|| PathBuf::from("journaux"))
            });
            std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
            let r = lancer(&p, simulation, &dossier).map_err(|e| e.to_string())?;
            println!(
                "Copies : {}  Suppressions : {}  Dossiers créés : {}  Versions : {}  Erreurs : {}  Conflits : {}{}",
                r.copies, r.suppressions, r.dossiers_crees, r.versions_creees, r.erreurs.len(), r.conflits.len(),
                if simulation { "  (simulation)" } else { "" }
            );
            if let Some(a) = &r.abandon {
                eprintln!("{a}");
            }
            Ok(code_retour(&r))
        }
    }
}
