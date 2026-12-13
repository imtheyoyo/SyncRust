//! Instance unique et arrêt de la veille (`docs/PLAN_v0.5.md` §5.4) :
//!
//! - une seule veille par dossier de données et par session : mutex
//!   `Local\SyncRust.Veille.<empreinte du dossier data>` (Windows), verrou de
//!   fichier `data/veille/veille.lock` ailleurs (tests) ;
//! - arrêt par l'événement nommé `Local\SyncRust.Veille.Arret.<empreinte>`
//!   (`syncrust veille arreter`) ; ailleurs, fichier `data/veille/arret`.
//!
//! C'est le seul canal d'entrée de la veille : elle n'exécute jamais de
//! commande reçue de l'extérieur.

use super::Evenement;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use syncrust_core::{CleProfil, Erreur, Result};

/// Empreinte du dossier de données (32 hexadécimaux, chemin jamais exposé).
pub fn empreinte_donnees(donnees: &Path) -> String {
    CleProfil::depuis_chemin(donnees).empreinte()
}

/// Dossier de la veille dans les données.
pub fn dossier_veille(donnees: &Path) -> PathBuf {
    donnees.join("veille")
}

/// Instance de la veille, tenue jusqu'à sa destruction.
pub struct InstanceVeille {
    _imp: imp::Instance,
}

impl std::fmt::Debug for InstanceVeille {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InstanceVeille")
    }
}

/// Prend l'instance unique ; `None` si une veille tourne déjà pour ces
/// données (dans cette session).
pub fn prendre_instance(donnees: &Path) -> Result<Option<InstanceVeille>> {
    std::fs::create_dir_all(dossier_veille(donnees))
        .map_err(|e| Erreur::io(&dossier_veille(donnees), e))?;
    Ok(imp::prendre(donnees)?.map(|i| InstanceVeille { _imp: i }))
}

/// Demande l'arrêt de la veille de ces données. Faux : aucune veille en cours.
pub fn signaler_arret(donnees: &Path) -> Result<bool> {
    imp::signaler(donnees)
}

/// Attente de la demande d'arrêt : un fil envoie [`Evenement::Arret`] quand
/// elle arrive. Créée par la veille elle-même, après [`prendre_instance`].
pub struct AttenteArret {
    imp: imp::Attente,
}

impl AttenteArret {
    pub fn demarrer(donnees: &Path, envoi: mpsc::Sender<Evenement>) -> Result<AttenteArret> {
        Ok(AttenteArret {
            imp: imp::Attente::demarrer(donnees, envoi)?,
        })
    }

    /// Arrête le fil d'attente (sans envoyer d'arrêt à la veille).
    pub fn arreter(&mut self) {
        self.imp.arreter();
    }
}

impl Drop for AttenteArret {
    fn drop(&mut self) {
        self.imp.arreter();
    }
}

/// Vrai si le processus tourne dans la session 0 (service, tâche « sans
/// mot de passe ») : sans bureau, la veille y serait inopérante (R13).
#[cfg(windows)]
pub fn session_non_interactive() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    let mut s = 0u32;
    // SAFETY: `s` est une variable locale valide pour l'écriture.
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut s) } != 0;
    ok && s == 0
}

/// Toujours faux hors Windows.
#[cfg(not(windows))]
pub fn session_non_interactive() -> bool {
    false
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions, TryLockError};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    pub struct Instance(#[allow(dead_code)] File);

    fn fichier_verrou(donnees: &Path) -> PathBuf {
        dossier_veille(donnees).join("veille.lock")
    }

    fn fichier_arret(donnees: &Path) -> PathBuf {
        dossier_veille(donnees).join("arret")
    }

    fn ouvrir(donnees: &Path) -> Result<File> {
        let c = fichier_verrou(donnees);
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&c)
            .map_err(|e| Erreur::io(&c, e))
    }

    pub fn prendre(donnees: &Path) -> Result<Option<Instance>> {
        let f = ouvrir(donnees)?;
        match f.try_lock() {
            Ok(()) => {
                // Demande d'arrêt restée d'une veille précédente : sans objet.
                let _ = std::fs::remove_file(fichier_arret(donnees));
                Ok(Some(Instance(f)))
            }
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(Erreur::io(&fichier_verrou(donnees), e)),
        }
    }

    pub fn signaler(donnees: &Path) -> Result<bool> {
        if !fichier_verrou(donnees).exists() {
            return Ok(false);
        }
        let f = ouvrir(donnees)?;
        match f.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => {
                let c = fichier_arret(donnees);
                std::fs::write(&c, b"").map_err(|e| Erreur::io(&c, e))?;
                Ok(true)
            }
            Err(TryLockError::Error(e)) => Err(Erreur::io(&fichier_verrou(donnees), e)),
        }
    }

    pub struct Attente {
        fin: Arc<AtomicBool>,
        fil: Option<std::thread::JoinHandle<()>>,
    }

    impl Attente {
        pub fn demarrer(donnees: &Path, envoi: mpsc::Sender<Evenement>) -> Result<Attente> {
            let fin = Arc::new(AtomicBool::new(false));
            let f2 = fin.clone();
            let c = fichier_arret(donnees);
            let fil = std::thread::spawn(move || {
                while !f2.load(Ordering::SeqCst) {
                    if c.exists() {
                        let _ = std::fs::remove_file(&c);
                        let _ = envoi.send(Evenement::Arret);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            Ok(Attente {
                fin,
                fil: Some(fil),
            })
        }

        pub fn arreter(&mut self) {
            self.fin.store(true, Ordering::SeqCst);
            if let Some(f) = self.fil.take() {
                let _ = f.join();
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
        INFINITE,
    };

    fn large(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn nom_mutex(donnees: &Path) -> String {
        format!("Local\\SyncRust.Veille.{}", empreinte_donnees(donnees))
    }

    fn nom_evenement(donnees: &Path) -> String {
        format!(
            "Local\\SyncRust.Veille.Arret.{}",
            empreinte_donnees(donnees)
        )
    }

    /// Poignée possédée (fermée à la destruction). Stockée en entier : une
    /// poignée de noyau peut être utilisée depuis n'importe quel fil.
    struct Poignee(isize);

    impl Poignee {
        fn h(&self) -> HANDLE {
            self.0 as HANDLE
        }
    }

    impl Drop for Poignee {
        fn drop(&mut self) {
            // SAFETY: poignée valide, obtenue de CreateMutexW / CreateEventW /
            // OpenEventW, fermée une seule fois.
            unsafe { CloseHandle(self.h()) };
        }
    }

    pub struct Instance(#[allow(dead_code)] Poignee);

    pub fn prendre(donnees: &Path) -> Result<Option<Instance>> {
        let nom = large(&nom_mutex(donnees));
        // SAFETY: `nom` est une chaîne UTF-16 terminée par zéro, vivante
        // pendant l'appel ; aucun attribut de sécurité (pointeur nul permis).
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, nom.as_ptr()) };
        // SAFETY: lu immédiatement après l'appel, sur le même fil.
        let existe = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if h.is_null() {
            return Err(Erreur::Planification(format!(
                "instance de la veille : {}",
                std::io::Error::last_os_error()
            )));
        }
        let p = Poignee(h as isize);
        if existe {
            return Ok(None);
        }
        Ok(Some(Instance(p)))
    }

    pub fn signaler(donnees: &Path) -> Result<bool> {
        let nom = large(&nom_evenement(donnees));
        // SAFETY: `nom` est une chaîne UTF-16 terminée par zéro, vivante
        // pendant l'appel.
        let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, nom.as_ptr()) };
        if h.is_null() {
            return Ok(false);
        }
        let p = Poignee(h as isize);
        // SAFETY: `p` est une poignée d'événement ouverte avec
        // EVENT_MODIFY_STATE.
        if unsafe { SetEvent(p.h()) } == 0 {
            return Err(Erreur::Planification(format!(
                "arrêt de la veille : {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(true)
    }

    pub struct Attente {
        evenement: std::sync::Arc<Poignee>,
        fil: Option<std::thread::JoinHandle<()>>,
        arrete: bool,
    }

    // SAFETY: `Poignee` ne contient qu'une valeur de poignée de noyau, utilisable
    // depuis n'importe quel fil ; elle n'est fermée qu'à la destruction.
    unsafe impl Send for Poignee {}
    // SAFETY: idem ; aucun état mutable partagé.
    unsafe impl Sync for Poignee {}

    impl Attente {
        pub fn demarrer(donnees: &Path, envoi: mpsc::Sender<Evenement>) -> Result<Attente> {
            let nom = large(&nom_evenement(donnees));
            // SAFETY: `nom` est une chaîne UTF-16 terminée par zéro ;
            // événement à réinitialisation manuelle, non signalé au départ.
            let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, nom.as_ptr()) };
            if h.is_null() {
                return Err(Erreur::Planification(format!(
                    "événement d'arrêt de la veille : {}",
                    std::io::Error::last_os_error()
                )));
            }
            let evenement = std::sync::Arc::new(Poignee(h as isize));
            let e2 = evenement.clone();
            let fil = std::thread::spawn(move || {
                // SAFETY: la poignée reste ouverte tant que `e2` vit.
                let r = unsafe { WaitForSingleObject(e2.h(), INFINITE) };
                if r == WAIT_OBJECT_0 {
                    let _ = envoi.send(Evenement::Arret);
                }
            });
            Ok(Attente {
                evenement,
                fil: Some(fil),
                arrete: false,
            })
        }

        pub fn arreter(&mut self) {
            if self.arrete {
                return;
            }
            self.arrete = true;
            // Signale l'événement pour libérer le fil d'attente (le canal de
            // la veille est alors fermé ou ignoré).
            // SAFETY: poignée d'événement valide, détenue par `self`.
            unsafe { SetEvent(self.evenement.h()) };
            if let Some(f) = self.fil.take() {
                let _ = f.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_unique_et_arret() {
        let d = tempfile::tempdir().unwrap();
        assert!(!signaler_arret(d.path()).unwrap());
        let i = prendre_instance(d.path()).unwrap().expect("instance");
        // Sous Linux, le verrou de fichier est par descripteur : une seconde
        // prise dans le même processus échoue aussi.
        assert!(prendre_instance(d.path()).unwrap().is_none());
        let (t, r) = mpsc::channel();
        let mut a = AttenteArret::demarrer(d.path(), t).unwrap();
        assert!(signaler_arret(d.path()).unwrap());
        assert_eq!(
            r.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            Evenement::Arret
        );
        a.arreter();
        drop(i);
        assert!(prendre_instance(d.path()).unwrap().is_some());
        assert!(!empreinte_donnees(d.path()).is_empty());
    }
}
