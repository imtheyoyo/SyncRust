//! Exécutant de production de la veille (P16) : chaque profil s'exécute dans
//! un **processus enfant** `syncrustw.exe run "<profil>" --declencheur <…>`,
//! comme une tâche planifiée : même verrou, mêmes journaux et mêmes
//! notifications. Un fil attend la fin de l'enfant et renvoie son code à la
//! veille ([`Evenement::FinExecution`]).
//!
//! Profil déjà en cours (hors de la veille) : la sonde du verrou
//! ([`syncrust_core::VerrouProfil::est_occupe`]) évite de lancer un enfant qui
//! abandonnerait aussitôt (code 3).

use super::{Demande, Evenement, Executant, Horloge, Lancement};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use syncrust_core::{CleProfil, Erreur, Result, VerrouProfil};

/// Exécutable des enfants : `syncrustw` à côté de l'exécutable courant, sinon
/// l'exécutable courant lui-même.
pub fn exe_enfant() -> Result<PathBuf> {
    let courant = std::env::current_exe()
        .map_err(|e| Erreur::Planification(format!("exécutable courant introuvable : {e}")))?;
    let w = courant
        .parent()
        .map(|d| d.join(format!("syncrustw{}", std::env::consts::EXE_SUFFIX)));
    Ok(match w {
        Some(w) if w.is_file() => w,
        _ => courant,
    })
}

/// Arguments d'un enfant pour une demande (sans l'exécutable).
pub fn arguments(d: &Demande, donnees: Option<&Path>) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = vec![
        "run".into(),
        d.chemin.clone().into_os_string(),
        "--declencheur".into(),
        d.declencheur.vers_argument().into(),
    ];
    if let Some(x) = donnees {
        a.push("--donnees".into());
        a.push(x.as_os_str().to_os_string());
    }
    if d.interactif {
        // Déclencheur interactif (§5.5) : invite UAC permise.
        a.push("--interactif".into());
    }
    a
}

/// Lance `syncrustw run` pour chaque demande.
pub struct ExecutantProcessus {
    exe: PathBuf,
    donnees: Option<PathBuf>,
    envoi: Mutex<mpsc::Sender<Evenement>>,
    horloge: Arc<dyn Horloge>,
}

impl ExecutantProcessus {
    /// `exe` : voir [`exe_enfant`] ; `donnees` : `--donnees` transmis aux
    /// enfants ; `envoi` : canal de la veille (fins d'exécution).
    pub fn nouveau(
        exe: PathBuf,
        donnees: Option<PathBuf>,
        envoi: mpsc::Sender<Evenement>,
        horloge: Arc<dyn Horloge>,
    ) -> Self {
        ExecutantProcessus {
            exe,
            donnees,
            envoi: Mutex::new(envoi),
            horloge,
        }
    }
}

impl Executant for ExecutantProcessus {
    fn lancer(&self, d: &Demande) -> Result<Lancement> {
        let mut c = Command::new(&self.exe);
        c.args(arguments(d, self.donnees.as_deref()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW : aucune console, même si l'enfant est
            // `syncrust.exe` (repli sans `syncrustw.exe`).
            c.creation_flags(0x0800_0000);
        }
        let mut enfant = c.spawn().map_err(|e| {
            Erreur::Planification(format!(
                "lancement de {} impossible : {e}",
                self.exe.display()
            ))
        })?;
        let pid = enfant.id();
        let envoi = self.envoi.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let profil = d.profil.clone();
        std::thread::spawn(move || {
            let code = match enfant.wait() {
                Ok(s) => s.code().unwrap_or(2),
                Err(_) => 2,
            };
            let _ = envoi.send(Evenement::FinExecution {
                profil,
                code,
                journal: None,
            });
        });
        Ok(Lancement {
            profil: d.profil.clone(),
            pid: Some(pid),
            debut: self.horloge.maintenant(),
        })
    }

    fn est_occupe(&self, cle: &CleProfil) -> bool {
        VerrouProfil::est_occupe(cle).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syncrust_core::Declenchement;

    #[test]
    fn arguments_de_l_enfant() {
        let d = Demande {
            profil: CleProfil::depuis_id("a"),
            chemin: PathBuf::from("p r/a b.toml"),
            declencheur: Declenchement::Programme {
                nom: "x.exe".into(),
                evenement: "arret".into(),
            },
            interactif: true,
        };
        let a: Vec<String> = arguments(&d, Some(Path::new("data")))
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            a,
            [
                "run",
                "p r/a b.toml",
                "--declencheur",
                "programme=arret:x.exe",
                "--donnees",
                "data",
                "--interactif"
            ]
        );
        assert!(exe_enfant().unwrap().exists());
    }
}
