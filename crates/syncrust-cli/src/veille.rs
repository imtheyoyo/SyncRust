//! `syncrust veille` : résident qui surveille les déclencheurs internes des
//! profils (`docs/PLAN_v0.5.md` §5.4 et §5.6).
//!
//! - `syncrust veille [--profils <motif>]… [--donnees <dossier>]` : démarre la
//!   veille (une seule par dossier de données et par session) et rend la main
//!   à son arrêt ;
//! - `syncrust veille arreter` : demande l'arrêt de la veille en cours ;
//! - `syncrust veille etat` : affiche `data\veille\etat.json` ;
//! - `syncrust veille installer [--xml]` : crée la tâche `\SyncRust\Veille`,
//!   qui lance `syncrustw.exe veille` à l'ouverture de session de
//!   l'utilisateur ; `syncrust veille desinstaller` la supprime.

use crate::planifier::{absolu, cible, cible_avec, config, planificateur};
use clap::Subcommand;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::Erreur;
use syncrust_planif::tache::{chemin_tache_veille, generer_xml_veille, gestion};
use syncrust_planif::veille::executant::exe_enfant;
use syncrust_planif::veille::instance::signaler_arret;
use syncrust_planif::veille::service::{
    executer_veille, lire_etat, resumer, veille_active, IssueService, OptionsService,
};
use syncrust_planif::veille::suivi::AccesTaches;
use syncrust_planif::FormeAction;

/// Actions de `syncrust veille` (sans action : démarre la veille).
#[derive(Subcommand, Debug)]
pub enum CommandeVeille {
    /// Arrête la veille en cours (événement nommé).
    Arreter,
    /// Affiche l'état de la veille (`data\veille\etat.json`).
    Etat,
    /// Crée la tâche `\SyncRust\Veille` (ouverture de session).
    Installer {
        /// Affiche le XML de la tâche sans l'enregistrer.
        #[arg(long)]
        xml: bool,
    },
    /// Supprime la tâche `\SyncRust\Veille`.
    Desinstaller,
}

/// Dossier des données : `--donnees`, sinon `data` à côté de l'exécutable.
fn dossier_donnees(donnees: Option<PathBuf>) -> Result<PathBuf, String> {
    let d = donnees
        .or_else(syncrust_core::secrets::dossier_donnees)
        .ok_or("dossier des données introuvable (option --donnees)")?;
    Ok(std::path::absolute(&d).unwrap_or(d))
}

/// Accès aux tâches planifiées pour le signalement des exécutions manquées
/// (Windows seulement). Les tâches de profil utilisent toujours les données
/// par défaut (`data` à côté de l'exécutable).
fn acces_taches() -> Option<AccesTaches> {
    if !cfg!(windows) {
        return None;
    }
    Some(AccesTaches {
        connecter: Arc::new(|| planificateur().map_err(Erreur::Planification)),
        donnees: syncrust_core::secrets::dossier_donnees()?,
        exe: cible().ok()?.exe,
    })
}

/// `syncrust veille installer` : `explicite` : `--donnees` donné par
/// l'utilisateur, recopié dans l'action seulement s'il diffère du défaut.
fn installer(donnees: &Path, explicite: bool, xml: bool) -> Result<i32, String> {
    let defaut = syncrust_core::secrets::dossier_donnees();
    let canonique = |p: &Path| absolu(p).unwrap_or_else(|_| p.to_path_buf());
    let autre = explicite
        && defaut
            .as_deref()
            .is_none_or(|d| canonique(d) != canonique(donnees));
    let c = cible_avec(FormeAction::Veille {
        donnees: autre.then(|| donnees.to_path_buf()),
    })?;
    let sid = syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())?;
    if xml {
        print!(
            "{}",
            generer_xml_veille(&c, &sid).map_err(|e| e.to_string())?
        );
        return Ok(0);
    }
    let dossier = config()?.planificateur.dossier;
    let pl = planificateur()?;
    let t = gestion::installer_veille(
        pl.as_ref(),
        &dossier,
        &c,
        &sid,
        chrono::Local::now().naive_local(),
    )
    .map_err(|e| {
        let e = e.to_string();
        if e.contains("accès refusé") {
            format!(
                "{e}. Windows peut réserver les tâches d'ouverture de session aux \
                 administrateurs : lancez une fois cette commande depuis une console « Exécuter \
                 en tant qu'administrateur » de votre compte"
            )
        } else {
            e
        }
    })?;
    println!("Tâche enregistrée : {}", t.chemin);
    println!(
        "La veille démarrera à la prochaine ouverture de session (tout de suite : \
         `syncrustw veille`)."
    );
    if !c
        .exe
        .file_stem()
        .is_some_and(|n| n.eq_ignore_ascii_case("syncrustw"))
    {
        println!(
            "Attention : syncrustw.exe est absent du dossier de SyncRust ; une fenêtre de console \
             restera ouverte pendant la veille."
        );
    }
    Ok(0)
}

/// `syncrust veille desinstaller`. Une veille en cours n'est pas arrêtée.
fn desinstaller() -> Result<i32, String> {
    let dossier = config()?.planificateur.dossier;
    let sid = syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())?;
    let pl = planificateur()?;
    match gestion::desinstaller_veille(pl.as_ref(), &dossier, &sid).map_err(|e| e.to_string())? {
        Some(chemin) => println!(
            "Tâche supprimée : {chemin} (une veille en cours continue : syncrust veille arreter)."
        ),
        None => println!(
            "Aucune tâche {}.",
            chemin_tache_veille(&dossier).map_err(|e| e.to_string())?
        ),
    }
    Ok(0)
}

/// `syncrust veille`.
pub fn executer(
    profils: Vec<String>,
    donnees: Option<PathBuf>,
    c: Option<CommandeVeille>,
) -> Result<i32, String> {
    let explicite = donnees.is_some();
    let donnees = dossier_donnees(donnees)?;
    if c.is_some() && !profils.is_empty() {
        return Err(
            "--profils ne vaut que pour démarrer la veille ; pour la tâche d'ouverture de \
             session, utilisez [veille] profils dans data\\syncrust.toml"
                .into(),
        );
    }
    match c {
        None => {
            // Motifs relatifs au dossier de l'exécutable, c'est-à-dire le
            // parent de `data` (portable).
            let base = donnees
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let o = OptionsService {
                donnees: donnees.clone(),
                base,
                motifs: (!profils.is_empty()).then_some(profils),
                exe_enfant: exe_enfant().map_err(|e| e.to_string())?,
                donnees_enfant: explicite.then(|| donnees.clone()),
                avis: Some(Arc::new(crate::notifications::afficher_avis)),
                taches: acces_taches(),
            };
            match executer_veille(o).map_err(|e| e.to_string())? {
                IssueService::Arretee => Ok(0),
                IssueService::DejaEnCours => Err(
                    "une veille est déjà en cours pour ce dossier de données (syncrust veille \
                     arreter pour l'arrêter)"
                        .into(),
                ),
            }
        }
        Some(CommandeVeille::Arreter) => {
            if signaler_arret(&donnees).map_err(|e| e.to_string())? {
                println!("Arrêt de la veille demandé.");
                Ok(0)
            } else {
                println!("Aucune veille en cours.");
                Ok(1)
            }
        }
        Some(CommandeVeille::Etat) => {
            let active = veille_active(&donnees).map_err(|e| e.to_string())?;
            match lire_etat(&donnees).map_err(|e| e.to_string())? {
                Some(f) => {
                    print!("{}", resumer(&f, active && f.active));
                    Ok(0)
                }
                None => {
                    println!("Aucune veille en cours (aucun état enregistré).");
                    Ok(1)
                }
            }
        }
        Some(CommandeVeille::Installer { xml }) => installer(&donnees, explicite, xml),
        Some(CommandeVeille::Desinstaller) => desinstaller(),
    }
}
