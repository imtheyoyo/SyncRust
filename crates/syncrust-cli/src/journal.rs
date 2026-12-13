//! `syncrust journal` : lecture d'un journal (`.jsonl` ou ancien `.log`) et
//! rotation à la demande (`docs/PLAN_v0.5.md` §4.4 et §4.5).

use clap::{Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use syncrust_core::journal::{
    dossier_journaux_profil, lire_journal, lister_journaux, rotation, JournalLu,
};
use syncrust_core::Profil;

/// Format de sortie.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum FormatJournal {
    Texte,
    Html,
    Json,
    Resume,
}

/// Actions de `syncrust journal`.
#[derive(Subcommand, Debug)]
pub enum CommandeJournal {
    /// Applique la rotation des journaux d'un profil.
    Purger { profil: PathBuf },
}

fn est_profil(c: &Path) -> bool {
    c.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

/// Dernier journal (`.jsonl` de préférence, sinon `.log`) d'un profil.
fn dernier_journal(profil: &Profil, chemin: &Path) -> Result<PathBuf, String> {
    let dossier = dossier_journaux_profil(profil, chemin);
    let base = format!("{}_", profil.nom_fichier());
    let noms = lister_journaux(&dossier).map_err(|e| {
        format!(
            "dossier des journaux illisible ({}) : {e}",
            dossier.display()
        )
    })?;
    let choisi = noms
        .iter()
        .filter(|n| n.starts_with(&base))
        // Tri sur le nom sans extension : un `.log` plus récent l'emporte.
        .max_by_key(|n| {
            n.rsplit_once('.')
                .map_or(n.to_string(), |(a, _)| a.to_string())
        })
        .ok_or_else(|| format!("aucun journal pour ce profil dans {}", dossier.display()))?;
    Ok(dossier.join(choisi))
}

fn ouvrir_navigateur(chemin: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let r = std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(chemin)
        .status();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(chemin).status();
    r.map(|_| ())
        .map_err(|e| format!("ouverture impossible : {e}"))
}

fn sortie(j: &JournalLu, format: FormatJournal) -> Result<String, String> {
    Ok(match format {
        FormatJournal::Texte => j.en_texte(),
        FormatJournal::Html => j.en_html().map_err(|e| e.to_string())?,
        FormatJournal::Json => {
            serde_json::to_string_pretty(&j.en_json()).map_err(|e| e.to_string())? + "\n"
        }
        FormatJournal::Resume => j.resume(),
    })
}

/// `syncrust journal`.
pub fn executer(
    action: Option<CommandeJournal>,
    cible: Option<PathBuf>,
    format: FormatJournal,
    ouvrir: bool,
) -> Result<i32, String> {
    if let Some(CommandeJournal::Purger { profil }) = action {
        let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
        let oj = &p.journal;
        if oj.garder_nombre == 0 && oj.garder_jours == 0 {
            println!("Aucune rotation configurée (garder_nombre et garder_jours valent 0).");
            return Ok(0);
        }
        let dossier = dossier_journaux_profil(&p, &profil);
        if !dossier.is_dir() {
            println!("Aucun dossier de journaux : {}", dossier.display());
            return Ok(0);
        }
        let (supprimes, avert) = rotation::appliquer(
            &dossier,
            &p.nom_fichier(),
            oj.garder_nombre,
            oj.garder_jours,
            None,
        )
        .map_err(|e| e.to_string())?;
        for f in &supprimes {
            println!("Supprimé : {}", f.display());
        }
        for a in &avert {
            eprintln!("AVERTISSEMENT : {a}");
        }
        println!("{} fichier(s) supprimé(s).", supprimes.len());
        return Ok(if avert.is_empty() { 0 } else { 1 });
    }
    let cible = cible.ok_or("indiquez un fichier, un dossier ou un profil")?;
    let fichier = if cible.is_dir() {
        for n in lister_journaux(&cible).map_err(|e| e.to_string())? {
            println!("{n}");
        }
        return Ok(0);
    } else if est_profil(&cible) {
        let p = Profil::charger(&cible).map_err(|e| e.to_string())?;
        dernier_journal(&p, &cible)?
    } else {
        cible
    };
    let j = lire_journal(&fichier).map_err(|e| format!("{} : {e}", fichier.display()))?;
    if ouvrir {
        let page = j.en_html().map_err(|e| e.to_string())?;
        let nom = fichier
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "journal".into());
        let tmp = std::env::temp_dir().join(format!("syncrust_{nom}.html"));
        std::fs::write(&tmp, page).map_err(|e| e.to_string())?;
        ouvrir_navigateur(&tmp)?;
        return Ok(0);
    }
    print!("{}", sortie(&j, format)?);
    Ok(0)
}
