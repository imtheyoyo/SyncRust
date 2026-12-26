//! Source « inactivité de l'utilisateur » de la veille (`docs/PLAN_v0.5.md`
//! §5.4) : `GetLastInputInfo` sondé toutes les 10 s sous Windows. Hors
//! Windows, la source n'envoie rien (l'inactivité reste inconnue, donc nulle).

use super::{Evenement, SourceEvenements};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use syncrust_core::Result;

/// Période de sondage.
pub const PERIODE: Duration = Duration::from_secs(10);

/// Secondes écoulées depuis la dernière entrée clavier ou souris de la
/// session, si mesurable.
#[cfg(windows)]
pub fn inactivite_s() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `li` est une structure locale correctement dimensionnée
    // (`cbSize`), vivante pendant l'appel.
    if unsafe { GetLastInputInfo(&mut li) } == 0 {
        return None;
    }
    // SAFETY: fonction sans paramètre ni précondition.
    let maintenant = unsafe { GetTickCount() };
    // Les deux compteurs reviennent à zéro tous les 49,7 jours : différence
    // modulaire.
    Some(u64::from(maintenant.wrapping_sub(li.dwTime)) / 1000)
}

/// Inactivité inconnue hors Windows.
#[cfg(not(windows))]
pub fn inactivite_s() -> Option<u64> {
    None
}

/// Source de sondage de l'inactivité.
pub struct SourceInactivite {
    arret: Option<mpsc::Sender<()>>,
    fil: Option<JoinHandle<()>>,
}

impl SourceInactivite {
    pub fn nouvelle() -> Self {
        SourceInactivite {
            arret: None,
            fil: None,
        }
    }
}

impl Default for SourceInactivite {
    fn default() -> Self {
        Self::nouvelle()
    }
}

impl SourceEvenements for SourceInactivite {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        self.arreter();
        if inactivite_s().is_none() {
            return Ok(());
        }
        let (arret, attente) = mpsc::channel::<()>();
        self.arret = Some(arret);
        self.fil = Some(std::thread::spawn(move || loop {
            if let Some(secondes) = inactivite_s() {
                if envoi.send(Evenement::Inactivite { secondes }).is_err() {
                    return;
                }
            }
            match attente.recv_timeout(PERIODE) {
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => return,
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

impl Drop for SourceInactivite {
    fn drop(&mut self) {
        self.arreter();
    }
}
