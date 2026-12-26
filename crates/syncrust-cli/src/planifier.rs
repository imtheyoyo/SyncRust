//! `syncrust planifier` et `syncrust deplanifier` (lot C) : tâche du
//! Planificateur de tâches de Windows d'un profil (`docs/PLAN_v0.5.md` §5.2).
//!
//! - L'identifiant du profil (`id`) est inséré textuellement en tête du
//!   fichier, après confirmation ou avec `--oui` (P7).
//! - Un profil qui cite des secrets d'un coffre à mot de passe maître est
//!   refusé (P8).
//! - Mode `mot_de_passe` : le mot de passe Windows est saisi sans écho, passé
//!   au Planificateur puis effacé ; il n'existe aucune option pour le donner
//!   sur la ligne de commande.

use clap::{Args, ValueEnum};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use syncrust_core::secrets::Zeroizing;
use syncrust_core::{CompteProfil, ConfigGlobale, Profil};
use syncrust_planif::tache::gestion;
use syncrust_planif::{CibleAction, CompteTache, FormeAction, Planificateur};

/// Compte de la tâche.
#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum CompteArg {
    /// Seulement quand l'utilisateur est connecté.
    Connecte,
    /// Connecté ou non, mot de passe Windows saisi sans écho (jamais stocké).
    MotDePasse,
    /// Connecté ou non, sans mot de passe (S4U).
    SansMotDePasse,
}

impl From<CompteArg> for CompteProfil {
    fn from(c: CompteArg) -> Self {
        match c {
            CompteArg::Connecte => CompteProfil::Connecte,
            CompteArg::MotDePasse => CompteProfil::MotDePasse,
            CompteArg::SansMotDePasse => CompteProfil::SansMotDePasse,
        }
    }
}

/// Arguments de `syncrust planifier`.
#[derive(Args, Debug)]
pub struct ArgsPlanifier {
    pub profil: PathBuf,
    /// Compte de la tâche (défaut : `[planification] compte` du profil).
    #[arg(long, value_enum)]
    pub compte: Option<CompteArg>,
    /// Affiche le XML de la tâche sans l'enregistrer (le profil n'est pas
    /// modifié).
    #[arg(long)]
    pub xml: bool,
    /// Ajoute l'identifiant au profil sans demander confirmation.
    #[arg(long)]
    pub oui: bool,
}

/// Identifiant fictif pour `planifier --xml` d'un profil sans `id`.
const ID_APERCU: &str = "00000000-0000-4000-8000-000000000000";

pub(crate) fn console_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Question oui/non dans la console (défaut : non).
pub(crate) fn confirmer(question: &str) -> Result<bool, String> {
    print!("{question} [o/N] ");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut r = String::new();
    std::io::stdin()
        .read_line(&mut r)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        r.trim().to_lowercase().as_str(),
        "o" | "oui" | "y" | "yes"
    ))
}

/// Chemin absolu (sans préfixe `\\?\`) d'un fichier existant.
pub(crate) fn absolu(p: &Path) -> Result<PathBuf, String> {
    let c = p
        .canonicalize()
        .map_err(|e| format!("{} : {e}", p.display()))?;
    let t = c.to_string_lossy();
    Ok(match t.strip_prefix(r"\\?\") {
        Some(r) if !r.starts_with("UNC\\") => PathBuf::from(r),
        Some(r) => PathBuf::from(format!(r"\\{}", &r[4..])),
        None => c,
    })
}

/// Dossier des données portables (`data` à côté de l'exécutable).
pub(crate) fn donnees() -> Result<PathBuf, String> {
    syncrust_core::secrets::dossier_donnees()
        .ok_or_else(|| "dossier de l'exécutable introuvable".to_string())
}

/// Configuration globale (`data\syncrust.toml`, facultative).
pub(crate) fn config() -> Result<ConfigGlobale, String> {
    ConfigGlobale::charger(&donnees()?).map_err(|e| e.to_string())
}

/// Action des tâches : `syncrustw.exe` à côté de l'exécutable courant (à
/// défaut, l'exécutable courant lui-même).
pub(crate) fn cible() -> Result<CibleAction, String> {
    cible_avec(FormeAction::Cli {
        journaux: None,
        donnees: None,
    })
}

/// Comme [`cible`], pour la forme d'action `forme`.
pub(crate) fn cible_avec(forme: FormeAction) -> Result<CibleAction, String> {
    let courant = std::env::current_exe().map_err(|e| e.to_string())?;
    let courant = absolu(&courant).unwrap_or(courant);
    let dossier = courant
        .parent()
        .ok_or("dossier de l'exécutable introuvable")?
        .to_path_buf();
    let w = dossier.join(if cfg!(windows) {
        "syncrustw.exe"
    } else {
        "syncrustw"
    });
    Ok(CibleAction {
        exe: if w.exists() { w } else { courant },
        dossier_travail: dossier,
        forme,
    })
}

/// Planificateur de tâches de Windows.
pub(crate) fn planificateur() -> Result<Box<dyn Planificateur>, String> {
    #[cfg(windows)]
    {
        syncrust_planif::tache::PlanificateurWindows::connecter()
            .map(|p| Box::new(p) as Box<dyn Planificateur>)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("le Planificateur de tâches n'existe que sous Windows".into())
    }
}

/// Compte d'enregistrement ; le mot de passe Windows est saisi sans écho.
pub(crate) fn compte_tache(c: CompteProfil) -> Result<CompteTache, String> {
    Ok(match c {
        CompteProfil::Connecte => CompteTache::Connecte,
        CompteProfil::SansMotDePasse => CompteTache::SansMotDePasse,
        CompteProfil::MotDePasse => {
            if !console_interactive() {
                return Err(
                    "le compte mot_de_passe exige une saisie dans une console interactive".into(),
                );
            }
            let m = rpassword::prompt_password(
                "Mot de passe Windows de votre compte (jamais enregistré par SyncRust) : ",
            )
            .map(Zeroizing::new)
            .map_err(|e| format!("saisie impossible : {e}"))?;
            if m.is_empty() {
                return Err("mot de passe Windows vide".into());
            }
            CompteTache::MotDePasse { mot_de_passe: m }
        }
    })
}

/// Écrit `texte` à la place de `chemin` (temporaire puis renommage).
fn ecrire_atomique(chemin: &Path, texte: &str) -> Result<(), String> {
    let tmp = chemin.with_extension("toml.syncrust.tmp");
    std::fs::write(&tmp, texte)
        .and_then(|_| std::fs::rename(&tmp, chemin))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{} : {e}", chemin.display())
        })
}

/// Ajoute un identifiant au profil s'il n'en a pas (P7) ; rend le profil
/// chargé.
fn profil_avec_id(chemin: &Path, oui: bool) -> Result<Profil, String> {
    let p = Profil::charger(chemin).map_err(|e| e.to_string())?;
    if p.id.is_some() {
        return Ok(p);
    }
    if !oui {
        if !console_interactive() {
            return Err(
                "le profil n'a pas d'identifiant (clé « id ») : relancez avec --oui \
                        pour l'ajouter en tête du fichier"
                    .into(),
            );
        }
        if !confirmer(&format!(
            "Le profil {} n'a pas d'identifiant. L'ajouter en tête du fichier (commentaires \
             conservés) ?",
            chemin.display()
        ))? {
            return Err("planification abandonnée : identifiant non ajouté".into());
        }
    }
    let texte = std::fs::read_to_string(chemin).map_err(|e| e.to_string())?;
    let (nouveau, id) = syncrust_core::inserer_id(&texte).map_err(|e| e.to_string())?;
    ecrire_atomique(chemin, &nouveau)?;
    println!("Identifiant ajouté au profil : {id}");
    Profil::charger(chemin).map_err(|e| e.to_string())
}

/// `syncrust planifier`.
pub fn planifier(a: ArgsPlanifier) -> Result<i32, String> {
    let chemin = absolu(&a.profil)?;
    let config = config()?;
    let cible = cible()?;
    let maintenant = chrono::Local::now().naive_local();
    if a.xml {
        let mut p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
        if p.id.is_none() {
            p.id = Some(ID_APERCU.into());
        }
        if let (Some(c), Some(pl)) = (a.compte, p.planification.as_mut()) {
            pl.compte = c.into();
        }
        let sid = syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())?;
        let xml =
            syncrust_planif::generer_xml(&p, &chemin, &cible, &sid).map_err(|e| e.to_string())?;
        print!("{xml}");
        return Ok(0);
    }
    // Contrôles complets avant toute modification du profil (id fictif au
    // besoin) : section, cohérence, secrets (P8), dates passées.
    let apercu = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    let pl = apercu
        .planification
        .as_ref()
        .ok_or("le profil n'a pas de section [planification]")?;
    let compte_profil = a.compte.map(CompteProfil::from).unwrap_or(pl.compte);
    let sid = syncrust_planif::utilisateur_sid().map_err(|e| e.to_string())?;
    let mut essai = apercu.clone();
    if essai.id.is_none() {
        essai.id = Some(ID_APERCU.into());
    }
    gestion::preparer(&gestion::Demande {
        profil: &essai,
        chemin_profil: &chemin,
        config: Some(&config),
        dossier: &config.planificateur.dossier,
        cible: &cible,
        sid: &sid,
        compte: &CompteTache::Connecte,
        maintenant,
    })
    .map_err(|e| e.to_string())?;
    if compte_profil != pl.compte {
        println!(
            "Attention : le compte demandé diffère de [planification] compte ; `syncrust taches` \
             signalera la tâche « modifiee » tant que le profil n'est pas aligné."
        );
    }
    let planificateur = planificateur()?;
    let p = profil_avec_id(&chemin, a.oui)?;
    let compte = compte_tache(compte_profil)?;
    let t = gestion::planifier(
        planificateur.as_ref(),
        &gestion::Demande {
            profil: &p,
            chemin_profil: &chemin,
            config: Some(&config),
            dossier: &config.planificateur.dossier,
            cible: &cible,
            sid: &sid,
            compte: &compte,
            maintenant,
        },
    )
    .map_err(|e| e.to_string())?;
    drop(compte);
    println!("Tâche enregistrée : {}", t.chemin);
    if let Some(pl) = &p.planification {
        println!(
            "Calendrier : {}",
            syncrust_planif::tache::resume_calendrier(pl)
        );
    }
    match t.prochaine_execution {
        Some(d) => println!("Prochaine exécution : {}", d.format("%d/%m/%Y %H:%M")),
        None => println!("Prochaine exécution : aucune annoncée"),
    }
    for a in p.avertissements_v05() {
        println!("Avertissement : {a}");
    }
    Ok(0)
}

/// `syncrust deplanifier`.
pub fn deplanifier(profil: PathBuf) -> Result<i32, String> {
    let chemin = absolu(&profil)?;
    let p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    let id =
        p.id.as_deref()
            .ok_or("le profil n'a pas d'identifiant : aucune tâche à supprimer")?;
    let config = config()?;
    let planificateur = planificateur()?;
    let supprimees = gestion::deplanifier(
        planificateur.as_ref(),
        &config.planificateur.dossier,
        id,
        &chemin,
    )
    .map_err(|e| e.to_string())?;
    if supprimees.is_empty() {
        println!("Aucune tâche pour ce profil.");
    }
    for c in supprimees {
        println!("Tâche supprimée : {c}");
    }
    Ok(0)
}
