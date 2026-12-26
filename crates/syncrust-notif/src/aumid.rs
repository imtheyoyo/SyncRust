//! Identifiant des toasts (AUMID) d'une application portable non empaquetée
//! (`docs/PLAN_v0.5.md` §6.2, décision P1 acceptée par l'utilisateur).
//!
//! Windows n'affiche les toasts d'une application non empaquetée que si son
//! AUMID est inscrit. SyncRust écrit **une seule clé**, sous **HKCU
//! uniquement** (jamais HKLM), et **seulement** sur commande explicite :
//!
//! - `syncrust notifications enregistrer` : crée
//!   `HKCU\Software\Classes\AppUserModelId\<aumid>` (`DisplayName`,
//!   `IconUri` vers `data\syncrust.png`) ;
//! - `syncrust notifications desenregistrer` : retire cette clé.
//!
//! Aucune autre partie de SyncRust n'écrit dans le registre : le moteur, la
//! veille et le serveur MCP ne font que **lire** la clé ([`est_enregistre`])
//! avant d'afficher un toast.

use std::path::PathBuf;
use syncrust_core::{Erreur, Result};

/// Racine de la clé, relative à HKCU (constante : jamais HKLM).
pub const RACINE_HKCU: &str = r"Software\Classes\AppUserModelId";

/// Inscription demandée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InscriptionAumid {
    /// Identifiant (`[notifications] aumid`, défaut `SyncRust.Portable`).
    pub aumid: String,
    /// Nom affiché dans le toast.
    pub nom_affiche: String,
    /// Icône (`data\syncrust.png`), facultative.
    pub icone: Option<PathBuf>,
}

/// Chemin de la clé sous HKCU pour `aumid` (pur). Refuse un identifiant vide
/// ou qui sortirait de [`RACINE_HKCU`] (`\`, `/`, caractères de contrôle).
pub fn cle_hkcu(aumid: &str) -> Result<String> {
    let valide = !aumid.is_empty()
        && aumid.len() <= 128
        && aumid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if !valide {
        return Err(Erreur::Profil(format!(
            "identifiant des notifications invalide : « {aumid} »"
        )));
    }
    Ok(format!(r"{RACINE_HKCU}\{aumid}"))
}

/// Inscrit l'AUMID sous HKCU : crée (ou met à jour) la clé
/// `HKCU\Software\Classes\AppUserModelId\<aumid>` avec `DisplayName` et, si
/// l'icône existe, `IconUri`. Commande explicite seulement (P1).
pub fn enregistrer(inscription: &InscriptionAumid) -> Result<()> {
    let cle = cle_hkcu(&inscription.aumid)?;
    if inscription.nom_affiche.trim().is_empty() || inscription.nom_affiche.contains('\0') {
        return Err(Erreur::Profil(
            "nom affiché des notifications vide ou invalide".into(),
        ));
    }
    imp::enregistrer(&cle, inscription)
}

/// Retire la clé de l'AUMID (commande explicite seulement). Rend `false` si
/// elle n'existait pas. Seule la clé `<aumid>` est retirée, jamais
/// [`RACINE_HKCU`].
pub fn desenregistrer(aumid: &str) -> Result<bool> {
    let cle = cle_hkcu(aumid)?;
    imp::desenregistrer(&cle)
}

/// Vrai si l'AUMID est inscrit (lecture seule). Hors Windows : toujours faux.
pub fn est_enregistre(aumid: &str) -> Result<bool> {
    let cle = cle_hkcu(aumid)?;
    imp::est_enregistre(&cle)
}

#[cfg(windows)]
mod imp {
    use super::InscriptionAumid;
    use syncrust_core::{Erreur, Result};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn large(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn erreur(action: &str, code: u32) -> Erreur {
        Erreur::Profil(format!(
            "{action} de l'identifiant des notifications impossible (code Windows {code})"
        ))
    }

    /// Clé ouverte, fermée par `Drop`.
    struct Cle(HKEY);

    impl Drop for Cle {
        fn drop(&mut self) {
            // SAFETY: `self.0` est une clé ouverte par RegCreateKeyExW ou
            // RegOpenKeyExW et fermée une seule fois, ici.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn ecrire(cle: &Cle, nom: &str, valeur: &str) -> Result<()> {
        let n = large(nom);
        let v = large(valeur);
        let octets = u32::try_from(v.len() * 2).map_err(|_| erreur("Inscription", 0))?;
        // SAFETY: `cle.0` est une clé ouverte en écriture ; `n` et `v` sont des
        // chaînes UTF-16 terminées par 0 qui vivent pendant l'appel ; `octets`
        // est la taille exacte de `v` (zéro final compris), comme l'exige REG_SZ.
        let r = unsafe { RegSetValueExW(cle.0, n.as_ptr(), 0, REG_SZ, v.as_ptr().cast(), octets) };
        if r != ERROR_SUCCESS {
            return Err(erreur("Inscription", r));
        }
        Ok(())
    }

    pub fn enregistrer(chemin: &str, i: &InscriptionAumid) -> Result<()> {
        let sous_cle = large(chemin);
        let mut h: HKEY = std::ptr::null_mut();
        // SAFETY: HKEY_CURRENT_USER est une clé prédéfinie (jamais HKLM) ;
        // `sous_cle` est terminée par 0 ; classe et attributs de sécurité nuls
        // (valeurs par défaut) ; `h` reçoit la clé, fermée par `Cle`.
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sous_cle.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        if r != ERROR_SUCCESS {
            return Err(erreur("Inscription", r));
        }
        let cle = Cle(h);
        ecrire(&cle, "DisplayName", i.nom_affiche.trim())?;
        if let Some(icone) = i.icone.as_ref().filter(|p| p.is_file()) {
            ecrire(&cle, "IconUri", &icone.to_string_lossy())?;
        }
        Ok(())
    }

    pub fn desenregistrer(chemin: &str) -> Result<bool> {
        let sous_cle = large(chemin);
        // SAFETY: suppression de la seule sous-clé `<aumid>` sous
        // HKEY_CURRENT_USER (chemin validé par `cle_hkcu`) ; `sous_cle` est
        // terminée par 0. RegDeleteKeyW ne supprime pas de sous-clés.
        let r = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, sous_cle.as_ptr()) };
        match r {
            ERROR_SUCCESS => Ok(true),
            ERROR_FILE_NOT_FOUND => Ok(false),
            code => Err(erreur("Retrait", code)),
        }
    }

    pub fn est_enregistre(chemin: &str) -> Result<bool> {
        let sous_cle = large(chemin);
        let mut h: HKEY = std::ptr::null_mut();
        // SAFETY: ouverture en lecture seule sous HKEY_CURRENT_USER ;
        // `sous_cle` est terminée par 0 ; `h` est fermée par `Cle` en cas de succès.
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sous_cle.as_ptr(), 0, KEY_READ, &mut h) };
        match r {
            ERROR_SUCCESS => {
                drop(Cle(h));
                Ok(true)
            }
            ERROR_FILE_NOT_FOUND => Ok(false),
            code => Err(erreur("Lecture", code)),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::InscriptionAumid;
    use syncrust_core::{Erreur, Result};

    fn hors_windows() -> Erreur {
        Erreur::Profil("l'identifiant des notifications ne s'inscrit que sous Windows".into())
    }

    pub fn enregistrer(_chemin: &str, _i: &InscriptionAumid) -> Result<()> {
        Err(hors_windows())
    }

    pub fn desenregistrer(_chemin: &str) -> Result<bool> {
        Err(hors_windows())
    }

    pub fn est_enregistre(_chemin: &str) -> Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cle_sous_hkcu_seulement() {
        assert_eq!(
            cle_hkcu("SyncRust.Portable").unwrap(),
            r"Software\Classes\AppUserModelId\SyncRust.Portable"
        );
        for mauvais in ["", r"..\..\Run", "a/b", "a b", "a\u{0}"] {
            assert!(cle_hkcu(mauvais).is_err(), "{mauvais:?}");
        }
        assert!(desenregistrer("x y").is_err());
        assert!(est_enregistre(r"a\b").is_err());
        assert!(enregistrer(&InscriptionAumid {
            aumid: "SyncRust.Portable".into(),
            nom_affiche: "".into(),
            icone: None,
        })
        .is_err());
    }
}
