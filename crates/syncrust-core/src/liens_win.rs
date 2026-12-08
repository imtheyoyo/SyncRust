//! Version Windows des accès aux liens : lecture des points d'analyse
//! (`FSCTL_GET_REPARSE_POINT`), création de jonctions (`FSCTL_SET_REPARSE_POINT`),
//! identité de fichier (`GetFileInformationByHandleEx` avec `FileIdInfo`, repli
//! sur `GetFileInformationByHandle`).
//!
//! Compilé seulement sous Windows (vérifié par la CI) ; le noyau pur
//! (`analyser_reparse`, `tampon_jonction`) est dans `liens.rs` et testé sous Linux.

use super::{analyser_reparse, nettoyer_prefixe, tampon_jonction};
use crate::scan::{IdentiteFichier, Lien, NatureLien};
use crate::win::chemin_large;
use std::io;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileIdInfo, GetFileAttributesW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// Attribut « dossier ».
const ATTRIBUT_DOSSIER: u32 = 0x10;
/// Valeur renvoyée par `GetFileAttributesW` en cas d'échec.
const ATTRIBUTS_INVALIDES: u32 = 0xFFFF_FFFF;

/// Handle de fichier, refermé à la destruction.
struct Poignee(HANDLE);

impl Drop for Poignee {
    fn drop(&mut self) {
        // SAFETY: le handle vient de `CreateFileW` (valide, non nul) et n'est
        // fermé qu'ici, une seule fois.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Ouvre `chemin` (préfixe `\\?\`) avec la sémantique de sauvegarde, qui permet
/// d'ouvrir aussi les dossiers.
fn ouvrir(chemin: &Path, acces: u32, drapeaux: u32) -> io::Result<Poignee> {
    let large = chemin_large(chemin);
    // SAFETY: `large` est une chaîne UTF-16 terminée par 0, vivante pendant
    // l'appel ; les attributs de sécurité et le modèle sont nuls.
    let h = unsafe {
        CreateFileW(
            large.as_ptr(),
            acces,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | drapeaux,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(Poignee(h))
    }
}

/// Attributs Windows d'un élément (sans suivre un éventuel lien).
fn attributs(chemin: &Path) -> io::Result<u32> {
    let large = chemin_large(chemin);
    // SAFETY: `large` est une chaîne UTF-16 terminée par 0, vivante pendant l'appel.
    let a = unsafe { GetFileAttributesW(large.as_ptr()) };
    if a == ATTRIBUTS_INVALIDES {
        Err(io::Error::last_os_error())
    } else {
        Ok(a)
    }
}

/// Tampon brut du point d'analyse de `chemin`.
fn lire_reparse(chemin: &Path) -> io::Result<Vec<u8>> {
    let h = ouvrir(chemin, FILE_READ_ATTRIBUTES, FILE_FLAG_OPEN_REPARSE_POINT)?;
    let mut tampon = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut retour: u32 = 0;
    // SAFETY: `h.0` est un handle valide ; le tampon de sortie fait la taille
    // annoncée ; `retour` est un emplacement valide ; pas d'entrée ni de
    // recouvrement.
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            tampon.as_mut_ptr().cast(),
            MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
            &mut retour,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    tampon.truncate(retour as usize);
    Ok(tampon)
}

pub(super) fn lire_lien(chemin: &Path) -> io::Result<Option<Lien>> {
    let meta = std::fs::symlink_metadata(chemin)?;
    if !meta.file_type().is_symlink() {
        return Ok(None);
    }
    let tampon = lire_reparse(chemin)?;
    let Some(mut lien) = analyser_reparse(&tampon) else {
        return Ok(None);
    };
    if lien.nature == NatureLien::SymboliqueFichier && attributs(chemin)? & ATTRIBUT_DOSSIER != 0 {
        lien.nature = NatureLien::SymboliqueDossier;
    }
    Ok(Some(lien))
}

pub(super) fn lire_identite(chemin: &Path, suivre: bool) -> io::Result<(IdentiteFichier, u32)> {
    let drapeaux = if suivre {
        0
    } else {
        FILE_FLAG_OPEN_REPARSE_POINT
    };
    let h = ouvrir(chemin, FILE_READ_ATTRIBUTES, drapeaux)?;
    // SAFETY: structure de données brutes, valide à zéro.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `h.0` est un handle valide ; `info` est un emplacement valide.
    let ok = unsafe { GetFileInformationByHandle(h.0, &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // Identité de 128 bits et numéro de volume de 64 bits (`FileIdInfo`) : sur
    // ReFS, l'index de 64 bits de `nFileIndex*` n'est pas unique. Repli sur
    // l'ancien couple (volume 32 bits, index 64 bits) si le système ou le
    // système de fichiers ne prend pas `FileIdInfo` en charge.
    let identite = match identite_etendue(h.0) {
        Some(id) => id,
        None => IdentiteFichier {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: u128::from(
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            ),
        },
    };
    Ok((identite, info.nNumberOfLinks))
}

/// Identité par `GetFileInformationByHandleEx(FileIdInfo)` ; `None` si elle
/// n'est pas prise en charge (Windows ancien, système de fichiers sans identité
/// de 128 bits, partage réseau).
fn identite_etendue(h: HANDLE) -> Option<IdentiteFichier> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: `h` est un handle valide ; `info` est un emplacement valide dont
    // la taille annoncée est celle de `FILE_ID_INFO`, que le système remplit.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    (ok != 0).then(|| IdentiteFichier {
        volume: info.VolumeSerialNumber,
        index: u128::from_le_bytes(info.FileId.Identifier),
    })
}

/// Crée une jonction `lien` vers `cible` (chemin local absolu) : dossier vide,
/// puis point d'analyse `\??\<cible>`.
fn creer_jonction(cible: &str, lien: &Path) -> io::Result<()> {
    let propre = nettoyer_prefixe(cible);
    let b = propre.as_bytes();
    if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "une jonction ne peut viser qu'un chemin local absolu (lecteur:\\...)",
        ));
    }
    // Avant de créer le dossier : une cible trop longue ne laisse rien derrière elle.
    let tampon = tampon_jonction(&propre)?;
    std::fs::create_dir(lien)?;
    let resultat = (|| {
        let h = ouvrir(lien, GENERIC_WRITE, FILE_FLAG_OPEN_REPARSE_POINT)?;
        let mut retour: u32 = 0;
        // SAFETY: `h.0` est un handle valide ouvert en écriture ; le tampon
        // d'entrée est vivant et sa taille annoncée est la sienne ; pas de
        // sortie ni de recouvrement.
        let ok = unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_SET_REPARSE_POINT,
                tampon.as_ptr().cast(),
                tampon.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut retour,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })();
    if resultat.is_err() {
        // Le dossier vide créé à l'instant est retiré (jamais un dossier plein).
        let _ = std::fs::remove_dir(lien);
    }
    resultat
}

pub(super) fn creer_lien(cible: &str, chemin: &Path, nature: NatureLien) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    match nature {
        NatureLien::Jonction => creer_jonction(cible, chemin),
        NatureLien::SymboliqueFichier | NatureLien::SymboliqueDossier => {
            // Le privilège de création de lien symbolique n'est pas toujours
            // activé sur un jeton élevé : essai d'activation le temps de la
            // création (rétabli ensuite), sans conséquence s'il échoue (le
            // mode développeur suffit aussi).
            let mut garde = crate::privileges::GardePrivileges::nouvelle();
            let _ = garde.activer(crate::privileges::Privilege::LienSymbolique);
            // Windows ne résout pas une cible relative écrite avec `/`
            // (ex. `../ext`) : séparateurs normalisés en `\`.
            let cible = cible.replace('/', "\\");
            let r = if nature == NatureLien::SymboliqueDossier {
                symlink_dir(&cible, chemin)
            } else {
                symlink_file(&cible, chemin)
            };
            r.map_err(|e| {
                if e.raw_os_error() == Some(1314) {
                    io::Error::new(
                        e.kind(),
                        "privilège de création de liens symboliques absent \
                         (exécutez en administrateur ou activez le mode développeur)",
                    )
                } else {
                    e
                }
            })
        }
    }
}
