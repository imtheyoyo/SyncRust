//! Horodatage exact des entrées d'une archive ZIP.
//!
//! Le format ZIP ne stocke de base qu'une date DOS (heure LOCALE, précision de
//! 2 secondes, années 1980 à 2107), ce qui fausserait la comparaison taille +
//! date d'une destination zippée. SyncRust ajoute donc, à chaque entrée :
//!
//! - le champ supplémentaire NTFS (0x000A) : FILETIME de 64 bits (intervalles de
//!   100 ns depuis 1601), exact ;
//! - le champ « horodatage étendu » (0x5455, secondes Unix sur 32 bits) quand
//!   la date est dans sa plage (1970 à 2106) ;
//! - la date DOS, pour les outils qui ne lisent aucun de ces champs.
//!
//! Ordre de lecture : 0x000A, puis 0x5455, puis DOS. Les fonctions de ce module
//! sont pures (sauf la conversion de l'heure locale, qui lit le fuseau du
//! système) : elles ne touchent jamais au disque.

use chrono::{Datelike, Local, LocalResult, NaiveDate, TimeZone, Timelike};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::extra_fields::ExtraField;
use zip::result::ZipResult;
use zip::write::{FullFileOptions, SimpleFileOptions};
use zip::DateTime;

/// Secondes entre le 1er janvier 1601 (origine des FILETIME) et le 1er janvier 1970.
const SECONDES_1601_A_1970: i64 = 11_644_473_600;
/// Un FILETIME compte des intervalles de 100 ns.
const INTERVALLES_PAR_SECONDE: u64 = 10_000_000;

/// Secondes Unix (plancher) et nanosecondes d'un instant. Un instant avant 1970
/// donne des secondes négatives et des nanosecondes positives.
pub fn systemtime_vers_unix(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let (s, n) = (d.as_secs() as i64, d.subsec_nanos());
            if n == 0 {
                (-s, 0)
            } else {
                (-s - 1, 1_000_000_000 - n)
            }
        }
    }
}

/// Instant correspondant à des secondes Unix.
pub fn unix_vers_systemtime(secondes: i64) -> SystemTime {
    if secondes >= 0 {
        UNIX_EPOCH + Duration::from_secs(secondes as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secondes.unsigned_abs())
    }
}

/// FILETIME (intervalles de 100 ns depuis 1601) d'un instant Unix ; `None` si
/// l'instant précède 1601 ou dépasse la plage de 64 bits.
pub fn unix_vers_filetime(secondes: i64, nanos: u32) -> Option<u64> {
    let depuis_1601 = secondes.checked_add(SECONDES_1601_A_1970)?;
    let depuis_1601 = u64::try_from(depuis_1601).ok()?;
    depuis_1601
        .checked_mul(INTERVALLES_PAR_SECONDE)?
        .checked_add(u64::from(nanos / 100))
}

/// Secondes Unix (plancher) d'un FILETIME.
pub fn filetime_vers_unix(filetime: u64) -> i64 {
    (filetime / INTERVALLES_PAR_SECONDE) as i64 - SECONDES_1601_A_1970
}

/// Secondes Unix sur 32 bits non signés (champ 0x5455) ; `None` hors plage.
pub fn unix_vers_u32(secondes: i64) -> Option<u32> {
    u32::try_from(secondes).ok()
}

/// Date DOS (heure locale, secondes arrondies à l'inférieur pair) ; `None` hors
/// de la plage 1980 à 2107 ou si l'heure locale n'existe pas.
pub fn unix_vers_dos(secondes: i64) -> Option<DateTime> {
    let local = match Local.timestamp_opt(secondes, 0) {
        LocalResult::Single(d) => d,
        LocalResult::Ambiguous(d, _) => d,
        LocalResult::None => return None,
    };
    DateTime::from_date_and_time(
        u16::try_from(local.year()).ok()?,
        local.month() as u8,
        local.day() as u8,
        local.hour() as u8,
        local.minute() as u8,
        local.second() as u8,
    )
    .ok()
}

/// Secondes Unix d'une date DOS lue comme heure locale ; `None` si la date est
/// invalide ou n'existe pas dans le fuseau local (changement d'heure). Une heure
/// ambiguë (retour de l'heure d'été) donne la première occurrence.
pub fn dos_vers_unix(date: DateTime) -> Option<i64> {
    if !date.is_valid() {
        return None;
    }
    let naive = NaiveDate::from_ymd_opt(
        i32::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )?
    .and_hms_opt(
        u32::from(date.hour()),
        u32::from(date.minute()),
        u32::from(date.second()),
    )?;
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(d) => Some(d.timestamp()),
        LocalResult::Ambiguous(d, _) => Some(d.timestamp()),
        LocalResult::None => None,
    }
}

/// Date de modification (secondes Unix) d'une entrée : champ NTFS (0x000A), sinon
/// horodatage étendu (0x5455), sinon date DOS. `None` si aucune n'est lisible.
pub fn lire_mtime<'a>(
    champs: impl Iterator<Item = &'a ExtraField>,
    dos: Option<DateTime>,
) -> Option<i64> {
    let mut ntfs = None;
    let mut etendu = None;
    for champ in champs {
        match champ {
            ExtraField::Ntfs(n) => ntfs = ntfs.or(Some(filetime_vers_unix(n.mtime()))),
            ExtraField::ExtendedTimestamp(t) => {
                etendu = etendu.or(t.mod_time().map(i64::from));
            }
            _ => {}
        }
    }
    ntfs.or(etendu).or_else(|| dos.and_then(dos_vers_unix))
}

/// Pose sur `options` la date de modification `t` : date DOS, champ NTFS et, si
/// la date est dans sa plage, horodatage étendu. Une date hors de la plage DOS
/// donne la date DOS par défaut (1980) : les champs exacts restent corrects.
pub fn appliquer(
    options: SimpleFileOptions,
    t: SystemTime,
) -> ZipResult<FullFileOptions<'static, 'static>> {
    let (secondes, nanos) = systemtime_vers_unix(t);
    let mut options = options;
    if let Some(dos) = unix_vers_dos(secondes) {
        options = options.last_modified_time(dos);
    }
    let mut options = options.into_full_options();
    if let Some(ft) = unix_vers_filetime(secondes, nanos) {
        options = options.with_ntfs_times(ft, ft, ft)?;
    }
    if let Some(u) = unix_vers_u32(secondes) {
        options = options.with_extended_timestamp(Some(u), None, None)?;
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_aller_retour() {
        // 1er janvier 1970 = 116 444 736 000 000 000 intervalles.
        assert_eq!(unix_vers_filetime(0, 0), Some(116_444_736_000_000_000));
        assert_eq!(filetime_vers_unix(116_444_736_000_000_000), 0);
        let ft = unix_vers_filetime(1_700_000_000, 123_456_700).unwrap();
        assert_eq!(filetime_vers_unix(ft), 1_700_000_000);
        // 100 ns de précision : 123 456 789 ns donne 123 456 700 ns.
        assert_eq!(ft % INTERVALLES_PAR_SECONDE, 1_234_567);
    }

    #[test]
    fn filetime_hors_plage() {
        assert_eq!(unix_vers_filetime(-SECONDES_1601_A_1970 - 1, 0), None);
        assert_eq!(unix_vers_filetime(i64::MAX, 0), None);
        assert_eq!(filetime_vers_unix(0), -SECONDES_1601_A_1970, "origine 1601");
    }

    #[test]
    fn avant_1970_plancher_et_nanosecondes_positives() {
        let t = UNIX_EPOCH - Duration::new(10, 250_000_000);
        assert_eq!(systemtime_vers_unix(t), (-11, 750_000_000));
        assert_eq!(unix_vers_systemtime(-11) + Duration::from_millis(750), t);
        let t2 = UNIX_EPOCH - Duration::from_secs(10);
        assert_eq!(systemtime_vers_unix(t2), (-10, 0));
    }

    #[test]
    fn u32_limites() {
        assert_eq!(unix_vers_u32(0), Some(0));
        assert_eq!(unix_vers_u32(-1), None);
        assert_eq!(unix_vers_u32(i64::from(u32::MAX)), Some(u32::MAX));
        assert_eq!(unix_vers_u32(i64::from(u32::MAX) + 1), None);
    }

    #[test]
    fn dos_aller_retour_a_deux_secondes_pres() {
        for s in [315_532_800 + 86_400, 1_700_000_001, 1_900_000_000] {
            let dos = unix_vers_dos(s).expect("dans la plage DOS");
            let retour = dos_vers_unix(dos).expect("lisible");
            assert!((0..=1).contains(&(s - retour)), "{s} -> {retour}");
        }
    }

    #[test]
    fn dos_hors_plage() {
        // Avant 1980 et après 2107.
        assert_eq!(unix_vers_dos(0), None);
        assert_eq!(unix_vers_dos(-1_000_000), None);
        assert_eq!(unix_vers_dos(5_000_000_000), None);
        assert!(dos_vers_unix(DateTime::default()).is_some());
    }

    #[test]
    fn lecture_dans_l_ordre_ntfs_puis_etendu_puis_dos() {
        let ntfs = ExtraField::Ntfs(zip::extra_fields::Ntfs::new(
            unix_vers_filetime(1_700_000_000, 0).unwrap(),
            0,
            0,
        ));
        let dos = unix_vers_dos(1_600_000_000);
        // NTFS l'emporte sur DOS.
        assert_eq!(
            lire_mtime([&ntfs].into_iter(), dos),
            Some(1_700_000_000),
            "NTFS prioritaire"
        );
        // Sans champ : repli DOS (à 2 s près).
        let repli = lire_mtime(std::iter::empty(), dos).unwrap();
        assert!((0..=1).contains(&(1_600_000_000 - repli)));
        // Rien de lisible.
        assert_eq!(lire_mtime(std::iter::empty(), None), None);
    }
}
