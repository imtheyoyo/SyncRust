//! Ligne de commande de SyncRust, en bibliothèque (v0.5, P2).
//!
//! Deux binaires l'utilisent : `syncrust` (console) et `syncrustw`
//! (sous-système Windows, sans console, pour les tâches planifiées et la
//! veille). Voir [`principal`].

mod annulation;
mod elevation;
mod hote;
pub mod journal;
pub mod notifications;
pub mod planifier;
mod secret;
pub mod taches;
pub mod veille;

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
        /// Origine de l'exécution : manuel (défaut), planificateur, periodique,
        /// ouverture_session, fichiers=gauche|droite, peripherique=<lettre>,
        /// raccourci=<touches>, programme=demarrage|arret:<nom>.
        #[arg(long, value_parser = syncrust_core::Declenchement::depuis_argument)]
        declencheur: Option<syncrust_core::Declenchement>,
        /// Dossier des données (défaut : `data` à côté de l'exécutable).
        #[arg(long)]
        donnees: Option<PathBuf>,
        /// Durée maximale en minutes (défaut : `[planification] duree_max_min`
        /// du profil ; 0 = illimitée).
        #[arg(long)]
        duree_max: Option<u32>,
        /// Exécution interactive sans console (déclencheur `interactif` de la
        /// veille) : la relance en administrateur (invite UAC) est permise.
        #[arg(long, conflicts_with = "sans_elevation")]
        interactif: bool,
    },
    /// Enregistre la tâche planifiée d'un profil (Planificateur de tâches).
    Planifier(planifier::ArgsPlanifier),
    /// Supprime la tâche planifiée d'un profil.
    Deplanifier { profil: PathBuf },
    /// Liste, vérifie et répare les tâches planifiées de SyncRust.
    Taches {
        #[command(subcommand)]
        action: Option<taches::CommandeTaches>,
    },
    /// Surveille les déclencheurs internes des profils (résident).
    Veille {
        /// Motifs des profils surveillés (défaut : `[veille] profils`).
        #[arg(long)]
        profils: Vec<String>,
        /// Dossier des données (défaut : `data` à côté de l'exécutable).
        #[arg(long, global = true)]
        donnees: Option<PathBuf>,
        #[command(subcommand)]
        action: Option<veille::CommandeVeille>,
    },
    /// Lit un journal (`.jsonl` ou `.log`) ou applique la rotation.
    #[command(args_conflicts_with_subcommands = true)]
    Journal {
        #[command(subcommand)]
        action: Option<journal::CommandeJournal>,
        /// Fichier, dossier ou profil.
        cible: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "texte")]
        format: journal::FormatJournal,
        /// Ouvre le rendu HTML dans le navigateur.
        #[arg(long)]
        ouvrir: bool,
    },
    /// Notifications : essai, inscription de l'identifiant des toasts.
    Notifications {
        #[command(subcommand)]
        action: notifications::CommandeNotifications,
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
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            let affichage = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            if binaire == Binaire::SansConsole && !affichage {
                journal_de_lancement(None, &e.to_string());
            }
            e.exit();
        }
    };
    let donnees = match &cli.commande {
        Commande::Run { donnees, .. } | Commande::Veille { donnees, .. } => donnees.clone(),
        _ => None,
    };
    match executer(cli) {
        Ok(code) => ExitCode::from(code as u8),
        Err(m) => {
            if binaire == Binaire::SansConsole {
                journal_de_lancement(donnees, &m);
            }
            eprintln!("Erreur : {m}");
            ExitCode::from(2)
        }
    }
}

/// `syncrustw.exe` n'a pas de console : une erreur survenue avant le journal
/// du profil (ligne de commande, profil illisible…) est écrite dans
/// `<données>\journaux\lancement_AAAAMMJJ-HHMMSS.jsonl` (au mieux).
fn journal_de_lancement(donnees: Option<PathBuf>, message: &str) {
    use syncrust_core::journal::{formater_compact, Entete, Fin, Journal};
    let Some(dossier) = donnees.or_else(syncrust_core::secrets::dossier_donnees) else {
        return;
    };
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let entete = Entete::nouveau(
        "lancement",
        None,
        "",
        false,
        syncrust_core::Declenchement::default(),
    );
    let Ok(mut j) = Journal::ouvrir(
        &dossier.join("journaux"),
        "lancement",
        &formater_compact(&chrono::Local::now()),
        entete,
        &syncrust_core::OptionsJournal {
            html: false,
            ..Default::default()
        },
    ) else {
        return;
    };
    j.info(&format!(
        "syncrustw {}",
        elevation::ligne_de_commande(&arguments)
    ));
    j.erreur(message.trim_end());
    let _ = j.terminer(Fin::nouveau(2, 0, serde_json::Value::Null));
}

fn executer(cli: Cli) -> Result<i32, String> {
    match cli.commande {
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
        Commande::Planifier(a) => planifier::planifier(a),
        Commande::Deplanifier { profil } => planifier::deplanifier(profil),
        Commande::Taches { action } => taches::executer(action),
        Commande::Veille {
            profils,
            donnees,
            action,
        } => veille::executer(profils, donnees, action),
        Commande::Journal {
            action,
            cible,
            format,
            ouvrir,
        } => journal::executer(action, cible, format, ouvrir),
        Commande::Notifications { action } => notifications::executer(action),
        Commande::Run {
            profil,
            simulation,
            journaux,
            sans_elevation,
            declencheur,
            donnees,
            duree_max,
            interactif: interactif_force,
        } => {
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let dossier = journaux.unwrap_or_else(|| {
                profil
                    .parent()
                    .map(|d| d.join("journaux"))
                    .unwrap_or_else(|| PathBuf::from("journaux"))
            });
            std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
            // `--interactif` : déclencheur interactif de la veille (§5.5),
            // sans console mais avec invite UAC permise.
            let interactif = interactif_force
                || (!sans_elevation
                    && std::io::stdin().is_terminal()
                    && std::io::stdout().is_terminal());
            let declencheur = declencheur.unwrap_or_default();
            // Données portables : `--donnees`, sinon `data` à côté de l'exécutable.
            let dossier_donnees = donnees.or_else(syncrust_core::secrets::dossier_donnees);
            // Illisible : l'exécution a lieu avec les valeurs par défaut.
            let mut avertissements = Vec::new();
            let config = dossier_donnees.as_ref().map(|d| {
                let (c, avert) = syncrust_core::ConfigGlobale::charger_ou_defaut(d);
                avertissements.extend(avert);
                Arc::new(c)
            });
            for a in &avertissements {
                eprintln!("Avertissement : {a}");
            }
            // Durée maximale : `--duree-max`, sinon `[planification] duree_max_min`.
            let minutes = duree_max.unwrap_or_else(|| {
                p.planification
                    .as_ref()
                    .map(|pl| pl.duree_max_min)
                    .unwrap_or(0)
            });
            let echeance = (minutes > 0).then(|| {
                std::time::Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60)
            });
            let coffre = secret::coffre_pour_profil(&p)?;
            // Notifications (lot D) : canaux du profil, aucune restriction.
            let notificateur = notifications::notificateur(
                &p,
                dossier_donnees.as_deref(),
                config.clone().unwrap_or_default(),
                coffre.clone(),
            );
            let manuelle = declencheur == syncrust_core::Declenchement::Manuel && !simulation;
            let donnees_veille = dossier_donnees.clone();
            let options = OptionsLancement {
                interactif,
                coffre,
                notificateur,
                autoriser_vss: true,
                distant: Some(Arc::new(syncrust_distant::Fabrique)),
                dossier_donnees,
                config,
                declencheur,
                avertissements,
                echeance,
                // Ctrl+C : arrêt entre deux actions, code 3 (§5.7).
                annulation: Some(annulation::drapeau_ctrl_c()),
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
            // Lancée à la main sur ces disques : la veille les accepte désormais.
            if let Some(d) = donnees_veille.filter(|_| manuelle && r.abandon.is_none()) {
                match syncrust_planif::veille::volumes::confirmer_execution(&d, &p, &profil) {
                    Ok(true) => {
                        println!("Veille : disque(s) de cette exécution désormais attendu(s)")
                    }
                    Ok(false) => {}
                    Err(e) => eprintln!("Avertissement : volumes attendus non mis à jour : {e}"),
                }
            }
            Ok(code_retour(&r))
        }
    }
}
