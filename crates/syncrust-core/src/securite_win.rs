//! Version Windows de la sécurité NTFS : `GetNamedSecurityInfoW`,
//! `SetNamedSecurityInfoW`, conversions SDDL, informations de volume.
//!
//! Compilé seulement sous Windows (vérifié par la CI). Le noyau pur (SDDL
//! normalisé, déclassement) est dans `securite.rs`, testé sous Linux.

use super::Composants;
use crate::win::chemin_large;
use std::io;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorGroup,
    GetSecurityDescriptorOwner, GetSecurityDescriptorSacl, GetTokenInformation, TokenUser, ACL,
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SACL_SECURITY_INFORMATION,
    SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileAttributesW, GetVolumeInformationW, GetVolumePathNameW, SetFileAttributesW,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Valeur renvoyée par `GetFileAttributesW` en cas d'échec.
const ATTRIBUTS_INVALIDES: u32 = 0xFFFF_FFFF;

/// Mémoire allouée par le système (`LocalAlloc`), libérée à la destruction.
struct MemoireLocale(*mut core::ffi::c_void);

impl Drop for MemoireLocale {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: le pointeur a été alloué par le système avec `LocalAlloc`
            // (convention des fonctions de sécurité) et n'est libéré qu'ici.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// Code d'erreur Win32 renvoyé par une fonction de sécurité, en `io::Error`.
fn erreur_win32(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn en_utf16_nul(texte: &str) -> Vec<u16> {
    texte.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Lit une chaîne UTF-16 terminée par 0 allouée par le système.
///
/// # Safety
/// `p` doit pointer sur une chaîne UTF-16 terminée par 0, valide.
unsafe fn lire_pwstr(p: *const u16) -> String {
    let mut n = 0usize;
    // SAFETY: la chaîne est terminée par 0 (contrat de la fonction).
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    // SAFETY: `n` unités ont été lues juste avant, jusqu'au 0.
    let unites = unsafe { std::slice::from_raw_parts(p, n) };
    String::from_utf16_lossy(unites)
}

/// Lit le SDDL de `chemin` pour les composants `info` (bits
/// `SECURITY_INFORMATION`). Ne modifie rien. `GetNamedSecurityInfoW` SUIT les
/// points d'analyse : sur un lien (symbolique ou jonction), c'est le
/// descripteur de la CIBLE qui est lu, pas celui du lien.
pub(super) fn lire_sddl(chemin: &Path, info: u32) -> io::Result<String> {
    let nom = chemin_large(chemin);
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0 ; les sorties
    // propriétaire, groupe, DACL et SACL sont nulles (non demandées) ; `sd`
    // reçoit le descripteur alloué par le système, libéré par `MemoireLocale`.
    let code = unsafe {
        GetNamedSecurityInfoW(
            nom.as_ptr(),
            SE_FILE_OBJECT,
            info,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(erreur_win32(code));
    }
    let _sd = MemoireLocale(sd);
    let mut texte: *mut u16 = std::ptr::null_mut();
    let mut longueur: u32 = 0;
    // SAFETY: `sd` est un descripteur valide ; `texte` et `longueur` sont des
    // emplacements valides ; la chaîne est allouée par le système.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            info,
            &mut texte,
            &mut longueur,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let _texte = MemoireLocale(texte.cast());
    // SAFETY: la conversion a réussi : `texte` est une chaîne UTF-16 terminée par 0.
    Ok(unsafe { lire_pwstr(texte) })
}

/// Applique à `cible` les composants `c` du descripteur décrit par `sddl`
/// (texte SDDL : seules les ACE explicites doivent y figurer). Le drapeau
/// « protégé » de la DACL du SDDL est reporté ; sinon l'héritage est rétabli et
/// le système recalcule les ACE héritées depuis le dossier parent.
pub(super) fn appliquer_sddl(cible: &Path, sddl: &str, c: Composants) -> io::Result<()> {
    let nom = chemin_large(cible);
    let texte = en_utf16_nul(sddl);
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `texte` est une chaîne UTF-16 terminée par 0 ; `sd` reçoit un
    // descripteur alloué par le système, libéré par `MemoireLocale` ; la taille
    // n'est pas demandée.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            texte.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let _sd = MemoireLocale(sd);

    let mut proprietaire: PSID = std::ptr::null_mut();
    let mut groupe: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let (mut present_dacl, mut present_sacl, mut defaut) = (0i32, 0i32, 0i32);
    let mut controle: u16 = 0;
    let mut revision: u32 = 0;
    // SAFETY: `sd` est un descripteur valide ; tous les emplacements de sortie
    // sont valides ; les pointeurs obtenus pointent DANS `sd`, qui reste vivant
    // jusqu'à la fin de la fonction.
    unsafe {
        GetSecurityDescriptorOwner(sd, &mut proprietaire, &mut defaut);
        GetSecurityDescriptorGroup(sd, &mut groupe, &mut defaut);
        GetSecurityDescriptorDacl(sd, &mut present_dacl, &mut dacl, &mut defaut);
        GetSecurityDescriptorSacl(sd, &mut present_sacl, &mut sacl, &mut defaut);
        GetSecurityDescriptorControl(sd, &mut controle, &mut revision);
    }
    let mut info = 0u32;
    if c.proprietaire && !proprietaire.is_null() {
        info |= OWNER_SECURITY_INFORMATION;
    }
    if c.groupe && !groupe.is_null() {
        info |= GROUP_SECURITY_INFORMATION;
    }
    if c.dacl && present_dacl != 0 {
        info |= DACL_SECURITY_INFORMATION;
        info |= if controle & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
    }
    if c.sacl && present_sacl != 0 {
        info |= SACL_SECURITY_INFORMATION;
    }
    if info == 0 {
        return Ok(());
    }
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0 ; les pointeurs de
    // propriétaire, groupe, DACL et SACL pointent dans `sd` (vivant) ou sont nuls
    // pour les composants non demandés dans `info`.
    let code = unsafe {
        SetNamedSecurityInfoW(
            nom.as_ptr(),
            SE_FILE_OBJECT,
            info,
            proprietaire,
            groupe,
            dacl,
            sacl,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(erreur_win32(code));
    }
    Ok(())
}

/// Le volume qui porte `dossier` conserve-t-il des ACL (`FILE_PERSISTENT_ACLS`) ?
/// Renvoie aussi le nom du système de fichiers. Un dossier inexistant est
/// remplacé par son plus proche ancêtre existant.
pub(super) fn volume_gere_les_acl(dossier: &Path) -> io::Result<(bool, String)> {
    let mut existant = dossier.to_path_buf();
    while !existant.exists() {
        if !existant.pop() {
            break;
        }
    }
    let nom = chemin_large(&existant);
    let mut racine = vec![0u16; 1024];
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0 ; `racine` est un
    // tampon valide dont la taille annoncée est la sienne.
    let ok = unsafe { GetVolumePathNameW(nom.as_ptr(), racine.as_mut_ptr(), racine.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut drapeaux: u32 = 0;
    let mut systeme = vec![0u16; 64];
    // SAFETY: `racine` est terminé par 0 (rempli ci-dessus) ; les sorties non
    // demandées sont nulles ; `systeme` est un tampon valide de taille annoncée.
    let ok = unsafe {
        GetVolumeInformationW(
            racine.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut drapeaux,
            systeme.as_mut_ptr(),
            systeme.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let fin = systeme
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(systeme.len());
    Ok((
        drapeaux & FILE_PERSISTENT_ACLS != 0,
        String::from_utf16_lossy(&systeme[..fin]),
    ))
}

/// SID (texte) de l'utilisateur du processus.
pub(super) fn sid_utilisateur_courant() -> Option<String> {
    let mut jeton: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle du processus toujours valide ; `jeton` est un
    // emplacement valide, refermé plus bas.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut jeton) };
    if ok == 0 {
        return None;
    }
    let resultat = (|| {
        let mut taille: u32 = 0;
        // SAFETY: premier appel pour connaître la taille : tampon nul de taille 0.
        unsafe {
            GetTokenInformation(jeton, TokenUser, std::ptr::null_mut(), 0, &mut taille);
        }
        if taille == 0 {
            return None;
        }
        // Tampon aligné sur 8 octets (la structure contient un pointeur).
        let mut tampon = vec![0u64; (taille as usize).div_ceil(8)];
        // SAFETY: `tampon` fait au moins `taille` octets ; `taille` est un
        // emplacement valide.
        let ok = unsafe {
            GetTokenInformation(
                jeton,
                TokenUser,
                tampon.as_mut_ptr().cast(),
                taille,
                &mut taille,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: l'appel a réussi : le tampon commence par un `TOKEN_USER`
        // valide dont le SID pointe dans le même tampon, vivant ici.
        let sid = unsafe { (*tampon.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut texte: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` est un SID valide ; `texte` reçoit une chaîne allouée
        // par le système, libérée par `MemoireLocale`.
        let ok = unsafe { ConvertSidToStringSidW(sid, &mut texte) };
        if ok == 0 {
            return None;
        }
        let _libre = MemoireLocale(texte.cast());
        // SAFETY: la conversion a réussi : chaîne UTF-16 terminée par 0.
        Some(unsafe { lire_pwstr(texte) })
    })();
    // SAFETY: `jeton` a été ouvert plus haut et n'est fermé qu'ici.
    unsafe {
        CloseHandle(jeton);
    }
    resultat
}

/// SID binaire converti depuis un texte (`S-1-…` ou abréviation SDDL),
/// libéré par `LocalFree` à la destruction. `None` si le texte est invalide.
fn sid_depuis_texte(texte: &str) -> Option<MemoireLocale> {
    let nom = en_utf16_nul(texte);
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0, vivante pendant
    // l'appel ; `sid` reçoit un SID alloué par le système (`LocalAlloc`),
    // libéré par `MemoireLocale`.
    let ok = unsafe { ConvertStringSidToSidW(nom.as_ptr(), &mut sid) };
    (ok != 0 && !sid.is_null()).then_some(MemoireLocale(sid))
}

/// Les deux textes (`S-1-…` ou abréviation SDDL) désignent-ils le même SID ?
/// Comparaison binaire par `EqualSid` : « LA » et le SID complet de
/// l'Administrateur intégré sont égaux.
pub(super) fn meme_sid(a: &str, b: &str) -> bool {
    let (Some(sa), Some(sb)) = (sid_depuis_texte(a), sid_depuis_texte(b)) else {
        return false;
    };
    // SAFETY: les deux pointeurs sont des SID valides issus de
    // `ConvertStringSidToSidW`, vivants pendant l'appel.
    unsafe { EqualSid(sa.0, sb.0) != 0 }
}

/// Attributs Windows de `chemin` (sans suivre un lien : `GetFileAttributesW`
/// ne suit pas les points d'analyse).
pub(super) fn lire_attributs(chemin: &Path) -> io::Result<u32> {
    let nom = chemin_large(chemin);
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0, vivante pendant l'appel.
    let a = unsafe { GetFileAttributesW(nom.as_ptr()) };
    if a == ATTRIBUTS_INVALIDES {
        Err(io::Error::last_os_error())
    } else {
        Ok(a)
    }
}

/// Fixe les attributs Windows de `chemin`.
pub(super) fn definir_attributs(chemin: &Path, attributs: u32) -> io::Result<()> {
    let nom = chemin_large(chemin);
    // SAFETY: `nom` est une chaîne UTF-16 terminée par 0, vivante pendant l'appel.
    let ok = unsafe { SetFileAttributesW(nom.as_ptr(), attributs) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
