//! Dates des protocoles FTP (MDTM, MFMT, LIST) : calendrier grégorien en UTC,
//! sans dépendance.

const MOIS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Nombre de jours entre 1970-01-01 et la date civile (algorithme de H. Hinnant).
pub(crate) fn jours_depuis_civil(a: i64, m: u32, j: u32) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let ere = a.div_euclid(400);
    let aa = a.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let jda = (153 * mp + 2) / 5 + j as i64 - 1;
    let jde = aa * 365 + aa / 4 - aa / 100 + jda;
    ere * 146_097 + jde - 719_468
}

/// Date civile (année, mois, jour) d'un nombre de jours depuis 1970-01-01.
pub(crate) fn civil_depuis_jours(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let ere = z.div_euclid(146_097);
    let jde = z.rem_euclid(146_097);
    let aa = (jde - jde / 1460 + jde / 36_524 - jde / 146_096) / 365;
    let a = aa + ere * 400;
    let jda = jde - (365 * aa + aa / 4 - aa / 100);
    let mp = (5 * jda + 2) / 153;
    let j = (jda - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { a + 1 } else { a }, m, j)
}

/// Décomposition d'un instant Unix : (année, mois, jour, heure, minute, seconde).
pub(crate) fn decomposer(t: i64) -> (i64, u32, u32, u32, u32, u32) {
    let jours = t.div_euclid(86_400);
    let s = t.rem_euclid(86_400) as u32;
    let (a, m, j) = civil_depuis_jours(jours);
    (a, m, j, s / 3600, (s % 3600) / 60, s % 60)
}

/// `YYYYMMDDHHMMSS`, suivi de `.mmm` si `ms` est fourni (format MDTM/MLSD).
pub(crate) fn formater_mdtm(t: i64, ms: Option<u32>) -> String {
    let (a, m, j, h, mi, s) = decomposer(t);
    let base = format!("{a:04}{m:02}{j:02}{h:02}{mi:02}{s:02}");
    match ms {
        Some(ms) => format!("{base}.{ms:03}"),
        None => base,
    }
}

/// Analyse `YYYYMMDDHHMMSS[.sss]` : secondes Unix (les fractions sont ignorées).
pub(crate) fn analyser_mdtm(texte: &str) -> Option<i64> {
    let base = texte.split('.').next()?;
    if base.len() != 14 || !base.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |d: usize, f: usize| base[d..f].parse::<i64>().ok();
    let (a, m, j) = (n(0, 4)?, n(4, 6)?, n(6, 8)?);
    let (h, mi, s) = (n(8, 10)?, n(10, 12)?, n(12, 14)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&j) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(jours_depuis_civil(a, m as u32, j as u32) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Date d'une ligne `LIST` Unix : `Jan 05 12:34` (moins de six mois) ou
/// `Jan 05  2020` (plus ancien, ou dans le futur) : la précision est la minute
/// ou le jour, ce qui exerce la date approximative des clients.
pub(crate) fn formater_liste(t: i64, maintenant: i64) -> String {
    let (a, m, j, h, mi, _) = decomposer(t);
    let nom = MOIS[(m - 1) as usize];
    let recent = t <= maintenant + 3600 && maintenant - t < 182 * 86_400;
    if recent {
        format!("{nom} {j:02} {h:02}:{mi:02}")
    } else {
        format!("{nom} {j:02}  {a:04}")
    }
}

/// Date `LIST` avec les abréviations allemandes (`Mär`, `Mai`, `Okt`, `Dez`),
/// comme un `ls` en allemand.
pub(crate) fn mois_allemand(date: &str) -> String {
    for (en, de) in [
        ("Mar", "Mär"),
        ("May", "Mai"),
        ("Oct", "Okt"),
        ("Dec", "Dez"),
    ] {
        if let Some(reste) = date.strip_prefix(en) {
            return format!("{de}{reste}");
        }
    }
    date.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aller_retour_civil() {
        for t in [0i64, 86_399, 951_782_400, 1_700_000_000, 4_102_444_800] {
            let txt = formater_mdtm(t, None);
            assert_eq!(analyser_mdtm(&txt), Some(t), "{txt}");
        }
        assert_eq!(formater_mdtm(1_700_000_000, None), "20231114221320");
        assert_eq!(formater_mdtm(1_700_000_000, Some(7)), "20231114221320.007");
        assert_eq!(analyser_mdtm("20231114221320.123"), Some(1_700_000_000));
        // 29 février d'une année bissextile.
        assert_eq!(formater_mdtm(951_782_400, None), "20000229000000");
    }

    #[test]
    fn analyse_refuse_le_faux() {
        for t in [
            "",
            "2023",
            "2023111422132x",
            "20231314221320",
            "20230014221320",
        ] {
            assert_eq!(analyser_mdtm(t), None, "{t}");
        }
    }

    #[test]
    fn liste_recent_ou_ancien() {
        let maintenant = 1_700_000_000;
        assert_eq!(
            formater_liste(maintenant - 3600, maintenant),
            "Nov 14 21:13"
        );
        assert_eq!(formater_liste(951_782_400, maintenant), "Feb 29  2000");
        // Dans le futur : l'année.
        assert_eq!(
            formater_liste(maintenant + 10 * 86_400, maintenant),
            "Nov 24  2023"
        );
    }
}
