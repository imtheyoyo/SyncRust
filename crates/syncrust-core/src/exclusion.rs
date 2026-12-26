//! Exécution unique d'un profil (v0.5, `docs/PLAN_v0.5.md` §5.1) : jamais deux
//! exécutions simultanées d'un même profil, quelle que soit leur origine (CLI,
//! tâche planifiée, veille, serveur MCP).
//!
//! [`crate::lancer_avec_options`] prend un **verrou nommé par profil** avant
//! toute action ; occupé : abandon (code 3) sans aucune autre étape.
//!
//! - Clé ([`CleProfil`]) : `id` du profil s'il existe, sinon chemin absolu du
//!   fichier profil en minuscules (sans fichier : nom et dossiers du profil).
//!   Seule son empreinte SHA-256 apparaît dans le nom du verrou.
//! - Windows : mutex `Global\SyncRust.Profil.<32 hex>` (`CreateMutexW` puis
//!   `WaitForSingleObject(…, 0)`) ; abandonné par un processus mort : pris,
//!   avec avertissement ; refusé (`ERROR_ACCESS_DENIED`, mutex d'un autre
//!   utilisateur) : occupé.
//! - Ailleurs (tests) : `File::try_lock` sur
//!   `<temp>/syncrust-verrous/<empreinte>.lock`.
//!
//! Le verrou est libéré par `Drop` (aussi pendant une panique). Il appartient
//! au fil qui l'a pris (un mutex Windows ne se libère que dans ce fil) :
//! [`VerrouProfil`] n'est donc pas `Send`. Sous Windows, le fil qui tient le
//! verrou peut le reprendre (mutex réentrant) : les sondes
//! ([`VerrouProfil::est_occupe`]) et les exécutions concurrentes doivent venir
//! d'autres fils ou processus, ce qui est le cas de la veille et du MCP.

use crate::erreur::{Erreur, Result};
use crate::profil::Profil;
use sha2::{Digest, Sha256};
use std::marker::PhantomData;
use std::path::Path;

/// Clé d'exclusion d'un profil (texte normalisé, jamais exposé tel quel).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CleProfil(String);

impl CleProfil {
    /// Clé d'un profil identifié.
    pub fn depuis_id(id: &str) -> CleProfil {
        CleProfil(format!("id:{}", id.to_lowercase()))
    }

    /// Clé d'un profil non identifié, d'après le chemin de son fichier
    /// (canonique s'il existe, sinon absolu), en minuscules.
    pub fn depuis_chemin(chemin: &Path) -> CleProfil {
        let absolu = chemin
            .canonicalize()
            .or_else(|_| std::path::absolute(chemin))
            .unwrap_or_else(|_| chemin.to_path_buf());
        CleProfil(format!(
            "chemin:{}",
            absolu.to_string_lossy().to_lowercase()
        ))
    }

    /// Texte de la clé (diagnostic local seulement).
    pub fn texte(&self) -> &str {
        &self.0
    }

    /// Empreinte : 32 caractères hexadécimaux de SHA-256(clé).
    pub fn empreinte(&self) -> String {
        let h = Sha256::digest(self.0.as_bytes());
        h.iter().take(16).map(|b| format!("{b:02x}")).collect()
    }

    /// Nom du mutex Windows.
    pub fn nom_mutex(&self) -> String {
        format!("Global\\SyncRust.Profil.{}", self.empreinte())
    }
}

/// Verrou d'un profil, tenu jusqu'à sa destruction.
pub struct VerrouProfil {
    _imp: imp::Verrou,
    /// Pas `Send` : un mutex Windows appartient au fil qui l'a pris.
    _fil: PhantomData<*const ()>,
}

impl std::fmt::Debug for VerrouProfil {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VerrouProfil")
    }
}

/// Issue d'une prise de verrou.
#[derive(Debug)]
pub enum PriseVerrou {
    /// Verrou pris.
    Pris(VerrouProfil),
    /// Verrou pris, mais abandonné par une exécution interrompue (processus
    /// tué) : à signaler au journal.
    PrisApresAbandon(VerrouProfil),
    /// Une autre exécution du profil est en cours.
    Occupe,
}

/// Message d'abandon d'une exécution refusée par le verrou.
pub const MESSAGE_OCCUPE: &str = "une exécution de ce profil est déjà en cours";

/// Avertissement d'un verrou abandonné.
pub const MESSAGE_ABANDONNE: &str =
    "l'exécution précédente s'est interrompue sans libérer le profil";

impl VerrouProfil {
    /// Clé d'exclusion d'un profil : son `id`, sinon le chemin du fichier
    /// (`chemin`, ou à défaut `profil.chemin_fichier`), sinon son nom et ses
    /// dossiers (profil construit en mémoire).
    pub fn cle(profil: &Profil, chemin: Option<&Path>) -> CleProfil {
        if let Some(id) = profil.id.as_deref().filter(|i| !i.trim().is_empty()) {
            return CleProfil::depuis_id(id);
        }
        if let Some(c) = chemin.or(profil.chemin_fichier.as_deref()) {
            return CleProfil::depuis_chemin(c);
        }
        let abs = |p: &Path| {
            std::path::absolute(p)
                .unwrap_or_else(|_| p.to_path_buf())
                .to_string_lossy()
                .to_lowercase()
        };
        CleProfil(format!(
            "memoire:{}\n{}\n{}",
            profil.nom.to_lowercase(),
            abs(&profil.gauche),
            abs(&profil.droite)
        ))
    }

    /// Prend le verrou sans attendre.
    pub fn prendre(cle: &CleProfil) -> Result<PriseVerrou> {
        Ok(match imp::prendre(cle)? {
            imp::Issue::Pris(v) => PriseVerrou::Pris(VerrouProfil::emballer(v)),
            imp::Issue::Abandonne(v) => PriseVerrou::PrisApresAbandon(VerrouProfil::emballer(v)),
            imp::Issue::Occupe => PriseVerrou::Occupe,
        })
    }

    /// Vrai si une exécution tient le verrou (sonde de la veille, pour ne pas
    /// multiplier les journaux d'abandon). Le verrou n'est pas gardé.
    pub fn est_occupe(cle: &CleProfil) -> Result<bool> {
        Ok(matches!(imp::prendre(cle)?, imp::Issue::Occupe))
    }

    fn emballer(v: imp::Verrou) -> VerrouProfil {
        VerrouProfil {
            _imp: v,
            _fil: PhantomData,
        }
    }
}

/// Ajoute un identifiant au fichier d'un profil qui n'en a pas
/// ([`crate::inserer_id`], écriture atomique) et le renvoie.
///
/// La clé du verrou passe alors du chemin à l'identifiant : le verrou du profil
/// SANS identifiant est tenu pendant l'ajout. Une exécution en cours le refuse
/// (sinon une seconde exécution, sous la nouvelle clé, démarrerait à côté d'elle).
pub fn ajouter_id(chemin: &Path) -> Result<String> {
    let profil = Profil::charger(chemin)?;
    let _verrou = match VerrouProfil::prendre(&VerrouProfil::cle(&profil, Some(chemin)))? {
        PriseVerrou::Pris(v) | PriseVerrou::PrisApresAbandon(v) => v,
        PriseVerrou::Occupe => {
            return Err(Erreur::Profil(format!(
                "identifiant non ajouté : {MESSAGE_OCCUPE} ; réessayer quand elle sera terminée"
            )))
        }
    };
    // Lu sous le verrou.
    let texte = std::fs::read_to_string(chemin).map_err(|e| Erreur::io(chemin, e))?;
    let (nouveau, id) = crate::profil_v05::inserer_id(&texte)?;
    let tmp = chemin.with_extension("toml.syncrust.tmp");
    std::fs::write(&tmp, nouveau)
        .and_then(|()| std::fs::rename(&tmp, chemin))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Erreur::io(chemin, e)
        })?;
    Ok(id)
}

/// Dossier des verrous hors Windows.
#[cfg(not(windows))]
fn dossier_verrous() -> std::path::PathBuf {
    std::env::temp_dir().join("syncrust-verrous")
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions, TryLockError};

    pub struct Verrou(File);

    impl Drop for Verrou {
        fn drop(&mut self) {
            // Libération explicite : un programme lancé au même moment par un
            // autre fil hérite un instant du descripteur (entre `fork` et
            // `exec`) ; la seule fermeture laisserait le verrou « occupé ».
            let _ = self.0.unlock();
        }
    }

    pub enum Issue {
        Pris(Verrou),
        #[allow(dead_code)]
        Abandonne(Verrou),
        Occupe,
    }

    pub fn prendre(cle: &CleProfil) -> Result<Issue> {
        let dossier = dossier_verrous();
        std::fs::create_dir_all(&dossier).map_err(|e| Erreur::io(&dossier, e))?;
        let chemin = dossier.join(format!("{}.lock", cle.empreinte()));
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&chemin)
            .map_err(|e| Erreur::io(&chemin, e))?;
        match f.try_lock() {
            Ok(()) => Ok(Issue::Pris(Verrou(f))),
            Err(TryLockError::WouldBlock) => Ok(Issue::Occupe),
            Err(TryLockError::Error(e)) => Err(Erreur::io(&chemin, e)),
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::win::texte_large;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

    pub struct Verrou(HANDLE);

    impl Drop for Verrou {
        fn drop(&mut self) {
            // SAFETY: `self.0` est un HANDLE de mutex valide, obtenu par
            // CreateMutexW et possédé par ce fil (WaitForSingleObject réussi
            // dans `prendre`) ; il n'est libéré et fermé qu'ici, une seule fois.
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    pub enum Issue {
        Pris(Verrou),
        Abandonne(Verrou),
        Occupe,
    }

    pub fn prendre(cle: &CleProfil) -> Result<Issue> {
        let nom = texte_large(&cle.nom_mutex());
        // SAFETY: `nom` est une chaîne UTF-16 terminée par un zéro qui vit
        // pendant l'appel ; attributs de sécurité nuls (défaut) ; pas de prise
        // initiale (FALSE).
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, nom.as_ptr()) };
        if h.is_null() {
            // SAFETY: lecture du code d'erreur du fil, sans argument.
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED {
                // Mutex d'un autre utilisateur : prudence, occupé.
                return Ok(Issue::Occupe);
            }
            return Err(Erreur::Profil(format!(
                "verrou du profil impossible à créer (erreur Windows {code})"
            )));
        }
        // SAFETY: `h` est un HANDLE de mutex valide (non nul) ; délai nul.
        let attente = unsafe { WaitForSingleObject(h, 0) };
        match attente {
            WAIT_OBJECT_0 => Ok(Issue::Pris(Verrou(h))),
            WAIT_ABANDONED => Ok(Issue::Abandonne(Verrou(h))),
            autre => {
                // SAFETY: `h` est valide et n'est pas possédé : seule la
                // fermeture est nécessaire.
                unsafe { CloseHandle(h) };
                if autre == WAIT_TIMEOUT {
                    Ok(Issue::Occupe)
                } else {
                    Err(Erreur::Profil(format!(
                        "verrou du profil illisible (attente : {autre})"
                    )))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    #[test]
    fn cles_et_empreintes() {
        let mut p = Profil::nouveau("Photos", "g", "d", Mode::Miroir);
        let memoire = VerrouProfil::cle(&p, None);
        assert!(memoire.texte().starts_with("memoire:photos"));
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("Photos.toml");
        std::fs::write(&f, "").unwrap();
        let par_chemin = VerrouProfil::cle(&p, Some(&f));
        assert!(par_chemin.texte().starts_with("chemin:"));
        p.id = Some("ABC-1".into());
        let par_id = VerrouProfil::cle(&p, Some(&f));
        assert_eq!(par_id, CleProfil::depuis_id("abc-1"));
        assert_eq!(par_id.empreinte().len(), 32);
        assert!(par_id.nom_mutex().starts_with("Global\\SyncRust.Profil."));
        assert!(!par_id.nom_mutex().contains("abc"));
        assert_ne!(par_id.empreinte(), par_chemin.empreinte());
    }

    #[test]
    fn identifiant_refuse_pendant_une_execution() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("p.toml");
        let texte = "# commentaire\nnom = \"p\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n";
        std::fs::write(&f, texte).unwrap();
        let p = Profil::charger(&f).unwrap();
        // Exécution en cours (même clé que le moteur), dans ce fil ; l'ajout
        // vient d'un autre, comme d'un autre processus.
        let PriseVerrou::Pris(v) = VerrouProfil::prendre(&VerrouProfil::cle(&p, None)).unwrap()
        else {
            panic!("verrou occupé");
        };
        let ajouter = || {
            let f = f.clone();
            std::thread::spawn(move || ajouter_id(&f).map_err(|e| e.to_string()))
                .join()
                .unwrap()
        };
        let e = ajouter().unwrap_err();
        assert!(e.contains("déjà en cours"), "{e}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), texte);
        drop(v);
        let id = ajouter().unwrap();
        assert_eq!(Profil::charger(&f).unwrap().id, Some(id));
        assert!(std::fs::read_to_string(&f)
            .unwrap()
            .contains("# commentaire"));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn verrou_exclusif_puis_libere() {
        let cle = CleProfil::depuis_id(&format!("test-{}", std::process::id()));
        let v = match VerrouProfil::prendre(&cle).unwrap() {
            PriseVerrou::Pris(v) => v,
            autre => panic!("{autre:?}"),
        };
        // Un autre fil voit le verrou occupé (sous Windows, le fil qui tient
        // un mutex peut le reprendre : les sondes viennent d'autres fils).
        let sonde = |cle: &CleProfil| {
            let c = cle.clone();
            std::thread::spawn(move || {
                (
                    VerrouProfil::est_occupe(&c).unwrap(),
                    matches!(VerrouProfil::prendre(&c).unwrap(), PriseVerrou::Occupe),
                )
            })
            .join()
            .unwrap()
        };
        assert_eq!(sonde(&cle), (true, true));
        drop(v);
        assert_eq!(sonde(&cle), (false, false));
        assert!(matches!(
            VerrouProfil::prendre(&cle).unwrap(),
            PriseVerrou::Pris(_)
        ));
    }
}
