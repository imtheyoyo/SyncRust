//! Volumes : énumération et résolution des variables `%LABEL=…%` et voisines.
//!
//! Le noyau ([`resoudre`], [`resoudre_disque`]) est PUR : il travaille sur une
//! liste de [`InfoVolume`] et se teste avec des listes factices. L'énumération
//! réelle ([`enumerer`]) n'existe que sous Windows (`FindFirstVolumeW`,
//! `GetVolumePathNamesForVolumeNameW`, `GetVolumeInformationW`) ; ailleurs elle
//! renvoie une liste vide.
//!
//! Variables prises en charge (le nom du préfixe est insensible à la casse) :
//!
//! | Variable | Valeur |
//! |---|---|
//! | `%LABEL=x%` | lettre du volume d'étiquette `x`, avec séparateur final (`E:\`) |
//! | `%LABELVOL=x%` | chemin GUID du volume d'étiquette `x` (`\\?\Volume{…}\`) |
//! | `%SERIAL=x%` / `%SERIALVOL=x%` | idem d'après le numéro de série du volume |
//! | `%LABELOF=E:%` / `%LABELOFVOL=guid%` | étiquette d'un lecteur / d'un volume |
//! | `%SERIALOF=E:%` / `%SERIALOFVOL=guid%` | numéro de série d'un lecteur / d'un volume |
//! | `%DISKLABEL%` / `%DISKSERIAL%` | étiquette / série du lecteur en tête de la chaîne développée |
//! | `%IGNORE_ERR%` | tolère plusieurs volumes de même étiquette ou série (le premier est pris) |
//!
//! Règles : un volume introuvable est toujours une erreur ; plusieurs volumes
//! correspondants aussi, sauf `%IGNORE_ERR%` (choix indéterminé mais
//! déterministe : lettre de lecteur d'abord, puis ordre du chemin GUID). Le
//! numéro de série se note `1234-ABCD`, avec ou sans tiret, en majuscules ou non.
//! `HWSERIAL` (numéro de série matériel) n'est pas pris en charge.

/// Un volume du système.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoVolume {
    /// Chemin `\\?\Volume{GUID}\`.
    pub chemin_guid: String,
    /// Points de montage (`E:\`, dossiers montés).
    pub points_montage: Vec<String>,
    pub etiquette: String,
    /// Numéro de série du volume.
    pub serie: u32,
}

/// Préfixes de recherche (valeur après `=`).
const PREFIXES_RECHERCHE: [&str; 4] = ["LABEL", "LABELVOL", "SERIAL", "SERIALVOL"];
/// Préfixes de lecture inverse.
const PREFIXES_INVERSES: [&str; 4] = ["LABELOF", "LABELOFVOL", "SERIALOF", "SERIALOFVOL"];

/// Sépare `NOM=valeur` ; le nom est rendu en majuscules.
fn decouper(variable: &str) -> Option<(String, &str)> {
    let (nom, valeur) = variable.split_once('=')?;
    Some((nom.to_ascii_uppercase(), valeur))
}

/// La variable (texte entre les deux `%`) commence-t-elle par un préfixe de
/// volume à valeur (`LABEL=`, `SERIALOF=`…) ? Seuls ces préfixes autorisent des
/// espaces dans le nom de la variable (`%LABEL=Mon disque%`).
pub fn est_variable_a_valeur(variable: &str) -> bool {
    decouper(variable).is_some_and(|(n, _)| {
        PREFIXES_RECHERCHE.contains(&n.as_str()) || PREFIXES_INVERSES.contains(&n.as_str())
    })
}

/// Valeur de recherche d'une variable `LABEL=x`, `LABELVOL=x`, `SERIAL=x` ou
/// `SERIALVOL=x` (pas des lectures inverses). Sert à imposer UNE seule valeur
/// de recherche par chaîne.
pub fn valeur_de_recherche(variable: &str) -> Option<&str> {
    let (nom, valeur) = decouper(variable)?;
    PREFIXES_RECHERCHE.contains(&nom.as_str()).then_some(valeur)
}

/// Le texte contient-il `%IGNORE_ERR%` (sans tenir compte de la casse) ?
pub fn contient_ignore_err(texte: &str) -> bool {
    texte.to_ascii_uppercase().contains("%IGNORE_ERR%")
}

/// Numéro de série au format `1234-ABCD`.
pub fn formater_serie(serie: u32) -> String {
    format!("{:04X}-{:04X}", serie >> 16, serie & 0xFFFF)
}

/// Lit un numéro de série `1234-ABCD`, `1234ABCD`, `abcd`… (1 à 8 chiffres
/// hexadécimaux, tiret facultatif).
pub fn analyser_serie(texte: &str) -> Option<u32> {
    let net: String = texte.trim().chars().filter(|c| *c != '-').collect();
    if net.is_empty() || net.len() > 8 || !net.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(&net, 16).ok()
}

/// Point de montage `X:\` (lettre de lecteur) ?
fn est_lettre(point: &str) -> bool {
    let o = point.as_bytes();
    o.len() == 3 && o[0].is_ascii_alphabetic() && o[1] == b':' && o[2] == b'\\'
}

fn avec_separateur(chemin: &str) -> String {
    if chemin.ends_with('\\') {
        chemin.to_string()
    } else {
        format!("{chemin}\\")
    }
}

/// Premier point de montage, la lettre de lecteur avant un dossier monté.
fn premier_point(v: &InfoVolume) -> Option<String> {
    v.points_montage
        .iter()
        .find(|p| est_lettre(p))
        .or_else(|| v.points_montage.first())
        .map(|p| avec_separateur(p))
}

fn decrire(v: &InfoVolume) -> String {
    premier_point(v).unwrap_or_else(|| v.chemin_guid.clone())
}

/// Désigne un lecteur : `E`, `E:` ou `E:\` (sans casse) donne `E:\`.
fn normaliser_lecteur(texte: &str) -> Option<String> {
    let t = texte.trim().trim_end_matches('\\');
    let t = t.strip_suffix(':').unwrap_or(t);
    let mut c = t.chars();
    match (c.next(), c.next()) {
        (Some(l), None) if l.is_ascii_alphabetic() => {
            Some(format!("{}:\\", l.to_ascii_uppercase()))
        }
        _ => None,
    }
}

fn volume_du_lecteur<'a>(volumes: &'a [InfoVolume], lecteur: &str) -> Option<&'a InfoVolume> {
    volumes.iter().find(|v| {
        v.points_montage
            .iter()
            .any(|p| p.eq_ignore_ascii_case(lecteur))
    })
}

fn volume_du_guid<'a>(volumes: &'a [InfoVolume], guid: &str) -> Option<&'a InfoVolume> {
    let voulu = avec_separateur(guid.trim());
    volumes
        .iter()
        .find(|v| avec_separateur(&v.chemin_guid).eq_ignore_ascii_case(&voulu))
}

/// Résout une variable de volume (`LABEL=x`, `SERIAL=x`, `LABELOF=E:`…)
/// d'après `volumes`. `None` : ce n'est pas une variable de volume ; `Some(Err)` :
/// volume introuvable ou ambigu (sauf `ignorer_err`). Fonction pure.
///
/// `IGNORE_ERR` se résout en texte vide (c'est sa PRÉSENCE dans la chaîne qui
/// compte, voir [`contient_ignore_err`]). `DISKLABEL` et `DISKSERIAL` ne sont
/// pas résolus ici : ils dépendent du début de la chaîne, voir [`resoudre_disque`].
pub fn resoudre(
    variable: &str,
    volumes: &[InfoVolume],
    ignorer_err: bool,
) -> Option<Result<String, String>> {
    if variable.eq_ignore_ascii_case("IGNORE_ERR") {
        return Some(Ok(String::new()));
    }
    let (nom, valeur) = decouper(variable)?;
    match nom.as_str() {
        "LABEL" | "LABELVOL" | "SERIAL" | "SERIALVOL" => {
            Some(rechercher(&nom, valeur, volumes, ignorer_err))
        }
        "LABELOF" | "SERIALOF" => Some(lecture_inverse(&nom, valeur, volumes, false)),
        "LABELOFVOL" | "SERIALOFVOL" => Some(lecture_inverse(&nom, valeur, volumes, true)),
        _ => None,
    }
}

/// Ce que cherche une variable `LABEL=` ou `SERIAL=`.
enum Critere<'a> {
    Etiquette(&'a str),
    Serie(u32),
}

impl Critere<'_> {
    fn correspond(&self, v: &InfoVolume) -> bool {
        match self {
            Critere::Etiquette(e) => v.etiquette.eq_ignore_ascii_case(e),
            Critere::Serie(s) => v.serie == *s,
        }
    }

    fn decrire(&self) -> String {
        match self {
            Critere::Etiquette(e) => format!("l'étiquette « {e} »"),
            Critere::Serie(s) => format!("le numéro de série {}", formater_serie(*s)),
        }
    }
}

fn rechercher(
    nom: &str,
    valeur: &str,
    volumes: &[InfoVolume],
    ignorer_err: bool,
) -> Result<String, String> {
    let en_guid = nom.ends_with("VOL");
    let critere = if nom.starts_with("LABEL") {
        if valeur.is_empty() {
            return Err(format!(
                "%{nom}=% : l'étiquette recherchée ne peut pas être vide"
            ));
        }
        Critere::Etiquette(valeur)
    } else {
        let serie = analyser_serie(valeur).ok_or_else(|| {
            format!("%{nom}={valeur}% : numéro de série invalide (format attendu : 1234-ABCD)")
        })?;
        Critere::Serie(serie)
    };
    let quoi = critere.decrire();
    let mut trouves: Vec<&InfoVolume> = volumes.iter().filter(|v| critere.correspond(v)).collect();
    // Ordre déterministe : lettre de lecteur d'abord, puis chemin GUID.
    trouves.sort_by(|a, b| {
        let la = a.points_montage.iter().any(|p| est_lettre(p));
        let lb = b.points_montage.iter().any(|p| est_lettre(p));
        lb.cmp(&la).then_with(|| a.chemin_guid.cmp(&b.chemin_guid))
    });
    let Some(premier) = trouves.first() else {
        return Err(format!("aucun volume n'a {quoi}"));
    };
    if trouves.len() > 1 && !ignorer_err {
        let liste: Vec<String> = trouves.iter().map(|v| decrire(v)).collect();
        return Err(format!(
            "{} volumes ont {quoi} ({}) ; utilisez %SERIALVOL=…% pour un volume précis, \
             ou ajoutez %IGNORE_ERR% pour accepter un choix indéterminé",
            trouves.len(),
            liste.join(", ")
        ));
    }
    if en_guid {
        Ok(avec_separateur(&premier.chemin_guid))
    } else {
        premier_point(premier).ok_or_else(|| {
            format!(
                "le volume qui a {quoi} n'a ni lettre de lecteur ni point de montage ; \
                 utilisez %{nom}VOL=…%"
            )
        })
    }
}

fn lecture_inverse(
    nom: &str,
    valeur: &str,
    volumes: &[InfoVolume],
    par_guid: bool,
) -> Result<String, String> {
    let volume = if par_guid {
        volume_du_guid(volumes, valeur)
            .ok_or_else(|| format!("%{nom}={valeur}% : aucun volume de ce nom"))?
    } else {
        let lecteur = normaliser_lecteur(valeur)
            .ok_or_else(|| format!("%{nom}={valeur}% : lettre de lecteur attendue (ex. E:)"))?;
        volume_du_lecteur(volumes, &lecteur)
            .ok_or_else(|| format!("%{nom}={valeur}% : aucun volume monté sur {lecteur}"))?
    };
    Ok(if nom.starts_with("LABEL") {
        volume.etiquette.clone()
    } else {
        formater_serie(volume.serie)
    })
}

/// Volume désigné par le DÉBUT d'une chaîne développée : `E:\…` ou
/// `\\?\Volume{…}\…`.
fn volume_en_tete<'a>(debut: &str, volumes: &'a [InfoVolume]) -> Option<&'a InfoVolume> {
    let t = debut.trim_start();
    let bas = t.to_ascii_lowercase();
    if bas.starts_with("\\\\?\\volume{") {
        let fin = t.find('}')? + 1;
        return volume_du_guid(volumes, &t[..fin]);
    }
    let mut c = t.chars();
    match (c.next(), c.next()) {
        (Some(l), Some(':')) if l.is_ascii_alphabetic() => {
            volume_du_lecteur(volumes, &format!("{}:\\", l.to_ascii_uppercase()))
        }
        _ => None,
    }
}

/// Remplace les caractères interdits dans un nom de fichier.
fn nom_sur(texte: &str) -> String {
    texte
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_string()
}

/// `DISKLABEL` / `DISKSERIAL` : étiquette ou série du volume en tête de
/// `debut_chaine` (la chaîne déjà développée, ex. `D:\Archives\`). `None` si
/// `variable` n'est pas l'une des deux. L'étiquette est rendue sûre pour un nom
/// de dossier (caractères interdits remplacés par `_`). Une étiquette vide est
/// refusée : `D:\%DISKLABEL%` viserait la racine du disque.
pub fn resoudre_disque(
    variable: &str,
    debut_chaine: &str,
    volumes: &[InfoVolume],
) -> Option<Result<String, String>> {
    let etiquette = variable.eq_ignore_ascii_case("DISKLABEL");
    if !etiquette && !variable.eq_ignore_ascii_case("DISKSERIAL") {
        return None;
    }
    let nom = variable.to_ascii_uppercase();
    let Some(v) = volume_en_tete(debut_chaine, volumes) else {
        return Some(Err(format!(
            "%{nom}% exige un chemin qui commence par un lecteur (ex. D:\\…) ou un volume \
             présent ; trouvé : « {} »",
            debut_chaine.chars().take(40).collect::<String>()
        )));
    };
    if !etiquette {
        return Some(Ok(formater_serie(v.serie)));
    }
    let sur = nom_sur(&v.etiquette);
    if sur.is_empty() {
        return Some(Err(format!(
            "%{nom}% : le volume {} n'a pas d'étiquette utilisable",
            decrire(v)
        )));
    }
    Some(Ok(sur))
}

/// Liste des volumes du système (vide hors Windows). Les volumes dont les
/// informations sont illisibles (lecteur sans média, par exemple) sont ignorés.
pub fn enumerer() -> Vec<InfoVolume> {
    #[cfg(windows)]
    {
        enumerer_windows()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
fn depuis_utf16(tampon: &[u16]) -> String {
    let fin = tampon.iter().position(|&c| c == 0).unwrap_or(tampon.len());
    String::from_utf16_lossy(&tampon[..fin])
}

#[cfg(windows)]
fn enumerer_windows() -> Vec<InfoVolume> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose,
    };

    let mut resultat = Vec::new();
    // 50 caractères suffisent pour `\\?\Volume{GUID}\` ; MAX_PATH par prudence.
    let mut nom = [0u16; 260];
    // SAFETY: `nom` est un tampon valide de 260 u16 modifiable, sa longueur est
    // transmise telle quelle.
    let h = unsafe { FindFirstVolumeW(nom.as_mut_ptr(), nom.len() as u32) };
    if h == INVALID_HANDLE_VALUE {
        return resultat;
    }
    loop {
        if let Some(v) = info_volume(&depuis_utf16(&nom)) {
            resultat.push(v);
        }
        // SAFETY: `h` est le handle valide renvoyé par FindFirstVolumeW (pas
        // encore fermé) ; `nom` est un tampon valide de 260 u16.
        let suivant = unsafe { FindNextVolumeW(h, nom.as_mut_ptr(), nom.len() as u32) };
        if suivant == 0 {
            break;
        }
    }
    // SAFETY: `h` n'a pas été fermé ; on ne l'utilise plus ensuite.
    unsafe { FindVolumeClose(h) };
    resultat
}

/// Informations d'un volume `\\?\Volume{GUID}\` ; `None` si elles sont illisibles.
#[cfg(windows)]
fn info_volume(guid: &str) -> Option<InfoVolume> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetVolumeInformationW, GetVolumePathNamesForVolumeNameW,
    };

    let mut racine: Vec<u16> = guid.encode_utf16().collect();
    racine.push(0);

    // Types sans volume interrogeable : DRIVE_UNKNOWN (0), DRIVE_NO_ROOT_DIR (1).
    // SAFETY: `racine` est une chaîne UTF-16 terminée par un NUL.
    let type_lecteur = unsafe { GetDriveTypeW(racine.as_ptr()) };
    if type_lecteur <= 1 {
        return None;
    }

    let mut etiquette = [0u16; 261];
    let mut serie = 0u32;
    // SAFETY: `racine` est terminée par un NUL ; `etiquette` est un tampon de
    // 261 u16 dont la taille est transmise ; `serie` est un u32 valide ; les
    // pointeurs facultatifs restants sont nuls (permis par l'API).
    let ok = unsafe {
        GetVolumeInformationW(
            racine.as_ptr(),
            etiquette.as_mut_ptr(),
            etiquette.len() as u32,
            &mut serie,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }

    // Points de montage : liste de chaînes terminées par un NUL, finie par un NUL double.
    let mut tampon = vec![0u16; 1024];
    let mut points = Vec::new();
    for _ in 0..2 {
        let mut requis = 0u32;
        // SAFETY: `racine` est terminée par un NUL ; `tampon` est valide pour
        // `tampon.len()` u16 ; `requis` est un u32 valide.
        let ok = unsafe {
            GetVolumePathNamesForVolumeNameW(
                racine.as_ptr(),
                tampon.as_mut_ptr(),
                tampon.len() as u32,
                &mut requis,
            )
        };
        if ok != 0 {
            points = tampon
                .split(|&c| c == 0)
                .take_while(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            break;
        }
        // Tampon trop petit : `requis` donne la taille nécessaire, on réessaie une fois.
        if requis as usize > tampon.len() {
            tampon = vec![0u16; requis as usize];
        } else {
            break;
        }
    }

    Some(InfoVolume {
        chemin_guid: guid.to_string(),
        points_montage: points,
        etiquette: depuis_utf16(&etiquette),
        serie,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(guid: &str, points: &[&str], etiquette: &str, serie: u32) -> InfoVolume {
        InfoVolume {
            chemin_guid: format!("\\\\?\\Volume{{{guid}}}\\"),
            points_montage: points.iter().map(|s| s.to_string()).collect(),
            etiquette: etiquette.to_string(),
            serie,
        }
    }

    fn liste() -> Vec<InfoVolume> {
        vec![
            vol("aaaa", &["C:\\"], "Systeme", 0x1111_2222),
            vol("bbbb", &["E:\\"], "SAUVEGARDE", 0x1234_ABCD),
            vol(
                "cccc",
                &["F:\\", "D:\\montage\\"],
                "Mon Disque",
                0x0000_00FF,
            ),
            vol("dddd", &[], "SANS_LETTRE", 0xDEAD_BEEF),
        ]
    }

    fn ok(v: &str, l: &[InfoVolume]) -> String {
        resoudre(v, l, false).unwrap().unwrap()
    }
    fn err(v: &str, l: &[InfoVolume]) -> String {
        resoudre(v, l, false).unwrap().unwrap_err()
    }

    #[test]
    fn etiquette_donne_la_lettre_avec_separateur() {
        let l = liste();
        assert_eq!(ok("LABEL=SAUVEGARDE", &l), "E:\\");
        assert_eq!(ok("label=sauvegarde", &l), "E:\\");
        assert_eq!(ok("LABEL=Mon Disque", &l), "F:\\");
        assert_eq!(ok("LABELVOL=SAUVEGARDE", &l), "\\\\?\\Volume{bbbb}\\");
    }

    #[test]
    fn serie_accepte_tiret_et_casse_libres() {
        let l = liste();
        for s in ["1234-ABCD", "1234ABCD", "1234-abcd", "  1234-ABCD "] {
            assert_eq!(ok(&format!("SERIAL={s}"), &l), "E:\\", "{s}");
        }
        assert_eq!(ok("SERIALVOL=1234-ABCD", &l), "\\\\?\\Volume{bbbb}\\");
        // Sans zéros de tête.
        assert_eq!(ok("SERIAL=ff", &l), "F:\\");
        assert_eq!(ok("SERIAL=0000-00FF", &l), "F:\\");
    }

    #[test]
    fn serie_invalide_ou_vide() {
        let l = liste();
        assert!(err("SERIAL=zzzz", &l).contains("numéro de série invalide"));
        assert!(err("SERIAL=", &l).contains("numéro de série invalide"));
        assert!(err("SERIAL=123456789", &l).contains("numéro de série invalide"));
        assert!(err("LABEL=", &l).contains("ne peut pas être vide"));
    }

    #[test]
    fn introuvable_est_une_erreur_meme_avec_ignore_err() {
        let l = liste();
        assert!(err("LABEL=INEXISTANT", &l).contains("aucun volume"));
        assert!(err("SERIAL=9999-9999", &l).contains("aucun volume"));
        assert!(resoudre("LABEL=INEXISTANT", &l, true).unwrap().is_err());
        assert!(resoudre("LABEL=X", &[], false).unwrap().is_err());
    }

    #[test]
    fn doublon_refuse_sauf_ignore_err() {
        let mut l = liste();
        l.push(vol("eeee", &["G:\\"], "sauvegarde", 0x0000_0001));
        let e = err("LABEL=SAUVEGARDE", &l);
        assert!(
            e.contains("2 volumes") && e.contains("E:\\") && e.contains("G:\\"),
            "{e}"
        );
        assert!(e.contains("IGNORE_ERR") && e.contains("SERIALVOL"));
        // Avec IGNORE_ERR : choix déterministe (lettre d'abord, puis GUID).
        assert_eq!(
            resoudre("LABEL=SAUVEGARDE", &l, true).unwrap().unwrap(),
            "E:\\"
        );
        // Le même ordre quel que soit l'ordre de la liste.
        l.reverse();
        assert_eq!(
            resoudre("LABEL=SAUVEGARDE", &l, true).unwrap().unwrap(),
            "E:\\"
        );
        // Un doublon de série.
        l.push(vol("ffff", &["H:\\"], "AUTRE", 0x1234_ABCD));
        assert!(err("SERIAL=1234-ABCD", &l).contains("volumes ont le numéro de série 1234-ABCD"));
        // Le doublon d'étiquette n'empêche pas de viser un volume précis par série.
        assert_eq!(ok("SERIAL=0000-0001", &l), "G:\\");
    }

    #[test]
    fn volume_sans_lettre() {
        let l = liste();
        assert!(err("LABEL=SANS_LETTRE", &l).contains("ni lettre de lecteur"));
        assert_eq!(ok("LABELVOL=SANS_LETTRE", &l), "\\\\?\\Volume{dddd}\\");
        // Un dossier monté sert de repli, avec séparateur final.
        let l = vec![vol("zz", &["D:\\montage"], "M", 1)];
        assert_eq!(ok("LABEL=M", &l), "D:\\montage\\");
    }

    #[test]
    fn lectures_inverses() {
        let l = liste();
        assert_eq!(ok("LABELOF=E:", &l), "SAUVEGARDE");
        assert_eq!(ok("LABELOF=e", &l), "SAUVEGARDE");
        assert_eq!(ok("LABELOF=E:\\", &l), "SAUVEGARDE");
        assert_eq!(ok("SERIALOF=E:", &l), "1234-ABCD");
        assert_eq!(ok("SERIALOF=F:", &l), "0000-00FF");
        assert_eq!(ok("LABELOFVOL=\\\\?\\Volume{cccc}\\", &l), "Mon Disque");
        assert_eq!(ok("SERIALOFVOL=\\\\?\\Volume{cccc}", &l), "0000-00FF");
        assert!(err("LABELOF=Z:", &l).contains("aucun volume monté"));
        assert!(err("LABELOF=ABC", &l).contains("lettre de lecteur attendue"));
        assert!(err("LABELOFVOL=\\\\?\\Volume{nope}\\", &l).contains("aucun volume"));
    }

    #[test]
    fn pas_une_variable_de_volume() {
        let l = liste();
        for v in [
            "DAY",
            "PATH",
            "HWSERIAL=x",
            "DISKLABEL",
            "LABELS=x",
            "LABEL",
            "",
            "a=b",
        ] {
            assert!(resoudre(v, &l, false).is_none(), "{v}");
        }
    }

    #[test]
    fn ignore_err_se_resout_en_vide() {
        assert_eq!(resoudre("IGNORE_ERR", &[], false), Some(Ok(String::new())));
        assert_eq!(resoudre("ignore_err", &[], false), Some(Ok(String::new())));
        assert!(contient_ignore_err("E:\\%ignore_err%\\x"));
        assert!(!contient_ignore_err("E:\\IGNORE_ERR"));
    }

    #[test]
    fn disque_depuis_le_debut_de_la_chaine() {
        let l = liste();
        let d = |v: &str, t: &str| resoudre_disque(v, t, &l).unwrap();
        assert_eq!(d("DISKLABEL", "E:\\Archives\\").unwrap(), "SAUVEGARDE");
        assert_eq!(d("disklabel", "e:\\x").unwrap(), "SAUVEGARDE");
        assert_eq!(d("DISKSERIAL", "E:\\").unwrap(), "1234-ABCD");
        assert_eq!(d("DISKSERIAL", "E:").unwrap(), "1234-ABCD");
        assert_eq!(
            d("DISKLABEL", "\\\\?\\Volume{cccc}\\Dossier").unwrap(),
            "Mon Disque"
        );
        assert!(d("DISKLABEL", "Z:\\x")
            .unwrap_err()
            .contains("commence par un lecteur"));
        assert!(d("DISKLABEL", "\\\\nas\\partage").is_err());
        assert!(d("DISKLABEL", "relatif").is_err());
        assert!(d("DISKLABEL", "").is_err());
        assert!(resoudre_disque("DAY", "E:\\", &l).is_none());
    }

    #[test]
    fn etiquette_de_disque_sure_pour_un_nom_de_dossier() {
        let l = vec![
            vol("1", &["E:\\"], "a/b:c*d. ", 1),
            vol("2", &["F:\\"], "", 2),
            vol("3", &["G:\\"], "...", 3),
        ];
        assert_eq!(
            resoudre_disque("DISKLABEL", "E:\\", &l).unwrap().unwrap(),
            "a_b_c_d"
        );
        for lecteur in ["F:\\", "G:\\"] {
            let e = resoudre_disque("DISKLABEL", lecteur, &l)
                .unwrap()
                .unwrap_err();
            assert!(e.contains("pas d'étiquette utilisable"), "{e}");
        }
    }

    #[test]
    fn variables_a_valeur_et_valeur_de_recherche() {
        assert!(est_variable_a_valeur("LABEL=Mon disque"));
        assert!(est_variable_a_valeur("serialof=E:"));
        assert!(!est_variable_a_valeur(" de LABEL=x"));
        assert!(!est_variable_a_valeur("DAY"));
        assert!(!est_variable_a_valeur("HWSERIAL=x"));
        assert_eq!(valeur_de_recherche("LABEL=x y"), Some("x y"));
        assert_eq!(valeur_de_recherche("SERIALVOL=1234"), Some("1234"));
        assert_eq!(valeur_de_recherche("LABELOF=E:"), None);
        assert_eq!(valeur_de_recherche("DAY"), None);
    }

    #[test]
    fn serie_aller_retour() {
        assert_eq!(formater_serie(0x1234_ABCD), "1234-ABCD");
        assert_eq!(formater_serie(0), "0000-0000");
        assert_eq!(analyser_serie("1234-ABCD"), Some(0x1234_ABCD));
        assert_eq!(analyser_serie("-"), None);
        assert_eq!(analyser_serie("12 34"), None);
    }

    #[test]
    fn enumeration_hors_windows_est_vide() {
        #[cfg(not(windows))]
        assert!(enumerer().is_empty());
        #[cfg(windows)]
        let _ = enumerer();
    }
}
