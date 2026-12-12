//! Analyse des listes FTP (`MLSD`, `LIST` Unix et DOS) et des dates (`MDTM`,
//! faits `modify=`). Fonctions pures, sans réseau.
//!
//! Les dates rendues sont celles du serveur, en secondes Unix ; la correction
//! `decalage_dates_s` est appliquée par l'appelant.

use syncrust_core::NatureElement;

/// Élément d'une liste, nom tel qu'envoyé par le serveur (non traduit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LigneListe {
    pub nom: String,
    pub nature: NatureElement,
    pub taille: u64,
    pub mtime: Option<i64>,
    /// Date à la minute ou au jour (`LIST`).
    pub date_approx: bool,
    /// Date au jour près seulement (`LIST` au format année, sans heure).
    pub date_au_jour: bool,
}

/// Jours depuis le 1970-01-01 du calendrier grégorien proleptique
/// (algorithme de H. Hinnant).
fn jours_depuis_epoque(an: i64, mois: i64, jour: i64) -> i64 {
    let a = if mois <= 2 { an - 1 } else { an };
    let ere = a.div_euclid(400);
    let ade = a - ere * 400;
    let m = (mois + 9) % 12;
    let jda = (153 * m + 2) / 5 + jour - 1;
    let jde = ade * 365 + ade / 4 - ade / 100 + jda;
    ere * 146_097 + jde - 719_468
}

/// Date civile UTC → secondes Unix. `None` si un champ est hors bornes.
pub fn civil_vers_unix(an: i64, mois: i64, jour: i64, h: i64, mi: i64, s: i64) -> Option<i64> {
    let valide = (1..=12).contains(&mois)
        && (1..=31).contains(&jour)
        && (0..=23).contains(&h)
        && (0..=59).contains(&mi)
        && (0..=60).contains(&s);
    valide.then(|| jours_depuis_epoque(an, mois, jour) * 86_400 + h * 3600 + mi * 60 + s.min(59))
}

/// Secondes Unix → (an, mois, jour, h, mi, s), UTC.
pub fn unix_vers_civil(t: i64) -> (i64, i64, i64, i64, i64, i64) {
    let jours = t.div_euclid(86_400);
    let sec = t.rem_euclid(86_400);
    let z = jours + 719_468;
    let ere = z.div_euclid(146_097);
    let jde = z - ere * 146_097;
    let ade = (jde - jde / 1460 + jde / 36_524 - jde / 146_096) / 365;
    let jda = jde - (365 * ade + ade / 4 - ade / 100);
    let mp = (5 * jda + 2) / 153;
    let jour = jda - (153 * mp + 2) / 5 + 1;
    let mois = if mp < 10 { mp + 3 } else { mp - 9 };
    let an = ade + ere * 400 + i64::from(mois <= 2);
    (an, mois, jour, sec / 3600, sec % 3600 / 60, sec % 60)
}

/// `AAAAMMJJhhmmss` (UTC) pour `MFMT`, `SITE UTIME`, `MDTM` en écriture.
pub fn formater_date(t: i64) -> String {
    let (a, mo, j, h, mi, s) = unix_vers_civil(t);
    format!("{a:04}{mo:02}{j:02}{h:02}{mi:02}{s:02}")
}

/// `AAAAMMJJhhmmss[.fff]` → secondes Unix (fraction ignorée).
pub fn analyser_date(texte: &str) -> Option<i64> {
    let base = texte.split('.').next()?;
    if base.len() != 14 || !base.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |a: usize, b: usize| base[a..b].parse::<i64>().ok();
    civil_vers_unix(
        n(0, 4)?,
        n(4, 6)?,
        n(6, 8)?,
        n(8, 10)?,
        n(10, 12)?,
        n(12, 14)?,
    )
}

/// Date d'une réponse `213 AAAAMMJJhhmmss[.fff]` à `MDTM`.
pub fn reponse_mdtm(reponse: &str) -> Option<i64> {
    let ligne = reponse.lines().last()?.trim();
    let valeur = ligne.get(4..).unwrap_or("").trim();
    analyser_date(valeur.split_whitespace().next()?)
}

/// Lecture d'une ligne de liste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ligne {
    Element(LigneListe),
    /// Ligne sans élément, connue (vide, `total N`, `.`, `..`, `cdir`, `pdir`).
    Ignoree,
    /// Ligne non reconnue : le dossier doit être tenu pour illisible (sinon
    /// l'élément qu'elle décrit passerait pour absent du serveur).
    Illisible,
}

/// Ligne `MLSD` (`faits; nom`), classée.
pub fn lire_mlsd(ligne: &str) -> Ligne {
    let t = ligne.trim_end_matches(['\r', '\n']);
    if t.trim().is_empty() {
        return Ligne::Ignoree;
    }
    if let Some(l) = analyser_mlsd(t) {
        return Ligne::Element(l);
    }
    let type_ = t
        .split_once(' ')
        .map_or("", |(f, _)| f)
        .split(';')
        .find_map(|f| {
            f.split_once('=')
                .filter(|(c, _)| c.eq_ignore_ascii_case("type"))
                .map(|(_, v)| v.to_ascii_lowercase())
        });
    match type_.as_deref() {
        Some("cdir" | "pdir") => Ligne::Ignoree,
        _ => Ligne::Illisible,
    }
}

/// Ligne `LIST`, classée (voir [`analyser_list`]).
pub fn lire_list(ligne: &str, maintenant: i64) -> Ligne {
    let t = ligne.trim_end_matches(['\r', '\n']);
    let m = mots(t);
    let total = m.len() == 2
        && ["total", "insgesamt", "gesamt"].contains(&m[0].0.to_lowercase().as_str())
        && m[1].0.bytes().all(|b| b.is_ascii_digit());
    if m.is_empty() || total {
        return Ligne::Ignoree;
    }
    match analyser_unix(t, maintenant).or_else(|| analyser_dos(t)) {
        Some(r) if r.nom == "." || r.nom == ".." => Ligne::Ignoree,
        Some(r) => Ligne::Element(r),
        None => Ligne::Illisible,
    }
}

/// Ligne `MLSD` (`faits; nom`). `None` : ligne illisible, ou `cdir`/`pdir`.
pub fn analyser_mlsd(ligne: &str) -> Option<LigneListe> {
    let ligne = ligne.trim_end_matches(['\r', '\n']);
    let (faits, nom) = ligne.split_once(' ')?;
    if nom.is_empty() {
        return None;
    }
    let mut nature = None;
    let mut taille = 0u64;
    let mut mtime = None;
    for fait in faits.split(';').filter(|f| !f.is_empty()) {
        let (cle, valeur) = fait.split_once('=')?;
        match cle.to_ascii_lowercase().as_str() {
            "type" => {
                let v = valeur.to_ascii_lowercase();
                nature = Some(match v.as_str() {
                    "file" => NatureElement::Fichier,
                    "dir" => NatureElement::Dossier,
                    "cdir" | "pdir" => return None,
                    _ if v.starts_with("os.unix=slink") || v.starts_with("os.unix=symlink") => {
                        NatureElement::Lien
                    }
                    _ => NatureElement::Autre,
                });
            }
            "size" => taille = valeur.parse().unwrap_or(0),
            "modify" => mtime = analyser_date(valeur),
            _ => {}
        }
    }
    let nature = nature?;
    Some(LigneListe {
        nom: nom.to_string(),
        nature,
        taille: if nature == NatureElement::Fichier {
            taille
        } else {
            0
        },
        mtime,
        date_approx: false,
        date_au_jour: false,
    })
}

const MOIS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Abréviations françaises et allemandes courantes (`ls` localisé), point
/// final retiré : numéro du mois.
const MOIS_LOCALISES: [(&str, i64); 20] = [
    ("janv", 1),
    ("févr", 2),
    ("fevr", 2),
    ("mars", 3),
    ("mär", 3),
    ("mrz", 3),
    ("avr", 4),
    ("avril", 4),
    ("mai", 5),
    ("juin", 6),
    ("juil", 7),
    ("août", 8),
    ("aout", 8),
    ("sept", 9),
    ("okt", 10),
    ("déc", 12),
    ("dez", 12),
    ("janvier", 1),
    ("février", 2),
    ("juillet", 7),
];

/// Numéro du mois d'une abréviation anglaise, française ou allemande.
fn mois_de(mot: &str) -> Option<i64> {
    let m = mot.trim_end_matches('.').to_lowercase();
    MOIS.iter()
        .position(|x| *x == m)
        .map(|i| i as i64 + 1)
        .or_else(|| {
            MOIS_LOCALISES
                .iter()
                .find(|(x, _)| *x == m)
                .map(|(_, n)| *n)
        })
}

fn est_jour(mot: &str) -> Option<i64> {
    mot.trim_end_matches('.')
        .parse::<i64>()
        .ok()
        .filter(|j| (1..=31).contains(j))
}

fn est_nombre(mot: &str) -> bool {
    !mot.is_empty() && mot.bytes().all(|b| b.is_ascii_digit())
}

/// Mots d'une ligne avec leur position de fin.
fn mots(ligne: &str) -> Vec<(&str, usize)> {
    let mut v = Vec::new();
    let mut debut = None;
    for (i, c) in ligne.char_indices() {
        match (c.is_whitespace(), debut) {
            (false, None) => debut = Some(i),
            (true, Some(d)) => {
                v.push((&ligne[d..i], i));
                debut = None;
            }
            _ => {}
        }
    }
    if let Some(d) = debut {
        v.push((&ligne[d..], ligne.len()));
    }
    v
}

/// Ligne `LIST` au format Unix ou DOS. `maintenant` (secondes Unix) sert à
/// deviner l'année d'une date `MMM jj hh:mm`. `None` : ligne illisible
/// (`total N`, ligne vide…), `.` ou `..`.
pub fn analyser_list(ligne: &str, maintenant: i64) -> Option<LigneListe> {
    let ligne = ligne.trim_end_matches(['\r', '\n']);
    let r = analyser_unix(ligne, maintenant).or_else(|| analyser_dos(ligne))?;
    (r.nom != "." && r.nom != "..").then_some(r)
}

fn analyser_unix(ligne: &str, maintenant: i64) -> Option<LigneListe> {
    let m = mots(ligne);
    let nature = match ligne.chars().next()? {
        '-' => NatureElement::Fichier,
        'd' => NatureElement::Dossier,
        'l' => NatureElement::Lien,
        'b' | 'c' | 'p' | 's' => NatureElement::Autre,
        _ => return None,
    };
    // Repère la date : taille, puis « mois jour » (ou « jour mois », ls
    // localisé), puis l'heure ou l'année.
    let (i, mois, jour) = (2..m.len().saturating_sub(3)).find_map(|i| {
        if !est_nombre(m[i - 1].0) {
            return None;
        }
        match (mois_de(m[i].0), est_jour(m[i + 1].0)) {
            (Some(mo), Some(j)) => Some((i, mo, j)),
            _ => match (est_jour(m[i].0), mois_de(m[i + 1].0)) {
                (Some(j), Some(mo)) => Some((i, mo, j)),
                _ => None,
            },
        }
    })?;
    let taille: u64 = m[i - 1].0.parse().ok()?;
    let (heure_ou_an, fin) = m[i + 2];
    let date_au_jour = !heure_ou_an.contains(':');
    let mtime = if let Some((h, mi)) = heure_ou_an.split_once(':') {
        let (h, mi) = (h.parse().ok()?, mi.parse().ok()?);
        let (an, ..) = unix_vers_civil(maintenant);
        let t = civil_vers_unix(an, mois, jour, h, mi, 0)?;
        // Une date « future » de plus de deux jours est de l'année précédente.
        if t > maintenant + 2 * 86_400 {
            civil_vers_unix(an - 1, mois, jour, h, mi, 0)?
        } else {
            t
        }
    } else {
        civil_vers_unix(heure_ou_an.parse().ok()?, mois, jour, 0, 0, 0)?
    };
    let mut nom = ligne.get(fin + 1..)?;
    if nature == NatureElement::Lien {
        if let Some((n, _)) = nom.split_once(" -> ") {
            nom = n;
        }
    }
    if nom.is_empty() {
        return None;
    }
    Some(LigneListe {
        nom: nom.to_string(),
        nature,
        taille: if nature == NatureElement::Fichier {
            taille
        } else {
            0
        },
        mtime: Some(mtime),
        date_approx: true,
        date_au_jour,
    })
}

/// `MM-JJ-AA  hh:mmAM  <DIR>|taille  nom` (serveurs Windows/IIS).
fn analyser_dos(ligne: &str) -> Option<LigneListe> {
    let m = mots(ligne);
    if m.len() < 4 {
        return None;
    }
    let d: Vec<&str> = m[0].0.split(['-', '/']).collect();
    if d.len() != 3 {
        return None;
    }
    let (mo, j, a): (i64, i64, i64) = (d[0].parse().ok()?, d[1].parse().ok()?, d[2].parse().ok()?);
    let an = match a {
        0..=69 => 2000 + a,
        70..=99 => 1900 + a,
        _ => a,
    };
    let heure = m[1].0.to_ascii_uppercase();
    let (hm, pm) = match (heure.strip_suffix("PM"), heure.strip_suffix("AM")) {
        (Some(x), _) => (x, Some(true)),
        (_, Some(x)) => (x, Some(false)),
        _ => (heure.as_str(), None),
    };
    let (h, mi) = hm.split_once(':')?;
    let (mut h, mi): (i64, i64) = (h.parse().ok()?, mi.parse().ok()?);
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    let mtime = civil_vers_unix(an, mo, j, h, mi, 0)?;
    let (nature, taille) = if m[2].0.eq_ignore_ascii_case("<DIR>") {
        (NatureElement::Dossier, 0)
    } else {
        (NatureElement::Fichier, m[2].0.parse().ok()?)
    };
    let nom = ligne[m[2].1..].trim_start();
    if nom.is_empty() {
        return None;
    }
    Some(LigneListe {
        nom: nom.to_string(),
        nature,
        taille,
        mtime: Some(mtime),
        date_approx: true,
        date_au_jour: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const T2021: i64 = 1_614_834_367; // 2021-03-04T05:06:07Z

    #[test]
    fn dates() {
        assert_eq!(civil_vers_unix(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(analyser_date("20210304050607"), Some(T2021));
        assert_eq!(analyser_date("20210304050607.123"), Some(T2021));
        assert_eq!(analyser_date("2021030405060"), None);
        assert_eq!(analyser_date("20211304050607"), None);
        assert_eq!(formater_date(T2021), "20210304050607");
        assert_eq!(unix_vers_civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        for t in [0, 951_782_400, T2021, 4_102_444_799, -86_400] {
            assert_eq!(analyser_date(&formater_date(t)), Some(t), "{t}");
        }
        assert_eq!(reponse_mdtm("213 20210304050607"), Some(T2021));
        assert_eq!(reponse_mdtm("213 20210304050607.5\r\n"), Some(T2021));
        assert_eq!(reponse_mdtm("550 introuvable"), None);
    }

    #[test]
    fn mlsd() {
        let l =
            analyser_mlsd("type=file;size=12;modify=20210304050607.250;perm=r; a b.txt").unwrap();
        assert_eq!(
            l,
            LigneListe {
                nom: "a b.txt".into(),
                nature: NatureElement::Fichier,
                taille: 12,
                mtime: Some(T2021),
                date_approx: false,
                date_au_jour: false
            }
        );
        let d = analyser_mlsd("Type=dir;Modify=20210304050607; dossier").unwrap();
        assert_eq!((d.nature, d.taille), (NatureElement::Dossier, 0));
        let s = analyser_mlsd("type=OS.unix=slink:/x;modify=20210304050607;perm=; lien").unwrap();
        assert_eq!(s.nature, NatureElement::Lien);
        assert!(analyser_mlsd("type=cdir;modify=20210304050607; .").is_none());
        assert!(analyser_mlsd("type=pdir; ..").is_none());
        assert!(analyser_mlsd("illisible").is_none());
        assert_eq!(
            analyser_mlsd("type=file;size=1;  espace").unwrap().nom,
            " espace"
        );
        let sans_date = analyser_mlsd("type=file;size=3; x").unwrap();
        assert_eq!(sans_date.mtime, None);
    }

    #[test]
    fn list_unix() {
        let maintenant = civil_vers_unix(2021, 6, 1, 12, 0, 0).unwrap();
        let l = analyser_list(
            "-rw-r--r-- 1 ftp ftp           12 Mar 04 05:06 a b.txt",
            maintenant,
        )
        .unwrap();
        assert_eq!(l.nom, "a b.txt");
        assert_eq!(l.taille, 12);
        assert_eq!(l.mtime, civil_vers_unix(2021, 3, 4, 5, 6, 0));
        assert!(l.date_approx);
        assert!(!l.date_au_jour);
        // Date « future » : année précédente.
        let l = analyser_list("-rw-r--r-- 1 u g 5 Dec 24 10:00 noel", maintenant).unwrap();
        assert_eq!(l.mtime, civil_vers_unix(2020, 12, 24, 10, 0, 0));
        // Année, pas d'heure.
        let l = analyser_list("drwxr-xr-x 2 u g 4096 Jan  5  2019 dossier", maintenant).unwrap();
        assert!(l.date_au_jour);
        assert_eq!(
            (l.nature, l.taille, l.mtime),
            (
                NatureElement::Dossier,
                0,
                civil_vers_unix(2019, 1, 5, 0, 0, 0)
            )
        );
        // Sans groupe, lien.
        let l = analyser_list("lrwxrwxrwx 1 u 3 Jan 5 2019 lien -> cible", maintenant).unwrap();
        assert_eq!((l.nom.as_str(), l.nature), ("lien", NatureElement::Lien));
        assert!(analyser_list("total 12", maintenant).is_none());
        assert!(analyser_list("drwxr-xr-x 2 u g 4096 Jan 5 2019 ..", maintenant).is_none());
        assert_eq!(
            analyser_list("-rw-r--r-- 1 u g 1 Jan 5 2019 fin ", maintenant)
                .unwrap()
                .nom,
            "fin "
        );
    }

    #[test]
    fn lignes_classees_et_mois_localises() {
        let maintenant = civil_vers_unix(2021, 12, 20, 12, 0, 0).unwrap();
        for (ligne, mois) in [
            ("-rw-r--r-- 1 u g 5 Mär 04 05:06 a", 3),
            ("-rw-r--r-- 1 u g 5 Mai 04 05:06 a", 5),
            ("-rw-r--r-- 1 u g 5 Okt 04 05:06 a", 10),
            ("-rw-r--r-- 1 u g 5 Dez 04 05:06 a", 12),
            ("-rw-r--r-- 1 u g 5 févr. 04 05:06 a", 2),
            ("-rw-r--r-- 1 u g 5 4 mars 05:06 a", 3),
            ("-rw-r--r-- 1 u g 5 4 déc. 2019 a", 12),
        ] {
            match lire_list(ligne, maintenant) {
                Ligne::Element(l) => {
                    assert_eq!(l.nom, "a", "{ligne}");
                    assert_eq!(l.taille, 5, "{ligne}");
                    let (_, mo, j, ..) = unix_vers_civil(l.mtime.unwrap());
                    assert_eq!((mo, j), (mois, 4), "{ligne}");
                }
                autre => panic!("{ligne} : {autre:?}"),
            }
        }
        assert_eq!(lire_list("total 12", maintenant), Ligne::Ignoree);
        assert_eq!(lire_list("insgesamt 12", maintenant), Ligne::Ignoree);
        assert_eq!(lire_list("", maintenant), Ligne::Ignoree);
        assert_eq!(
            lire_list("drwxr-xr-x 2 u g 4096 Jan 5 2019 ..", maintenant),
            Ligne::Ignoree
        );
        assert_eq!(
            lire_list("-rw-r--r-- 1 u g 5 Xyz 04 05:06 a", maintenant),
            Ligne::Illisible
        );
        assert_eq!(lire_mlsd("type=cdir; ."), Ligne::Ignoree);
        assert_eq!(lire_mlsd(""), Ligne::Ignoree);
        assert_eq!(lire_mlsd("illisible"), Ligne::Illisible);
        assert_eq!(lire_mlsd("size=3; sans_type"), Ligne::Illisible);
        assert!(matches!(
            lire_mlsd("type=file;size=3; x"),
            Ligne::Element(_)
        ));
    }

    #[test]
    fn list_dos() {
        let l = analyser_list(
            "03-04-21  05:06PM                 1234 rapport final.doc",
            0,
        )
        .unwrap();
        assert_eq!(
            (l.nom.as_str(), l.taille, l.mtime),
            (
                "rapport final.doc",
                1234,
                civil_vers_unix(2021, 3, 4, 17, 6, 0)
            )
        );
        let d = analyser_list("12-31-1999  12:00AM       <DIR>          vieux", 0).unwrap();
        assert_eq!(
            (d.nature, d.mtime),
            (
                NatureElement::Dossier,
                civil_vers_unix(1999, 12, 31, 0, 0, 0)
            )
        );
    }
}
