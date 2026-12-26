//! Fenêtre cachée de la veille (`docs/PLAN_v0.5.md` §5.4), sur son propre
//! fil avec sa boucle de messages (R2) :
//!
//! - raccourcis clavier globaux : `RegisterHotKey(fenêtre, id, MOD_* |
//!   MOD_NOREPEAT, vk)` ; un refus (raccourci déjà pris par un autre
//!   programme) est signalé par [`Evenement::RaccourciRefuse`] ;
//! - arrivée de volumes : `WM_DEVICECHANGE` / `DBT_DEVICEARRIVAL` /
//!   `DBT_DEVTYP_VOLUME`. Cette diffusion n'est reçue que par une fenêtre de
//!   **premier niveau** (pas `HWND_MESSAGE`). Le volume est ensuite lu par
//!   `GetVolumeInformationW` : illisible (BitLocker verrouillé), un
//!   [`Evenement::Volume`] non prêt est envoyé, puis la lecture est retentée
//!   toutes les 3 s pendant 10 min ;
//! - sortie de veille de l'ordinateur : `WM_POWERBROADCAST` /
//!   `PBT_APMRESUMEAUTOMATIC` donne [`Evenement::Reprise`].
//!
//! Hors Windows, [`SourceFenetre`] ne fait rien (tests de la logique par
//! injection d'événements).

use super::{Evenement, SourceEvenements};
use std::sync::{mpsc, Arc, Mutex};
use syncrust_core::{Raccourci, Result};

/// Raccourcis à enregistrer, partagés avec le fil de la fenêtre.
type Raccourcis = Arc<Mutex<Vec<(u32, Raccourci)>>>;

/// Source « fenêtre cachée » : raccourcis, volumes, reprise.
pub struct SourceFenetre {
    raccourcis: Raccourcis,
    imp: imp::Fenetre,
}

impl SourceFenetre {
    /// Source pour ces raccourcis (identifiants du moteur).
    pub fn nouvelle(raccourcis: Vec<(u32, Raccourci)>) -> Self {
        SourceFenetre {
            raccourcis: Arc::new(Mutex::new(raccourcis)),
            imp: imp::Fenetre::nouvelle(),
        }
    }

    /// Remplace les raccourcis enregistrés (rechargement des profils).
    pub fn mettre_a_jour(&self, raccourcis: Vec<(u32, Raccourci)>) {
        *self.raccourcis.lock().unwrap_or_else(|e| e.into_inner()) = raccourcis;
        self.imp.reenregistrer();
    }
}

impl SourceEvenements for SourceFenetre {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        self.imp.demarrer(self.raccourcis.clone(), envoi)
    }

    fn arreter(&mut self) {
        self.imp.arreter();
    }
}

impl Drop for SourceFenetre {
    fn drop(&mut self) {
        self.imp.arreter();
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct Fenetre;

    impl Fenetre {
        pub fn nouvelle() -> Self {
            Fenetre
        }
        pub fn demarrer(&mut self, _r: Raccourcis, _e: mpsc::Sender<Evenement>) -> Result<()> {
            Ok(())
        }
        pub fn reenregistrer(&self) {}
        pub fn arreter(&mut self) {}
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::veille::filtres::{codes_raccourci, formater_numero_serie, SuiviVolumes};
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use syncrust_core::Erreur;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, GetVolumeInformationW};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, DBT_DEVICEARRIVAL,
        DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_VOLUME, DEV_BROADCAST_HDR, DEV_BROADCAST_VOLUME, MSG,
        PBT_APMRESUMEAUTOMATIC, WM_APP, WM_CLOSE, WM_DESTROY, WM_DEVICECHANGE, WM_HOTKEY,
        WM_POWERBROADCAST, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    /// Message privé : réenregistrer les raccourcis.
    const WM_RACCOURCIS: u32 = WM_APP + 1;

    /// Durée pendant laquelle un volume illisible est relu.
    const RELECTURE_MAX: Duration = Duration::from_secs(600);

    #[derive(Default)]
    pub struct Fenetre {
        /// HWND de la fenêtre (0 : absente), partagé pour `PostMessageW`.
        hwnd: Arc<AtomicIsize>,
        fil: Option<JoinHandle<()>>,
    }

    /// État du fil de la fenêtre, accessible à la procédure de fenêtre.
    struct Contexte {
        envoi: mpsc::Sender<Evenement>,
        raccourcis: Raccourcis,
        enregistres: Vec<u32>,
        volumes: SuiviVolumes,
    }

    thread_local! {
        static CONTEXTE: RefCell<Option<Contexte>> = const { RefCell::new(None) };
    }

    fn large(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl Fenetre {
        pub fn nouvelle() -> Self {
            Self::default()
        }

        pub fn demarrer(
            &mut self,
            raccourcis: Raccourcis,
            envoi: mpsc::Sender<Evenement>,
        ) -> Result<()> {
            self.arreter();
            let hwnd = self.hwnd.clone();
            let (pret, attente) = mpsc::channel::<std::result::Result<(), String>>();
            self.fil = Some(std::thread::spawn(move || {
                boucle(raccourcis, envoi, hwnd, pret);
            }));
            match attente.recv() {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => {
                    self.arreter();
                    Err(Erreur::Planification(e))
                }
                Err(_) => Err(Erreur::Planification(
                    "fenêtre de la veille : fil arrêté".into(),
                )),
            }
        }

        pub fn reenregistrer(&self) {
            let h = self.hwnd.load(Ordering::SeqCst);
            if h != 0 {
                // SAFETY: `h` est le HWND créé par le fil de la fenêtre ;
                // PostMessageW accepte une fenêtre d'un autre fil (et échoue
                // sans effet si elle a été détruite).
                unsafe { PostMessageW(h as HWND, WM_RACCOURCIS, 0, 0) };
            }
        }

        pub fn arreter(&mut self) {
            let h = self.hwnd.swap(0, Ordering::SeqCst);
            if h != 0 {
                // SAFETY: voir `reenregistrer`.
                unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
            }
            if let Some(f) = self.fil.take() {
                let _ = f.join();
            }
        }
    }

    fn boucle(
        raccourcis: Raccourcis,
        envoi: mpsc::Sender<Evenement>,
        partage: Arc<AtomicIsize>,
        pret: mpsc::Sender<std::result::Result<(), String>>,
    ) {
        let classe = large("SyncRustVeille");
        let titre = large("SyncRust veille");
        // SAFETY: module courant (pointeur nul permis).
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: structure POD ; tous les champs utiles sont posés ensuite.
        let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
        wc.lpfnWndProc = Some(procedure);
        wc.hInstance = instance;
        wc.lpszClassName = classe.as_ptr();
        // SAFETY: `wc` est valide et `classe` vit jusqu'à la fin de la
        // fonction. Un échec (classe déjà inscrite par une veille précédente
        // du même processus) est sans conséquence : CreateWindowExW le dira.
        unsafe { RegisterClassW(&wc) };
        // SAFETY: classe et titre sont des chaînes UTF-16 terminées par zéro ;
        // fenêtre de premier niveau (parent nul), jamais affichée.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                classe.as_ptr(),
                titre.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let _ = pret.send(Err(format!(
                "fenêtre de la veille : {}",
                std::io::Error::last_os_error()
            )));
            return;
        }
        // SAFETY: fonction sans paramètre.
        let presents = unsafe { GetLogicalDrives() };
        CONTEXTE.with(|c| {
            *c.borrow_mut() = Some(Contexte {
                envoi,
                raccourcis,
                enregistres: Vec::new(),
                volumes: SuiviVolumes::nouveau(presents),
            })
        });
        enregistrer_raccourcis(hwnd);
        partage.store(hwnd as isize, Ordering::SeqCst);
        let _ = pret.send(Ok(()));
        // SAFETY: structure POD remplie par GetMessageW.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: `msg` est valide ; tous les messages du fil.
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            // SAFETY: message reçu par GetMessageW, transmis tel quel.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        partage.store(0, Ordering::SeqCst);
        CONTEXTE.with(|c| *c.borrow_mut() = None);
    }

    fn envoyer(e: Evenement) {
        CONTEXTE.with(|c| {
            if let Some(x) = c.borrow().as_ref() {
                let _ = x.envoi.send(e);
            }
        });
    }

    fn desenregistrer_raccourcis(hwnd: HWND) {
        CONTEXTE.with(|c| {
            if let Some(x) = c.borrow_mut().as_mut() {
                for id in x.enregistres.drain(..) {
                    // SAFETY: `hwnd` est la fenêtre de ce fil, qui a enregistré
                    // `id`.
                    unsafe { UnregisterHotKey(hwnd, id as i32) };
                }
            }
        });
    }

    fn enregistrer_raccourcis(hwnd: HWND) {
        desenregistrer_raccourcis(hwnd);
        CONTEXTE.with(|c| {
            let mut c = c.borrow_mut();
            let Some(x) = c.as_mut() else { return };
            let liste = x
                .raccourcis
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for (id, r) in liste {
                let Some((modificateurs, vk)) = codes_raccourci(&r) else {
                    let _ = x.envoi.send(Evenement::RaccourciRefuse {
                        id,
                        erreur: "touche sans code Windows".into(),
                    });
                    continue;
                };
                // SAFETY: `hwnd` est la fenêtre de ce fil ; identifiant de 1 à
                // 0xBFFF (attribué par le moteur à partir de 1).
                let ok = unsafe { RegisterHotKey(hwnd, id as i32, modificateurs, vk) } != 0;
                if ok {
                    x.enregistres.push(id);
                } else {
                    let _ = x.envoi.send(Evenement::RaccourciRefuse {
                        id,
                        erreur: format!(
                            "déjà utilisé par un autre programme ({})",
                            std::io::Error::last_os_error()
                        ),
                    });
                }
            }
        });
    }

    /// Lit le volume `lettre` : (étiquette, numéro de série) s'il est lisible.
    fn lire_volume(lettre: char) -> Option<(String, String)> {
        let racine = large(&format!("{lettre}:\\"));
        let mut etiquette = [0u16; 261];
        let mut serie = 0u32;
        // SAFETY: `racine` est terminée par zéro ; le tampon d'étiquette a la
        // taille annoncée ; les sorties facultatives sont nulles.
        let ok = unsafe {
            GetVolumeInformationW(
                racine.as_ptr(),
                etiquette.as_mut_ptr(),
                etiquette.len() as u32,
                &mut serie,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        if !ok {
            return None;
        }
        let n = etiquette
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(etiquette.len());
        Some((
            String::from_utf16_lossy(&etiquette[..n]),
            formater_numero_serie(serie),
        ))
    }

    /// Fil de lecture d'un volume arrivé.
    fn suivre_volume(lettre: char, envoi: mpsc::Sender<Evenement>) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            let debut = Instant::now();
            let mut signale_non_pret = false;
            loop {
                if let Some((etiquette, numero_serie)) = lire_volume(lettre) {
                    let _ = envoi.send(Evenement::Volume {
                        lettre,
                        etiquette,
                        numero_serie,
                        pret: true,
                    });
                    return;
                }
                if !signale_non_pret {
                    signale_non_pret = true;
                    if envoi
                        .send(Evenement::Volume {
                            lettre,
                            etiquette: String::new(),
                            numero_serie: String::new(),
                            pret: false,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                if debut.elapsed() > RELECTURE_MAX {
                    return;
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        });
    }

    fn changement_de_peripherique(wparam: WPARAM, lparam: LPARAM) {
        let evenement = wparam as u32;
        if evenement != DBT_DEVICEARRIVAL && evenement != DBT_DEVICEREMOVECOMPLETE {
            return;
        }
        if lparam == 0 {
            return;
        }
        // SAFETY: pour ces deux événements, `lparam` pointe sur un
        // DEV_BROADCAST_HDR valide pendant le traitement du message.
        let hdr = unsafe { &*(lparam as *const DEV_BROADCAST_HDR) };
        if hdr.dbch_devicetype != DBT_DEVTYP_VOLUME {
            return;
        }
        // SAFETY: le type de l'en-tête est DBT_DEVTYP_VOLUME : la structure
        // complète est un DEV_BROADCAST_VOLUME.
        let vol = unsafe { &*(lparam as *const DEV_BROADCAST_VOLUME) };
        let masque = vol.dbcv_unitmask;
        CONTEXTE.with(|c| {
            if let Some(x) = c.borrow_mut().as_mut() {
                if evenement == DBT_DEVICEARRIVAL {
                    for l in x.volumes.arrivee(masque) {
                        suivre_volume(l, x.envoi.clone());
                    }
                } else {
                    x.volumes.retrait(masque);
                }
            }
        });
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_HOTKEY => {
                envoyer(Evenement::Raccourci { id: wparam as u32 });
                0
            }
            WM_DEVICECHANGE => {
                changement_de_peripherique(wparam, lparam);
                1
            }
            WM_POWERBROADCAST => {
                if wparam as u32 == PBT_APMRESUMEAUTOMATIC {
                    envoyer(Evenement::Reprise);
                }
                1
            }
            WM_RACCOURCIS => {
                enregistrer_raccourcis(hwnd);
                0
            }
            WM_CLOSE => {
                // SAFETY: fenêtre de ce fil.
                unsafe { DestroyWindow(hwnd) };
                0
            }
            WM_DESTROY => {
                desenregistrer_raccourcis(hwnd);
                // SAFETY: fin de la boucle de messages de ce fil.
                unsafe { PostQuitMessage(0) };
                0
            }
            // SAFETY: traitement par défaut, paramètres reçus tels quels.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
