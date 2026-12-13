//! Source « démarrage ou arrêt de programme » de la veille
//! (`docs/PLAN_v0.5.md` §5.4) : instantané des processus toutes les 3 s
//! (ToolHelp sous Windows, `/proc` ailleurs, pour les tests), comparé au
//! précédent par [`DiffProcessus`] (pur).
//!
//! Le premier instantané est envoyé en [`Evenement::ProcessusPresents`] : les
//! instances déjà présentes au démarrage de la veille ne déclenchent rien,
//! mais comptent pour la règle « arrêt de la dernière instance ».

use super::{Evenement, SourceEvenements};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use syncrust_core::Result;

/// Période de sondage par défaut.
pub const PERIODE: Duration = Duration::from_secs(3);

/// Comparaison d'instantanés successifs (PID → nom d'image).
#[derive(Debug, Default)]
pub struct DiffProcessus {
    connus: Option<BTreeMap<u32, String>>,
}

impl DiffProcessus {
    pub fn nouveau() -> Self {
        Self::default()
    }

    /// Événements entre l'instantané précédent et `instantane` : le premier
    /// donne [`Evenement::ProcessusPresents`], les suivants un
    /// [`Evenement::Processus`] par PID apparu ou disparu (arrivées d'abord).
    /// Un PID réutilisé par un autre programme compte comme un arrêt suivi
    /// d'un démarrage.
    pub fn comparer(&mut self, instantane: Vec<(u32, String)>) -> Vec<Evenement> {
        let nouveaux: BTreeMap<u32, String> = instantane.into_iter().collect();
        let Some(anciens) = self.connus.replace(nouveaux.clone()) else {
            return vec![Evenement::ProcessusPresents {
                processus: nouveaux.into_iter().map(|(p, n)| (n, p)).collect(),
            }];
        };
        let mut arrivees = Vec::new();
        let mut departs = Vec::new();
        for (pid, nom) in &anciens {
            if nouveaux.get(pid) != Some(nom) {
                departs.push(Evenement::Processus {
                    nom: nom.clone(),
                    pid: *pid,
                    demarre: false,
                });
            }
        }
        for (pid, nom) in &nouveaux {
            if anciens.get(pid) != Some(nom) {
                arrivees.push(Evenement::Processus {
                    nom: nom.clone(),
                    pid: *pid,
                    demarre: true,
                });
            }
        }
        // Départs d'abord pour un PID réutilisé, puis arrivées.
        departs.extend(arrivees);
        departs
    }
}

/// Instantané des processus de la session courante : (PID, nom d'image).
#[cfg(windows)]
pub fn instantane() -> std::io::Result<Vec<(u32, String)>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    let mut session = 0u32;
    // SAFETY: `GetCurrentProcessId` n'a pas de précondition ; `session` est
    // une variable locale valide pour l'écriture.
    let ma_session = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0;
    // SAFETY: appel sans pointeur ; la poignée rendue est fermée plus bas.
    let h = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let mut v = Vec::new();
    // SAFETY: structure POD initialisée à zéro, `dwSize` posé comme l'exige
    // l'API avant `Process32FirstW`.
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `h` est une poignée d'instantané valide et `e` une structure
    // correctement dimensionnée, vivante pendant l'appel.
    let mut ok = unsafe { Process32FirstW(h, &mut e) } != 0;
    while ok {
        let n = e
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(e.szExeFile.len());
        let nom = String::from_utf16_lossy(&e.szExeFile[..n]);
        let pid = e.th32ProcessID;
        let mut s = 0u32;
        // SAFETY: `s` est une variable locale valide pour l'écriture.
        let meme_session =
            !ma_session || (unsafe { ProcessIdToSessionId(pid, &mut s) } != 0 && s == session);
        if pid != 0 && meme_session {
            v.push((pid, nom));
        }
        // SAFETY: mêmes conditions que `Process32FirstW`.
        ok = unsafe { Process32NextW(h, &mut e) } != 0;
    }
    // SAFETY: `h` est une poignée valide, fermée une seule fois.
    unsafe { CloseHandle(h) };
    Ok(v)
}

/// Instantané des processus (hors Windows : `/proc/<pid>/comm`, pour les
/// tests).
#[cfg(not(windows))]
pub fn instantane() -> std::io::Result<Vec<(u32, String)>> {
    let mut v = Vec::new();
    for e in std::fs::read_dir("/proc")?.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if let Ok(nom) = std::fs::read_to_string(e.path().join("comm")) {
            v.push((pid, nom.trim_end().to_string()));
        }
    }
    Ok(v)
}

/// Source de sondage des processus.
pub struct SourceProcessus {
    periode: Duration,
    arret: Option<mpsc::Sender<()>>,
    fil: Option<JoinHandle<()>>,
}

impl SourceProcessus {
    /// Sondage toutes les `periode` (3 s en production).
    pub fn nouvelle(periode: Duration) -> Self {
        SourceProcessus {
            periode,
            arret: None,
            fil: None,
        }
    }
}

impl SourceEvenements for SourceProcessus {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        self.arreter();
        let (arret, attente) = mpsc::channel::<()>();
        let periode = self.periode;
        self.arret = Some(arret);
        self.fil = Some(std::thread::spawn(move || {
            let mut diff = DiffProcessus::nouveau();
            loop {
                if let Ok(i) = instantane() {
                    for e in diff.comparer(i) {
                        if envoi.send(e).is_err() {
                            return;
                        }
                    }
                }
                match attente.recv_timeout(periode) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
        }));
        Ok(())
    }

    fn arreter(&mut self) {
        self.arret = None;
        if let Some(f) = self.fil.take() {
            let _ = f.join();
        }
    }
}

impl Drop for SourceProcessus {
    fn drop(&mut self) {
        self.arreter();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_des_instantanes() {
        let mut d = DiffProcessus::nouveau();
        let p = |v: &[(u32, &str)]| v.iter().map(|(a, b)| (*a, b.to_string())).collect();
        assert_eq!(
            d.comparer(p(&[(1, "a.exe"), (2, "b.exe")])),
            vec![Evenement::ProcessusPresents {
                processus: vec![("a.exe".into(), 1), ("b.exe".into(), 2)]
            }]
        );
        assert_eq!(d.comparer(p(&[(1, "a.exe"), (2, "b.exe")])), vec![]);
        assert_eq!(
            d.comparer(p(&[(1, "a.exe"), (3, "c.exe")])),
            vec![
                Evenement::Processus {
                    nom: "b.exe".into(),
                    pid: 2,
                    demarre: false
                },
                Evenement::Processus {
                    nom: "c.exe".into(),
                    pid: 3,
                    demarre: true
                }
            ]
        );
        // PID réutilisé : arrêt puis démarrage.
        let e = d.comparer(p(&[(1, "z.exe"), (3, "c.exe")]));
        assert_eq!(e.len(), 2);
        assert!(
            matches!(&e[0], Evenement::Processus { demarre: false, nom, .. } if nom == "a.exe")
        );
        assert!(matches!(&e[1], Evenement::Processus { demarre: true, nom, .. } if nom == "z.exe"));
    }

    #[test]
    fn instantane_voit_ce_processus() {
        let v = instantane().unwrap();
        assert!(v.iter().any(|(pid, _)| *pid == std::process::id()));
    }
}
