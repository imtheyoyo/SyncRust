//! Ctrl+C dans la console (v0.5, lot B, `docs/PLAN_v0.5.md` §5.7).
//!
//! Le premier Ctrl+C (ou Ctrl+Pause) lève le drapeau d'annulation de
//! l'exécution : le moteur s'arrête entre deux actions (une copie commencée se
//! termine), abandonne avec le code 3 et n'enregistre pas l'état de base. Un
//! second Ctrl+C reprend le comportement par défaut de Windows (arrêt immédiat
//! du processus ; un `*.syncrust.tmp` éventuel est ignoré par le scan suivant).
//!
//! Hors Windows (tests), aucun gestionnaire n'est installé : le drapeau reste
//! baissé.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(windows)]
static DRAPEAU: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// Drapeau d'annulation levé par Ctrl+C, à passer dans
/// `OptionsLancement::annulation`. Le gestionnaire est installé au premier
/// appel ; sans console (`syncrustw.exe`), l'installation échoue sans effet.
pub fn drapeau_ctrl_c() -> Arc<AtomicBool> {
    #[cfg(windows)]
    {
        DRAPEAU
            .get_or_init(|| {
                use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
                // SAFETY: `gestionnaire` est une fonction `extern "system"`
                // valide pendant toute la vie du processus ; elle ne lit qu'un
                // `OnceLock` déjà initialisé et un atomique.
                unsafe {
                    SetConsoleCtrlHandler(Some(gestionnaire), 1);
                }
                Arc::new(AtomicBool::new(false))
            })
            .clone()
    }
    #[cfg(not(windows))]
    {
        Arc::new(AtomicBool::new(false))
    }
}

/// Gestionnaire de la console : Ctrl+C et Ctrl+Pause lèvent le drapeau la
/// première fois (événement traité) ; ensuite, ou pour un autre événement
/// (fermeture de la console, fin de session), le traitement par défaut
/// s'applique.
#[cfg(windows)]
unsafe extern "system" fn gestionnaire(evenement: u32) -> windows_sys::core::BOOL {
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if evenement != CTRL_C_EVENT && evenement != CTRL_BREAK_EVENT {
        return 0;
    }
    match DRAPEAU.get() {
        Some(d) if !d.swap(true, Ordering::SeqCst) => {
            eprintln!(
                "Annulation demandée : arrêt après l'action en cours (Ctrl+C de nouveau pour \
                 forcer l'arrêt)"
            );
            1
        }
        _ => 0,
    }
}
