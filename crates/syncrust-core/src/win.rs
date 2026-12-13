//! Utilitaires Windows partagés : chemins « larges » (préfixe `\\?\`) et codes
//! d'erreur Win32.
//!
//! Le noyau de conversion est pur (testable sous Linux) ; il n'y a aucun
//! appel système ici : les codes d'erreur viennent de `std::io::Error`.

use std::io;
use std::path::Path;

/// `ERROR_INVALID_FUNCTION` : fonction non gérée (ex. ACL sur FAT).
pub const ERROR_INVALID_FUNCTION: u32 = 1;
/// `ERROR_ACCESS_DENIED` : accès refusé.
pub const ERROR_ACCESS_DENIED: u32 = 5;
/// `ERROR_SHARING_VIOLATION` : fichier utilisé par un autre processus.
pub const ERROR_SHARING_VIOLATION: u32 = 32;
/// `ERROR_LOCK_VIOLATION` : une partie du fichier est verrouillée.
pub const ERROR_LOCK_VIOLATION: u32 = 33;
/// `ERROR_NOT_SUPPORTED` : opération non prise en charge.
pub const ERROR_NOT_SUPPORTED: u32 = 50;
/// `ERROR_PRIVILEGE_NOT_HELD` : le privilège requis n'est pas détenu.
pub const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;

const ANTISLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;

/// Chaîne UTF-16 terminée par un zéro, pour les API Windows `…W`.
pub fn texte_large(texte: &str) -> Vec<u16> {
    texte.encode_utf16().chain(std::iter::once(0)).collect()
}

fn en_u16(texte: &str) -> Vec<u16> {
    texte.encode_utf16().collect()
}

fn commence_par(chemin: &[u16], prefixe: &str) -> bool {
    let p = en_u16(prefixe);
    chemin.len() >= p.len() && chemin[..p.len()] == p[..]
}

/// Noyau pur de [`chemin_large`] : convertit un chemin ABSOLU en chemin
/// « large » (les `/` deviennent `\`, car le préfixe désactive cette
/// conversion). `C:\x` donne `\\?\C:\x`, `\\hote\partage\x` donne
/// `\\?\UNC\hote\partage\x` ; un chemin déjà préfixé (`\\?\` ou `\\.\`) ou
/// non absolu (ni lecteur, ni UNC) est rendu tel quel (séparateurs mis à part).
pub fn prefixer_chemin_large(chemin: &[u16]) -> Vec<u16> {
    let normalise: Vec<u16> = chemin
        .iter()
        .map(|&c| if c == SLASH { ANTISLASH } else { c })
        .collect();
    if commence_par(&normalise, "\\\\?\\") || commence_par(&normalise, "\\\\.\\") {
        return normalise;
    }
    if commence_par(&normalise, "\\\\") {
        let mut r = en_u16("\\\\?\\UNC\\");
        r.extend_from_slice(&normalise[2..]);
        return r;
    }
    let lecteur = normalise.len() >= 3
        && (normalise[0] as u8 as char).is_ascii_alphabetic()
        && normalise[0] < 128
        && normalise[1] == u16::from(b':')
        && normalise[2] == ANTISLASH;
    if lecteur {
        let mut r = en_u16("\\\\?\\");
        r.extend_from_slice(&normalise);
        return r;
    }
    normalise
}

/// Chemin « large » terminé par un zéro, prêt pour une API Windows en UTF-16
/// (`\\?\` : limite de 260 caractères levée). Un chemin relatif est d'abord
/// rendu absolu (`std::path::absolute`). Hors Windows, le texte est converti
/// en UTF-16 sans perte de sens pour les chemins UTF-8 (usage : tests).
pub fn chemin_large(chemin: &Path) -> Vec<u16> {
    let absolu = std::path::absolute(chemin).unwrap_or_else(|_| chemin.to_path_buf());
    #[cfg(windows)]
    let brut: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        absolu.as_os_str().encode_wide().collect()
    };
    #[cfg(not(windows))]
    let brut: Vec<u16> = absolu.to_string_lossy().encode_utf16().collect();
    let mut large = prefixer_chemin_large(&brut);
    large.push(0);
    large
}

/// Code d'erreur Win32 d'une erreur d'E/S (`None` hors Windows ou si l'erreur
/// ne vient pas du système).
pub fn code_win32(e: &io::Error) -> Option<u32> {
    if cfg!(windows) {
        e.raw_os_error().and_then(|c| u32::try_from(c).ok())
    } else {
        None
    }
}

/// Message lisible d'un code Win32 (langue du système sous Windows).
pub fn decrire_win32(code: u32) -> String {
    #[cfg(windows)]
    {
        match i32::try_from(code) {
            Ok(c) => format!("{} (code {code})", io::Error::from_raw_os_error(c)),
            Err(_) => format!("erreur Win32 {code}"),
        }
    }
    #[cfg(not(windows))]
    {
        format!("erreur Win32 {code}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> String {
        String::from_utf16(&prefixer_chemin_large(&en_u16(t))).unwrap()
    }

    #[test]
    fn lecteur_devient_prefixe() {
        assert_eq!(p("C:\\Users\\x"), "\\\\?\\C:\\Users\\x");
        assert_eq!(p("c:/Users/x"), "\\\\?\\c:\\Users\\x");
    }

    #[test]
    fn unc_devient_unc_prefixe() {
        assert_eq!(
            p("\\\\hote\\partage\\d\\f"),
            "\\\\?\\UNC\\hote\\partage\\d\\f"
        );
        assert_eq!(p("//hote/partage"), "\\\\?\\UNC\\hote\\partage");
    }

    #[test]
    fn deja_prefixe_inchange() {
        assert_eq!(p("\\\\?\\C:\\x"), "\\\\?\\C:\\x");
        assert_eq!(p("\\\\?\\UNC\\h\\s"), "\\\\?\\UNC\\h\\s");
        assert_eq!(p("\\\\.\\PhysicalDrive0"), "\\\\.\\PhysicalDrive0");
    }

    #[test]
    fn non_absolu_inchange() {
        assert_eq!(p("dossier\\f"), "dossier\\f");
        assert_eq!(p("C:f"), "C:f");
        assert_eq!(p("/usr/bin"), "\\usr\\bin");
    }

    #[test]
    fn chemin_large_termine_par_zero() {
        let w = chemin_large(Path::new("C:\\a"));
        assert_eq!(w.last(), Some(&0));
        assert_eq!(w.iter().filter(|&&c| c == 0).count(), 1);
    }

    #[test]
    fn code_win32_absent_hors_windows() {
        let e = io::Error::from_raw_os_error(5);
        assert_eq!(code_win32(&e).is_some(), cfg!(windows));
        assert!(decrire_win32(5).contains('5'));
    }
}
