//! `syncrust taches` (lot C) : liste, diagnostic et réparation des tâches
//! SyncRust du Planificateur (`docs/PLAN_v0.5.md` §5.2 et §5.3).
//!
//! Les tâches sans données SyncRust (étrangères) sont affichées mais jamais
//! modifiées ni supprimées. Les exécutions manquées sont signalées (P11) : le
//! rattrapage reste confié au Planificateur.

use crate::planifier::{
    absolu, cible, compte_tache, config, confirmer, console_interactive, donnees, planificateur,
};
use clap::Subcommand;
use std::path::PathBuf;
use syncrust_core::Profil;
use syncrust_planif::tache::gestion::{self, ProfilTache, TacheDiagnostiquee};
use syncrust_planif::tache::GenreTache;
use syncrust_planif::{CibleAction, DonneesSyncRust, EtatDiagnostic, Planificateur};

/// Actions de `syncrust taches` (défaut : `lister`).
#[derive(Subcommand, Debug)]
pub enum CommandeTaches {
    /// Liste les tâches et leur diagnostic.
    Lister,
    /// Vérifie les tâches et signale les exécutions manquées (code 1 si un
    /// problème est trouvé).
    Verifier,
    /// Réenregistre les tâches à mettre à jour ou au chemin obsolète.
    Reparer,
    /// Supprime les tâches orphelines (après confirmation).
    NettoyerOrphelines {
        #[arg(long)]
        oui: bool,
    },
    /// Lance la tâche d'un profil maintenant.
    Executer { profil: PathBuf },
}

/// Profil désigné par le `<Data>` d'une tâche, s'il est lisible.
fn charger(d: &DonneesSyncRust, c: &CibleAction) -> Option<Box<Profil>> {
    match gestion::charger_profil_tache(d, &c.exe) {
        ProfilTache::Trouve(p) => Some(p),
        _ => None,
    }
}

fn diagnostiquer(
    pl: &dyn Planificateur,
    dossier: &str,
    c: &CibleAction,
) -> Result<Vec<TacheDiagnostiquee>, String> {
    gestion::diagnostiquer_dossier(pl, dossier, c, &|d| {
        gestion::charger_profil_tache(d, &c.exe)
    })
    .map_err(|e| e.to_string())
}

fn nom_etat(e: EtatDiagnostic) -> &'static str {
    match e {
        EtatDiagnostic::Ok => "ok",
        EtatDiagnostic::Orpheline => "orpheline",
        EtatDiagnostic::AMettreAJour => "a_mettre_a_jour",
        EtatDiagnostic::Modifiee => "modifiee",
        EtatDiagnostic::CheminObsolete => "chemin_obsolete",
        EtatDiagnostic::AutreInstallation => "autre_installation",
        EtatDiagnostic::Illisible => "illisible",
        EtatDiagnostic::Desactivee => "desactivee",
        EtatDiagnostic::Etrangere => "etrangere",
    }
}

fn afficher(t: &TacheDiagnostiquee) {
    let d = |x: Option<chrono::DateTime<chrono::Local>>| {
        x.map_or_else(
            || "-".to_string(),
            |d| d.format("%d/%m/%Y %H:%M").to_string(),
        )
    };
    println!("{}", t.tache.chemin);
    println!(
        "  état : {} ({})",
        nom_etat(t.diagnostic.etat),
        t.diagnostic.message
    );
    println!(
        "  dernière exécution : {}  résultat : {}  prochaine : {}",
        d(t.tache.derniere_execution),
        t.tache
            .dernier_resultat
            .map_or_else(|| "-".to_string(), |r| r.to_string()),
        d(t.tache.prochaine_execution)
    );
}

/// Exécutions manquées de la tâche (profil retrouvé, historique de `data`).
fn manquees(t: &TacheDiagnostiquee, c: &CibleAction) -> Vec<chrono::DateTime<chrono::Local>> {
    let Some(d) = t.tache.donnees.as_ref() else {
        return Vec::new();
    };
    if t.diagnostic.etat == EtatDiagnostic::AutreInstallation {
        return Vec::new(); // Son historique est dans l'autre installation.
    }
    let (Some(p), Some(id), Ok(dossier)) = (charger(d, c), d.id.as_deref(), donnees()) else {
        return Vec::new();
    };
    let h = syncrust_core::historique::lire(&dossier, id).unwrap_or_default();
    gestion::manquees_du_profil(&p, t.enregistree, &h, chrono::Local::now()).unwrap_or_default()
}

/// `syncrust taches`.
pub fn executer(c: Option<CommandeTaches>) -> Result<i32, String> {
    let config = config()?;
    let dossier = config.planificateur.dossier.clone();
    let cible = cible()?;
    let pl = planificateur()?;
    match c.unwrap_or(CommandeTaches::Lister) {
        CommandeTaches::Lister => {
            let v = diagnostiquer(pl.as_ref(), &dossier, &cible)?;
            if v.is_empty() {
                println!("Aucune tâche dans {dossier}.");
            }
            v.iter().for_each(afficher);
            Ok(0)
        }
        CommandeTaches::Verifier => {
            let v = diagnostiquer(pl.as_ref(), &dossier, &cible)?;
            let mut probleme = false;
            for t in &v {
                afficher(t);
                if !matches!(
                    t.diagnostic.etat,
                    EtatDiagnostic::Ok
                        | EtatDiagnostic::Etrangere
                        | EtatDiagnostic::AutreInstallation
                ) {
                    probleme = true;
                }
                let m = manquees(t, &cible);
                if !m.is_empty() {
                    probleme = true;
                    let liste: Vec<String> = m
                        .iter()
                        .map(|d| d.format("%d/%m/%Y %H:%M").to_string())
                        .collect();
                    println!("  exécutions manquées : {}", liste.join(", "));
                }
            }
            Ok(i32::from(probleme))
        }
        CommandeTaches::Reparer => {
            let v = diagnostiquer(pl.as_ref(), &dossier, &cible)?;
            let (mut n, mut echecs) = (0, 0);
            for t in v.iter().filter(|t| {
                matches!(
                    t.diagnostic.etat,
                    EtatDiagnostic::AMettreAJour | EtatDiagnostic::CheminObsolete
                )
            }) {
                if t.tache
                    .donnees
                    .as_ref()
                    .is_some_and(|d| d.genre == GenreTache::Veille)
                {
                    println!("{} : relancer `syncrust veille installer`", t.tache.chemin);
                    continue;
                }
                let Some(p) = t.tache.donnees.as_ref().and_then(|d| charger(d, &cible)) else {
                    println!(
                        "{} : profil introuvable, tâche laissée telle quelle",
                        t.tache.chemin
                    );
                    continue;
                };
                let Some(chemin) = p.chemin_fichier.clone() else {
                    continue;
                };
                let chemin = absolu(&chemin).unwrap_or(chemin);
                let compte_profil = p
                    .planification
                    .as_ref()
                    .map(|x| x.compte)
                    .unwrap_or_default();
                println!("Réparation de {} :", t.tache.chemin);
                // Un profil en échec (mot de passe non saisi…) n'empêche pas de
                // réparer les autres.
                let prets = compte_tache(compte_profil).and_then(|c| {
                    let sid = syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())?;
                    Ok((c, sid))
                });
                let (compte, sid) = match prets {
                    Ok(x) => x,
                    Err(e) => {
                        echecs += 1;
                        println!("  échec : {e}");
                        continue;
                    }
                };
                let r = gestion::planifier(
                    pl.as_ref(),
                    &gestion::Demande {
                        profil: &p,
                        chemin_profil: &chemin,
                        config: Some(&config),
                        dossier: &dossier,
                        cible: &cible,
                        sid: &sid,
                        compte: &compte,
                        maintenant: chrono::Local::now().naive_local(),
                    },
                );
                drop(compte);
                match r {
                    Ok(x) => {
                        n += 1;
                        println!("  réenregistrée : {}", x.chemin);
                    }
                    Err(e) => {
                        echecs += 1;
                        println!("  échec : {e}");
                    }
                }
            }
            println!("{n} tâche(s) réparée(s), {echecs} en échec.");
            Ok(i32::from(echecs > 0))
        }
        CommandeTaches::NettoyerOrphelines { oui } => {
            let v = diagnostiquer(pl.as_ref(), &dossier, &cible)?;
            let orphelines: Vec<&TacheDiagnostiquee> = v
                .iter()
                .filter(|t| t.diagnostic.etat == EtatDiagnostic::Orpheline)
                .collect();
            if orphelines.is_empty() {
                println!("Aucune tâche orpheline.");
                return Ok(0);
            }
            orphelines.iter().for_each(|t| afficher(t));
            if !oui {
                if !console_interactive() {
                    return Err("confirmation requise : relancez avec --oui".into());
                }
                if !confirmer(&format!("Supprimer ces {} tâche(s) ?", orphelines.len()))? {
                    return Ok(0);
                }
            }
            for t in orphelines {
                pl.supprimer(&t.tache.chemin).map_err(|e| e.to_string())?;
                println!("Tâche supprimée : {}", t.tache.chemin);
            }
            pl.supprimer_dossier_si_vide(&dossier)
                .map_err(|e| e.to_string())?;
            Ok(0)
        }
        CommandeTaches::Executer { profil } => {
            let chemin = absolu(&profil)?;
            let p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
            let id =
                p.id.as_deref()
                    .ok_or("le profil n'a pas d'identifiant : il n'est pas planifié")?;
            let t = gestion::taches_du_profil(pl.as_ref(), &dossier, id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .next()
                .ok_or("aucune tâche pour ce profil (syncrust planifier)")?;
            pl.executer(&t.chemin).map_err(|e| e.to_string())?;
            println!("Tâche lancée : {}", t.chemin);
            Ok(0)
        }
    }
}
