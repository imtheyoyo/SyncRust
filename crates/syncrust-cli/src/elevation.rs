//! Relance élevée de la CLI (UAC).
//!
//! Quand un profil demande `elevation = "toujours"` et que le processus n'est pas
//! élevé, la CLI relance la même commande dans un processus administrateur
//! (`ShellExecuteExW`, verbe `runas`), attend sa fin et renvoie son code de
//! retour. Elle n'est tentée que dans une console interactive et sans
//! `--sans-elevation` ; le processus relancé reçoit `--sans-elevation` (jamais de
//! boucle). Le serveur MCP n'appelle jamais ce module.
//!
//! Limite : le processus élevé ouvre sa propre console (Windows ne permet pas de
//! partager celle d'un processus non élevé) : sa sortie n'est pas reprise ici,
//! elle est dans le journal de l'exécution.

/// Citation d'un argument pour une ligne de commande Windows (règles de
/// `CommandLineToArgvW`) : l'argument est entouré de guillemets s'il est vide ou
/// contient un espace, une tabulation ou un guillemet ; les antislashs qui
/// précèdent un guillemet sont doublés. Fonction pure.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn citer_argument(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '\n', '\x0b', '"']) {
        return a.to_string();
    }
    let mut r = String::from("\"");
    let mut antislashs = 0usize;
    for c in a.chars() {
        match c {
            '\\' => antislashs += 1,
            '"' => {
                r.push_str(&"\\".repeat(antislashs * 2 + 1));
                r.push('"');
                antislashs = 0;
            }
            autre => {
                r.push_str(&"\\".repeat(antislashs));
                antislashs = 0;
                r.push(autre);
            }
        }
    }
    // Les antislashs finaux précèdent le guillemet fermant : on les double.
    r.push_str(&"\\".repeat(antislashs * 2));
    r.push('"');
    r
}

/// Ligne de commande (sans le programme) pour la liste d'arguments `args`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn ligne_de_commande(args: &[String]) -> String {
    args.iter()
        .map(|a| citer_argument(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Arguments du processus relancé : ceux de la commande courante (sans le nom du
/// programme) avec `--sans-elevation` ajouté juste après la sous-commande `run`
/// s'il n'y est pas déjà. Fonction pure.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parametres_relance(args: &[String]) -> Vec<String> {
    // `--interactif` (veille) est incompatible avec `--sans-elevation`.
    let mut v: Vec<String> = args
        .iter()
        .filter(|a| a.as_str() != "--interactif")
        .cloned()
        .collect();
    if !v.iter().any(|a| a == "--sans-elevation") {
        if v.first().map(String::as_str) == Some("run") {
            v.insert(1, "--sans-elevation".to_string());
        } else {
            v.push("--sans-elevation".to_string());
        }
    }
    v
}

/// Relance la commande courante avec les mêmes arguments dans un processus
/// élevé (en ajoutant `--sans-elevation` pour éviter toute boucle), attend sa
/// fin et renvoie son code de retour. Erreur claire si l'utilisateur refuse
/// l'invite d'élévation ou hors Windows.
pub fn relancer_elevee() -> Result<i32, String> {
    imp::relancer_elevee()
}

#[cfg(windows)]
mod imp {
    use super::{ligne_de_commande, parametres_relance};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn en_utf16(t: &std::ffi::OsStr) -> Vec<u16> {
        t.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn relancer_elevee() -> Result<i32, String> {
        let exe =
            std::env::current_exe().map_err(|e| format!("programme courant introuvable : {e}"))?;
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let parametres = ligne_de_commande(&parametres_relance(&args));
        let dossier =
            std::env::current_dir().map_err(|e| format!("dossier courant introuvable : {e}"))?;
        let verbe: Vec<u16> = "runas\0".encode_utf16().collect();
        let fichier = en_utf16(exe.as_os_str());
        let params = en_utf16(std::ffi::OsStr::new(&parametres));
        let dossier = en_utf16(dossier.as_os_str());

        // SAFETY: structure de type « données brutes », entièrement à zéro ; les
        // champs utiles sont renseignés ci-dessous.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verbe.as_ptr();
        info.lpFile = fichier.as_ptr();
        info.lpParameters = params.as_ptr();
        info.lpDirectory = dossier.as_ptr();
        info.nShow = SW_SHOWNORMAL;

        eprintln!("Relance en administrateur (invite d'élévation Windows)...");
        // SAFETY: `info` est initialisée, et les chaînes UTF-16 terminées par 0
        // qu'elle désigne vivent jusqu'à la fin de l'appel.
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok == 0 {
            // SAFETY: lecture du dernier code d'erreur du thread.
            let code = unsafe { GetLastError() };
            return Err(if code == ERROR_CANCELLED {
                "élévation refusée : l'invite d'élévation a été annulée".to_string()
            } else {
                format!("la relance en administrateur a échoué (code Windows {code})")
            });
        }
        let processus = info.hProcess;
        if processus.is_null() {
            return Err("le processus élevé n'a pas pu être suivi".to_string());
        }
        // SAFETY: `processus` est un handle valide rendu par ShellExecuteExW
        // (SEE_MASK_NOCLOSEPROCESS) ; il est fermé ici, une seule fois.
        let code = unsafe {
            WaitForSingleObject(processus, INFINITE);
            let mut code: u32 = 1;
            let lu = GetExitCodeProcess(processus, &mut code);
            CloseHandle(processus);
            if lu == 0 {
                return Err("code de retour du processus élevé illisible".to_string());
            }
            code
        };
        eprintln!(
            "Exécution élevée terminée (code {code}). Son détail est dans le journal de l'exécution."
        );
        Ok(code as i32)
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn relancer_elevee() -> Result<i32, String> {
        Err(
            "la relance en administrateur n'existe que sous Windows : lancez SyncRust avec \
             les droits nécessaires"
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn citation_des_arguments() {
        assert_eq!(citer_argument("simple"), "simple");
        assert_eq!(citer_argument(""), "\"\"");
        assert_eq!(citer_argument("a b"), "\"a b\"");
        assert_eq!(citer_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(
            citer_argument("C:\\mon dossier\\"),
            "\"C:\\mon dossier\\\\\""
        );
        assert_eq!(citer_argument("C:\\sans\\espace"), "C:\\sans\\espace");
        assert_eq!(citer_argument("a\\\"b c"), "\"a\\\\\\\"b c\"");
    }

    #[test]
    fn ligne_de_commande_complete() {
        assert_eq!(
            ligne_de_commande(&v(&["run", "C:\\p p\\x.toml", "--simulation"])),
            "run \"C:\\p p\\x.toml\" --simulation"
        );
    }

    #[test]
    fn relance_ajoute_sans_elevation_apres_run() {
        assert_eq!(
            parametres_relance(&v(&["run", "p.toml", "--simulation"])),
            v(&["run", "--sans-elevation", "p.toml", "--simulation"])
        );
        // Déjà présent : inchangé (jamais de boucle, jamais de doublon).
        assert_eq!(
            parametres_relance(&v(&["run", "p.toml", "--sans-elevation"])),
            v(&["run", "p.toml", "--sans-elevation"])
        );
        assert_eq!(
            parametres_relance(&v(&["plan", "p.toml"])),
            v(&["plan", "p.toml", "--sans-elevation"])
        );
        // `--interactif` (veille) retiré : incompatible avec `--sans-elevation`.
        assert_eq!(
            parametres_relance(&v(&["run", "p.toml", "--interactif"])),
            v(&["run", "--sans-elevation", "p.toml"])
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn hors_windows_erreur_claire() {
        let e = relancer_elevee().unwrap_err();
        assert!(e.contains("Windows"), "{e}");
    }
}
