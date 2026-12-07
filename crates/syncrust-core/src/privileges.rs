//! Élévation et privilèges du processus (Windows). Partagé par la sécurité NTFS
//! (lot A) et la lecture de sauvegarde (lot B).
//!
//! Un privilège n'est activé que le temps d'une opération : [`GardePrivileges`]
//! mémorise l'état précédent du jeton et le rétablit à sa destruction (un
//! serveur long ne garde pas `SeRestorePrivilege` ou `SeSecurityPrivilege`
//! activés pour toute la vie du processus). Le jeton étant commun à tous les
//! threads, les gardes simultanées sont comptées : le privilège n'est
//! rétabli qu'à la destruction de la dernière.
//!
//! Hors Windows, [`est_eleve`] renvoie toujours faux et aucun privilège
//! ne s'active.

use std::sync::{Arc, LazyLock, Mutex};

/// Privilège Windows que SyncRust peut activer sur son propre jeton.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Privilege {
    /// `SeBackupPrivilege` : lire un fichier malgré ses ACL.
    Sauvegarde,
    /// `SeRestorePrivilege` : écrire un fichier malgré ses ACL.
    Restauration,
    /// `SeSecurityPrivilege` : lire et écrire la SACL.
    Securite,
    /// `SeTakeOwnershipPrivilege` : prendre possession d'un objet.
    PriseDePossession,
    /// `SeCreateSymbolicLinkPrivilege` : créer des liens symboliques.
    LienSymbolique,
}

impl Privilege {
    /// Nom Windows du privilège.
    pub fn nom_windows(self) -> &'static str {
        match self {
            Privilege::Sauvegarde => "SeBackupPrivilege",
            Privilege::Restauration => "SeRestorePrivilege",
            Privilege::Securite => "SeSecurityPrivilege",
            Privilege::PriseDePossession => "SeTakeOwnershipPrivilege",
            Privilege::LienSymbolique => "SeCreateSymbolicLinkPrivilege",
        }
    }
}

/// Le processus tourne-t-il avec un jeton élevé (administrateur) ?
/// Faux hors Windows, et faux si le jeton est illisible.
pub fn est_eleve() -> bool {
    imp::est_eleve()
}

/// Accès au jeton du processus (abstraction : le jeton réel sous Windows, un
/// faux dans les tests).
pub trait Jeton: Send + Sync {
    /// Active le privilège. Renvoie `None` si le privilège n'est pas actif
    /// après l'appel (absent du jeton : utilisateur non élevé), sinon
    /// `Some(etat_precedent)` où `etat_precedent` vaut vrai s'il était déjà actif.
    fn activer(&self, p: Privilege) -> Option<bool>;

    /// Remet le privilège dans l'état `actif` (le rétablissement ne peut pas échouer
    /// de façon utile : une erreur est ignorée).
    fn regler(&self, p: Privilege, actif: bool);
}

/// Jeton réel du processus (sans effet hors Windows).
struct JetonSysteme;

impl Jeton for JetonSysteme {
    fn activer(&self, p: Privilege) -> Option<bool> {
        imp::activer(p)
    }

    fn regler(&self, p: Privilege, actif: bool) {
        imp::regler(p, actif);
    }
}

/// Privilège tenu : nombre de gardes qui l'utilisent et état d'avant la première.
#[derive(Debug)]
struct Tenu {
    privilege: Privilege,
    gardes: usize,
    etat_initial: bool,
}

/// Comptage des privilèges activés sur un jeton.
pub struct Registre {
    jeton: Box<dyn Jeton>,
    tenus: Mutex<Vec<Tenu>>,
}

impl std::fmt::Debug for Registre {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registre").finish_non_exhaustive()
    }
}

impl Registre {
    /// Registre sur un jeton donné.
    pub fn nouveau(jeton: Box<dyn Jeton>) -> Self {
        Registre {
            jeton,
            tenus: Mutex::new(Vec::new()),
        }
    }

    /// Une garde de plus sur `p` ; active le privilège à la première. Faux si
    /// le privilège est indisponible.
    fn prendre(&self, p: Privilege) -> bool {
        let mut tenus = self.tenus.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = tenus.iter_mut().find(|t| t.privilege == p) {
            t.gardes += 1;
            return true;
        }
        match self.jeton.activer(p) {
            Some(etat_initial) => {
                tenus.push(Tenu {
                    privilege: p,
                    gardes: 1,
                    etat_initial,
                });
                true
            }
            None => false,
        }
    }

    /// Une garde de moins sur `p` ; rétablit l'état d'origine à la dernière.
    fn rendre(&self, p: Privilege) {
        let mut tenus = self.tenus.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = tenus.iter().position(|t| t.privilege == p) else {
            return;
        };
        tenus[i].gardes -= 1;
        if tenus[i].gardes == 0 {
            let t = tenus.swap_remove(i);
            if !t.etat_initial {
                self.jeton.regler(p, false);
            }
        }
    }
}

/// Registre du jeton réel du processus.
static SYSTEME: LazyLock<Arc<Registre>> =
    LazyLock::new(|| Arc::new(Registre::nouveau(Box::new(JetonSysteme))));

/// Privilèges activés pour la durée de vie de la garde : à la destruction,
/// chaque privilège que la garde a fait passer de inactif à actif est rétabli
/// à l'état inactif (sauf si une autre garde l'utilise encore).
#[derive(Debug, Default)]
pub struct GardePrivileges {
    registre: Option<Arc<Registre>>,
    tenus: Vec<Privilege>,
}

impl GardePrivileges {
    /// Garde sur le jeton du processus, sans privilège pour l'instant.
    pub fn nouvelle() -> Self {
        Self::sur_registre(Arc::clone(&SYSTEME))
    }

    /// Garde sur un registre donné (tests).
    pub fn sur_registre(registre: Arc<Registre>) -> Self {
        GardePrivileges {
            registre: Some(registre),
            tenus: Vec::new(),
        }
    }

    /// Garde sans effet : aucun privilège n'est jamais actif.
    pub fn inerte() -> Self {
        GardePrivileges::default()
    }

    /// Active `p` pour la durée de la garde. Vrai seulement si le privilège
    /// est désormais actif (un privilège absent du jeton, cas d'un utilisateur
    /// non élevé, donne faux ; faux aussi hors Windows).
    pub fn activer(&mut self, p: Privilege) -> bool {
        if self.tenus.contains(&p) {
            return true;
        }
        let Some(registre) = &self.registre else {
            return false;
        };
        if registre.prendre(p) {
            self.tenus.push(p);
            true
        } else {
            false
        }
    }

    /// Cette garde tient-elle `p` ?
    pub fn actif(&self, p: Privilege) -> bool {
        self.tenus.contains(&p)
    }
}

impl Drop for GardePrivileges {
    fn drop(&mut self) {
        if let Some(registre) = &self.registre {
            for p in self.tenus.drain(..) {
                registre.rendre(p);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::Privilege;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS, HANDLE, LUID};
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenElevation,
        LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION,
        TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// Jeton du processus, fermé à la destruction.
    struct Jeton(HANDLE);

    impl Jeton {
        fn ouvrir(acces: u32) -> Option<Jeton> {
            let mut h: HANDLE = std::ptr::null_mut();
            // SAFETY: `GetCurrentProcess` renvoie un pseudo-handle toujours
            // valide ; `h` est un emplacement valide où le système écrit le
            // handle du jeton, que `Jeton` referme ensuite.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), acces, &mut h) };
            (ok != 0 && !h.is_null()).then_some(Jeton(h))
        }
    }

    impl Drop for Jeton {
        fn drop(&mut self) {
            // SAFETY: le handle a été obtenu par `OpenProcessToken` et n'est
            // fermé qu'ici, une seule fois.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub fn est_eleve() -> bool {
        let Some(jeton) = Jeton::ouvrir(TOKEN_QUERY) else {
            return false;
        };
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut retour: u32 = 0;
        // SAFETY: `elevation` et `retour` sont des emplacements valides ; la
        // taille passée est celle de `elevation`, que le système remplit.
        let ok = unsafe {
            GetTokenInformation(
                jeton.0,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut retour,
            )
        };
        ok != 0 && elevation.TokenIsElevated != 0
    }

    /// LUID d'un privilège, `None` si le nom est inconnu du système.
    fn luid(p: Privilege) -> Option<LUID> {
        let nom: Vec<u16> = p
            .nom_windows()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        // SAFETY: `nom` est une chaîne UTF-16 terminée par 0, vivante pendant
        // l'appel ; `luid` est un emplacement valide ; le nom de système nul
        // désigne la machine locale.
        let trouve = unsafe { LookupPrivilegeValueW(std::ptr::null(), nom.as_ptr(), &mut luid) };
        (trouve != 0).then_some(luid)
    }

    fn demande(luid: LUID, attributs: u32) -> TOKEN_PRIVILEGES {
        TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: attributs,
            }],
        }
    }

    /// Active le privilège et renvoie son état précédent (vrai : il l'était
    /// déjà). `None` si le privilège n'est pas actif après l'appel.
    pub fn activer(p: Privilege) -> Option<bool> {
        let luid = luid(p)?;
        let jeton = Jeton::ouvrir(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
        let nouveau = demande(luid, SE_PRIVILEGE_ENABLED);
        let mut ancien = demande(luid, 0);
        let mut retour: u32 = 0;
        // SAFETY: `jeton.0` est un handle valide ouvert avec le droit
        // d'ajuster les privilèges ; `nouveau` est lu pendant l'appel ;
        // `ancien` est un tampon valide de la taille passée, où le système
        // écrit l'état précédent des seuls privilèges modifiés ; `retour` est
        // un emplacement valide.
        let ok = unsafe {
            AdjustTokenPrivileges(
                jeton.0,
                0,
                &nouveau,
                std::mem::size_of::<TOKEN_PRIVILEGES>() as u32,
                &mut ancien,
                &mut retour,
            )
        };
        // `AdjustTokenPrivileges` réussit même si le privilège n'est pas dans
        // le jeton : seul `GetLastError` == 0 prouve qu'il est actif.
        // SAFETY: lecture du dernier code d'erreur du thread, sans argument.
        let code = unsafe { GetLastError() };
        if ok == 0 || code != ERROR_SUCCESS {
            return None;
        }
        // Aucun privilège modifié : il était déjà actif.
        Some(
            ancien.PrivilegeCount == 0
                || ancien.Privileges[0].Attributes & SE_PRIVILEGE_ENABLED != 0,
        )
    }

    /// Remet le privilège à l'état demandé (erreur ignorée : rien d'utile à faire).
    pub fn regler(p: Privilege, actif: bool) {
        let (Some(luid), Some(jeton)) = (
            luid(p),
            Jeton::ouvrir(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY),
        ) else {
            return;
        };
        let etat = demande(luid, if actif { SE_PRIVILEGE_ENABLED } else { 0 });
        // SAFETY: `jeton.0` est un handle valide ouvert avec le droit
        // d'ajuster les privilèges ; `etat` est lu pendant l'appel ; les
        // paramètres d'état précédent sont nuls (aucune sauvegarde demandée).
        unsafe {
            AdjustTokenPrivileges(
                jeton.0,
                0,
                &etat,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Privilege;

    pub fn est_eleve() -> bool {
        false
    }

    pub fn activer(_p: Privilege) -> Option<bool> {
        None
    }

    pub fn regler(_p: Privilege, _actif: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn noms_windows() {
        assert_eq!(Privilege::Sauvegarde.nom_windows(), "SeBackupPrivilege");
        assert_eq!(Privilege::Securite.nom_windows(), "SeSecurityPrivilege");
        assert_eq!(
            Privilege::LienSymbolique.nom_windows(),
            "SeCreateSymbolicLinkPrivilege"
        );
    }

    /// Jeton factice : états courants et historique des appels.
    #[derive(Default)]
    struct Faux {
        /// État de chaque privilège présent dans le jeton.
        etats: Mutex<Vec<(Privilege, bool)>>,
        appels: Mutex<Vec<String>>,
    }

    impl Faux {
        fn avec(etats: &[(Privilege, bool)]) -> Arc<Faux> {
            Arc::new(Faux {
                etats: Mutex::new(etats.to_vec()),
                appels: Mutex::default(),
            })
        }

        fn etat(&self, p: Privilege) -> Option<bool> {
            let e = self.etats.lock().unwrap();
            e.iter().find(|(q, _)| *q == p).map(|(_, a)| *a)
        }
    }

    struct Partage(Arc<Faux>);

    impl Jeton for Partage {
        fn activer(&self, p: Privilege) -> Option<bool> {
            self.0.appels.lock().unwrap().push(format!("activer {p:?}"));
            let mut e = self.0.etats.lock().unwrap();
            let (_, actif) = e.iter_mut().find(|(q, _)| *q == p)?;
            Some(std::mem::replace(actif, true))
        }

        fn regler(&self, p: Privilege, actif: bool) {
            self.0
                .appels
                .lock()
                .unwrap()
                .push(format!("regler {p:?} {actif}"));
            let mut e = self.0.etats.lock().unwrap();
            if let Some((_, a)) = e.iter_mut().find(|(q, _)| *q == p) {
                *a = actif;
            }
        }
    }

    fn registre(faux: &Arc<Faux>) -> Arc<Registre> {
        Arc::new(Registre::nouveau(Box::new(Partage(Arc::clone(faux)))))
    }

    #[test]
    fn la_garde_retablit_l_etat_precedent() {
        let faux = Faux::avec(&[
            (Privilege::Restauration, false),
            (Privilege::Securite, true),
        ]);
        let reg = registre(&faux);
        {
            let mut g = GardePrivileges::sur_registre(Arc::clone(&reg));
            assert!(g.activer(Privilege::Restauration));
            assert!(g.activer(Privilege::Securite));
            assert!(g.actif(Privilege::Restauration));
            assert_eq!(faux.etat(Privilege::Restauration), Some(true));
        }
        // Désactivé de nouveau ; celui qui était déjà actif reste actif et
        // n'est pas touché.
        assert_eq!(faux.etat(Privilege::Restauration), Some(false));
        assert_eq!(faux.etat(Privilege::Securite), Some(true));
        let appels = faux.appels.lock().unwrap().clone();
        assert_eq!(
            appels,
            [
                "activer Restauration",
                "activer Securite",
                "regler Restauration false"
            ]
        );
    }

    #[test]
    fn privilege_absent_du_jeton() {
        let faux = Faux::avec(&[]);
        let mut g = GardePrivileges::sur_registre(registre(&faux));
        assert!(!g.activer(Privilege::Sauvegarde));
        assert!(!g.actif(Privilege::Sauvegarde));
    }

    #[test]
    fn gardes_imbriquees_ou_croisees_comptees() {
        let faux = Faux::avec(&[(Privilege::Sauvegarde, false)]);
        let reg = registre(&faux);
        let mut a = GardePrivileges::sur_registre(Arc::clone(&reg));
        let mut b = GardePrivileges::sur_registre(Arc::clone(&reg));
        assert!(a.activer(Privilege::Sauvegarde));
        assert!(b.activer(Privilege::Sauvegarde));
        // Activer deux fois sur la même garde ne compte qu'une fois.
        assert!(b.activer(Privilege::Sauvegarde));
        // `a` (la première) disparaît : `b` garde le privilège.
        drop(a);
        assert_eq!(faux.etat(Privilege::Sauvegarde), Some(true));
        drop(b);
        assert_eq!(faux.etat(Privilege::Sauvegarde), Some(false));
        // Une nouvelle garde réactive puis rétablit.
        let mut c = GardePrivileges::sur_registre(reg);
        assert!(c.activer(Privilege::Sauvegarde));
        drop(c);
        assert_eq!(faux.etat(Privilege::Sauvegarde), Some(false));
    }

    #[test]
    fn garde_inerte_n_active_rien() {
        let mut g = GardePrivileges::inerte();
        assert!(!g.activer(Privilege::Sauvegarde));
    }

    #[cfg(not(windows))]
    #[test]
    fn faux_hors_windows() {
        assert!(!est_eleve());
        let mut g = GardePrivileges::nouvelle();
        assert!(!g.activer(Privilege::Sauvegarde));
    }

    /// Règle des tests réservés à l'administrateur (plan v0.3 §7) : sans
    /// `SYNCRUST_CI_ADMIN`, un processus non élevé passe sans rien vérifier ;
    /// avec la variable, l'élévation est exigée.
    #[cfg(windows)]
    #[test]
    fn eleve_en_ci() {
        if std::env::var_os("SYNCRUST_CI_ADMIN").is_none() && !est_eleve() {
            eprintln!("ignoré : non élevé");
            return;
        }
        assert!(est_eleve(), "SYNCRUST_CI_ADMIN exige un processus élevé");
        let mut g = GardePrivileges::nouvelle();
        assert!(g.activer(Privilege::Sauvegarde));
        drop(g);
    }

    /// Le privilège activé par une garde est bien retiré du jeton à sa
    /// destruction (relecture du vrai jeton).
    #[cfg(windows)]
    #[test]
    fn garde_reelle_retablit_le_jeton() {
        if !est_eleve() {
            eprintln!("ignoré : non élevé");
            return;
        }
        // `SeRestorePrivilege` est désactivé par défaut sur un jeton élevé.
        let jeton = JetonSysteme;
        let avant = jeton.activer(Privilege::Restauration);
        if avant != Some(false) {
            eprintln!("ignoré : privilège déjà actif ou absent");
            return;
        }
        jeton.regler(Privilege::Restauration, false);
        {
            let mut g = GardePrivileges::nouvelle();
            assert!(g.activer(Privilege::Restauration));
            assert_eq!(jeton.activer(Privilege::Restauration), Some(true));
        }
        // Après la garde : de nouveau inactif (l'activation d'essai le dit).
        assert_eq!(jeton.activer(Privilege::Restauration), Some(false));
        jeton.regler(Privilege::Restauration, false);
    }
}
