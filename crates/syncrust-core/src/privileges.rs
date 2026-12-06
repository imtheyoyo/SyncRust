//! Élévation et privilèges du processus (Windows). Partagé par la sécurité NTFS
//! (lot A) et la lecture de sauvegarde (lot B).
//!
//! Hors Windows, [`est_eleve`] et [`activer`] renvoient toujours faux.

/// Privilège Windows que SyncRust peut activer sur son propre jeton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Active le privilège sur le jeton du processus. Vrai seulement si le
/// privilège est désormais actif (un privilège absent du jeton, cas d'un
/// utilisateur non élevé, donne faux : `ERROR_NOT_ALL_ASSIGNED`). Faux hors Windows.
pub fn activer(p: Privilege) -> bool {
    imp::activer(p)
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

    pub fn activer(p: Privilege) -> bool {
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
        if trouve == 0 {
            return false;
        }
        let Some(jeton) = Jeton::ouvrir(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY) else {
            return false;
        };
        let nouveau = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: `jeton.0` est un handle valide ouvert avec le droit
        // d'ajuster les privilèges ; `nouveau` est lu pendant l'appel ; les
        // paramètres d'état précédent sont nuls (aucune sauvegarde demandée).
        let ok = unsafe {
            AdjustTokenPrivileges(
                jeton.0,
                0,
                &nouveau,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        // `AdjustTokenPrivileges` réussit même si le privilège n'est pas dans
        // le jeton : seul `GetLastError` == 0 prouve qu'il est actif.
        // SAFETY: lecture du dernier code d'erreur du thread, sans argument.
        let code = unsafe { GetLastError() };
        ok != 0 && code == ERROR_SUCCESS
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Privilege;

    pub fn est_eleve() -> bool {
        false
    }

    pub fn activer(_p: Privilege) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_windows() {
        assert_eq!(Privilege::Sauvegarde.nom_windows(), "SeBackupPrivilege");
        assert_eq!(Privilege::Securite.nom_windows(), "SeSecurityPrivilege");
        assert_eq!(
            Privilege::LienSymbolique.nom_windows(),
            "SeCreateSymbolicLinkPrivilege"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn faux_hors_windows() {
        assert!(!est_eleve());
        assert!(!activer(Privilege::Sauvegarde));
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
        assert!(activer(Privilege::Sauvegarde));
    }
}
