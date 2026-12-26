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

/// Dernier journal d'un profil : le plus récent (horodatage, puis numéro),
/// `.jsonl` de préférence à son rendu `.log`. Même motif exact que la rotation :
/// le journal de `Photos_NAS` n'est pas celui de `Photos`.
fn dernier_journal(profil: &Profil, chemin: &Path) -> Result<PathBuf, String> {
    let dossier = dossier_journaux_profil(profil, chemin);
    let motif = rotation::Motif::nouveau(&profil.nom_fichier()).map_err(|e| e.to_string())?;
    let noms = lister_journaux(&dossier).map_err(|e| {
        format!(
            "dossier des journaux illisible ({}) : {e}",
            dossier.display()
        )
    })?;
    let choisi = noms
        .iter()
        .filter_map(|n| motif.analyser(n).map(|j| (j, n)))
        .max_by_key(|(j, _)| (j.horodatage.clone(), j.numero, j.extension == "jsonl"))
        .map(|(_, n)| n)
        .ok_or_else(|| format!("aucun journal pour ce profil dans {}", dossier.display()))?;
    Ok(dossier.join(choisi))
}

/// Ouvre la page dans le programme associé, SANS interpréteur de commandes : un
/// chemin qui contient `&`, `%` ou `^` n'est jamais interprété.
#[cfg(windows)]
fn ouvrir_navigateur(chemin: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verbe: Vec<u16> = "open\0".encode_utf16().collect();
    let fichier: Vec<u16> = chemin.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `verbe` et `fichier` sont des chaînes UTF-16 terminées par un zéro
    // qui vivent jusqu'à la fin de l'appel ; fenêtre parente, paramètres et
    // dossier nuls sont permis.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verbe.as_ptr(),
            fichier.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Documenté : une valeur supérieure à 32 indique la réussite.
    let code = r as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "ouverture de {} impossible (code Windows {code})",
            chemin.display()
        ))
    }
}

#[cfg(not(windows))]
fn ouvrir_navigateur(chemin: &Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(chemin)
        .status()
        .map(|_| ())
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

#[cfg(test)]
mod tests {
    use super::*;
    use syncrust_core::Mode;

    #[test]
    fn dernier_journal_d_un_profil_pas_d_un_homonyme() {
        let d = tempfile::tempdir().unwrap();
        let journaux = d.path().join("journaux");
        std::fs::create_dir_all(&journaux).unwrap();
        for n in [
            "Photos_20260101-000000.jsonl",
            "Photos_20260101-000000.log",
            "Photos_20260101-000000_2.jsonl",
            "Photos_20260101-000000_10.jsonl",
            "Photos_20260101-000000_10.log",
            "Photos_NAS_20270101-000000.jsonl",
            "Photos_ancien.log",
        ] {
            std::fs::write(journaux.join(n), "").unwrap();
        }
        let chemin = d.path().join("p.toml");
        let dernier = |nom: &str| {
            let p = Profil::nouveau(nom, "g", "d", Mode::Miroir);
            dernier_journal(&p, &chemin).map(|c| c.file_name().unwrap().to_owned())
        };
        assert_eq!(
            dernier("Photos").unwrap(),
            "Photos_20260101-000000_10.jsonl"
        );
        assert_eq!(
            dernier("Photos_NAS").unwrap(),
            "Photos_NAS_20270101-000000.jsonl"
        );
        assert!(dernier("Phot").is_err());
    }
}
