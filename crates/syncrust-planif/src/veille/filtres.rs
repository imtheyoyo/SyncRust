//! Filtres purs de la veille (`docs/PLAN_v0.5.md` §5.4) : jokers sans casse
//! (lettre, étiquette, numéro de série, nom de programme), fenêtres horaires
//! et jours, codes Windows d'un raccourci, suivi des volumes présents.
//!
//! Tout est testé sous Linux ; les sources Windows n'appellent que ces
//! fonctions pour décider.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone};
use syncrust_core::profil_v05::{DeclPeripherique, JourSemaine};
use syncrust_core::{Contexte, FenetreHoraire, Profil, Raccourci};

/// Vrai si `texte` correspond au `motif` : `*` (toute suite, même vide) et
/// `?` (un caractère), sans casse.
pub fn joker(motif: &str, texte: &str) -> bool {
    let m: Vec<char> = motif.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = texte.chars().flat_map(char::to_lowercase).collect();
    // Algorithme glouton avec retour au dernier `*` (linéaire en pratique).
    let (mut i, mut j) = (0usize, 0usize);
    let mut etoile: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < m.len() && (m[i] == '?' || m[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < m.len() && m[i] == '*' {
            etoile = Some((i, j));
            i += 1;
        } else if let Some((ei, ej)) = etoile {
            i = ei + 1;
            j = ej + 1;
            etoile = Some((ei, ej + 1));
        } else {
            return false;
        }
    }
    m[i..].iter().all(|c| *c == '*')
}

/// Lettre de lecteur normalisée : `E`, `e:` ou `E:\` donnent `E`.
fn lettre_normalisee(s: &str) -> String {
    s.trim()
        .trim_end_matches(['\\', '/'])
        .trim_end_matches(':')
        .to_string()
}

/// Volume arrivé, tel que lu par `GetVolumeInformationW`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeArrive<'a> {
    pub lettre: char,
    pub etiquette: &'a str,
    pub numero_serie: &'a str,
}

/// Vrai si le volume satisfait tous les filtres non vides du déclencheur
/// (ET, jokers, sans casse). Un déclencheur sans aucun filtre (refusé par
/// `verifier_v05`) ne correspond à rien.
pub fn volume_correspond(d: &DeclPeripherique, v: &VolumeArrive<'_>) -> bool {
    let filtres = [
        (lettre_normalisee(&d.lettre), v.lettre.to_string()),
        (d.etiquette.trim().to_string(), v.etiquette.to_string()),
        (
            d.numero_serie.trim().to_string(),
            v.numero_serie.to_string(),
        ),
    ];
    let mut au_moins_un = false;
    for (motif, valeur) in &filtres {
        if motif.is_empty() {
            continue;
        }
        au_moins_un = true;
        if !joker(motif, valeur) {
            return false;
        }
    }
    au_moins_un
}

/// Lettre de lecteur (majuscule) d'un chemin Windows absolu (`E:\…`,
/// `\\?\E:\…`) ; `None` : chemin relatif, UNC, URL ou volume sans lettre.
pub fn lettre_du_chemin(chemin: &str) -> Option<char> {
    let c = chemin.trim();
    let c = c.strip_prefix(r"\\?\").unwrap_or(c);
    match c.as_bytes() {
        [l, b':', ..] if l.is_ascii_alphabetic() => Some(char::from(l.to_ascii_uppercase())),
        _ => None,
    }
}

/// Raison de refuser l'exécution de `p` à l'arrivée du volume `lettre` : des
/// côtés sont sur des lecteurs à lettre, mais aucun sur celui qui arrive.
/// Windows a pu donner à la clé une autre lettre que celle du profil, et le
/// lecteur visé est alors un autre disque. `None` : lancement permis (aussi
/// quand aucun côté n'a de lettre : partages réseau, emplacements distants).
pub fn refus_volume(p: &Profil, lettre: char) -> Option<String> {
    let brut = [&p.gauche, &p.droite].map(|c| c.to_string_lossy().into_owned());
    let cotes = if brut.iter().any(|c| c.contains('%')) {
        let d = syncrust_core::developper_profil(p, &Contexte::depuis_profil(p));
        [&d.gauche, &d.droite].map(|c| c.to_string_lossy().into_owned())
    } else {
        brut
    };
    let lettres: Vec<char> = cotes
        .iter()
        .filter_map(|c| lettre_du_chemin(c).or_else(|| lettre_du_relatif(c)))
        .collect();
    if lettres.is_empty() || lettres.contains(&lettre.to_ascii_uppercase()) {
        return None;
    }
    let vus: Vec<String> = lettres.iter().map(|l| format!("{l}:")).collect();
    Some(format!(
        "volume arrivé en {lettre}: alors que le profil vise {} : non lancé, ce serait \
         peut-être un autre disque. Donnez au volume la lettre attendue, ou désignez-le dans le \
         profil par son étiquette (%LABEL=étiquette%)",
        vus.join(" et ")
    ))
}

/// Lettre du lecteur d'un chemin relatif (dossier courant) ; hors Windows,
/// aucune.
#[cfg(windows)]
fn lettre_du_relatif(chemin: &str) -> Option<char> {
    if chemin.contains("://") || chemin.starts_with(['\\', '/']) {
        return None;
    }
    lettre_du_chemin(&std::path::absolute(chemin).ok()?.to_string_lossy())
}

#[cfg(not(windows))]
fn lettre_du_relatif(_chemin: &str) -> Option<char> {
    None
}

/// Numéro de série d'un volume au format `XXXX-XXXX` (hexadécimal majuscule).
pub fn formater_numero_serie(n: u32) -> String {
    format!("{:04X}-{:04X}", n >> 16, n & 0xFFFF)
}

/// Vrai si le nom d'image `nom` (`notepad.exe`) correspond au motif du
/// déclencheur de programme (jokers, sans casse). Un motif sans extension
/// accepte aussi `<motif>.exe`.
pub fn programme_correspond(motif: &str, nom: &str) -> bool {
    let motif = motif.trim();
    if motif.is_empty() {
        return false;
    }
    joker(motif, nom) || (!motif.contains('.') && joker(&format!("{motif}.exe"), nom))
}

// ---------------------------------------------------------------------------
// Fenêtres horaires et jours
// ---------------------------------------------------------------------------

/// Plage d'admissibilité d'un déclencheur périodique : fenêtre horaire
/// facultative et jours permis (vide : tous).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plage {
    pub fenetre: Option<FenetreHoraire>,
    pub jours: Vec<chrono::Weekday>,
}

impl Plage {
    /// Plage d'après les champs du profil (fenêtre déjà vérifiée par
    /// `verifier_v05` ; illisible : erreur).
    pub fn depuis(fenetre: &str, jours: &[JourSemaine]) -> syncrust_core::Result<Plage> {
        let fenetre = if fenetre.trim().is_empty() {
            None
        } else {
            Some(FenetreHoraire::analyser(fenetre)?)
        };
        Ok(Plage {
            fenetre,
            jours: jours.iter().map(|j| j.chrono()).collect(),
        })
    }

    fn passe_minuit(&self) -> bool {
        self.fenetre.is_some_and(|f| f.fin <= f.debut)
    }

    /// Jour auquel appartient l'instant : pour une fenêtre qui passe minuit,
    /// la partie après minuit appartient à la veille (`22:00-06:00` le lundi
    /// couvre le mardi jusqu'à 06:00).
    fn jour_effectif(&self, t: &DateTime<Local>) -> NaiveDate {
        let d = t.date_naive();
        match self.fenetre {
            Some(f) if self.passe_minuit() && t.time() < f.fin => d.pred_opt().unwrap_or(d),
            _ => d,
        }
    }

    /// Vrai si `t` est dans la fenêtre, un jour permis.
    pub fn admet(&self, t: &DateTime<Local>) -> bool {
        if let Some(f) = self.fenetre {
            if !f.contient(t.time()) {
                return false;
            }
        }
        self.jours.is_empty() || self.jours.contains(&self.jour_effectif(t).weekday())
    }

    /// Premier instant admis à partir de `t` (inclus) : `t` lui-même, sinon la
    /// prochaine ouverture de la fenêtre un jour permis (minuit un jour permis
    /// sans fenêtre). `None` si rien dans les 8 jours (impossible avec des
    /// champs vérifiés).
    pub fn prochaine(&self, t: DateTime<Local>) -> Option<DateTime<Local>> {
        if self.admet(&t) {
            return Some(t);
        }
        let debut = self.fenetre.map_or(NaiveTime::MIN, |f| f.debut);
        let jour0 = t.date_naive();
        for k in 0..=8 {
            let jour = jour0 + Duration::days(k);
            let Some(candidat) = local(jour, debut) else {
                continue;
            };
            if candidat > t && self.admet(&candidat) {
                return Some(candidat);
            }
        }
        None
    }
}

/// Instant local d'une date et d'une heure : heure inexistante (passage à
/// l'heure d'été) décalée d'une heure ; heure ambiguë : la première.
fn local(jour: NaiveDate, heure: NaiveTime) -> Option<DateTime<Local>> {
    let naif = jour.and_time(heure);
    Local.from_local_datetime(&naif).earliest().or_else(|| {
        Local
            .from_local_datetime(&(naif + Duration::hours(1)))
            .earliest()
    })
}

// ---------------------------------------------------------------------------
// Raccourcis : codes Windows
// ---------------------------------------------------------------------------

/// `MOD_ALT`, `MOD_CONTROL`, `MOD_SHIFT`, `MOD_WIN`, `MOD_NOREPEAT`.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

/// Modificateurs (`MOD_*`, avec `MOD_NOREPEAT`) et code de touche virtuelle
/// d'un raccourci analysé, pour `RegisterHotKey`.
pub fn codes_raccourci(r: &Raccourci) -> Option<(u32, u32)> {
    let mut m = MOD_NOREPEAT;
    for (actif, bit) in [
        (r.ctrl, MOD_CONTROL),
        (r.alt, MOD_ALT),
        (r.maj, MOD_SHIFT),
        (r.win, MOD_WIN),
    ] {
        if actif {
            m |= bit;
        }
    }
    let t = r.touche.as_str();
    let vk = if t.len() == 1 && t.chars().all(|c| c.is_ascii_alphanumeric()) {
        u32::from(t.as_bytes()[0].to_ascii_uppercase())
    } else if let Some(n) = t.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if !(1..=24).contains(&n) {
            return None;
        }
        0x70 + n - 1
    } else {
        match t {
            "ESPACE" => 0x20,
            "ENTREE" => 0x0D,
            "ECHAP" => 0x1B,
            "TAB" => 0x09,
            "INSER" => 0x2D,
            "SUPPR" => 0x2E,
            "DEBUT" => 0x24,
            "FIN" => 0x23,
            "PGPREC" => 0x21,
            "PGSUIV" => 0x22,
            "HAUT" => 0x26,
            "BAS" => 0x28,
            "GAUCHE" => 0x25,
            "DROITE" => 0x27,
            "PAUSE" => 0x13,
            _ => return None,
        }
    };
    Some((m, vk))
}

// ---------------------------------------------------------------------------
// Volumes présents
// ---------------------------------------------------------------------------

/// Suivi des lettres de volumes présentes (masque `GetLogicalDrives`) : une
/// arrivée ne compte que pour une lettre absente jusque-là ; les volumes déjà
/// présents au démarrage de la veille sont donc ignorés.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SuiviVolumes {
    presents: u32,
}

impl SuiviVolumes {
    /// Suivi initialisé avec les volumes présents au démarrage.
    pub fn nouveau(presents: u32) -> Self {
        SuiviVolumes { presents }
    }

    /// Lettres réellement arrivées pour un masque `DBT_DEVICEARRIVAL`.
    pub fn arrivee(&mut self, masque: u32) -> Vec<char> {
        let nouveaux = masque & !self.presents;
        self.presents |= masque;
        lettres(nouveaux)
    }

    /// Retrait (`DBT_DEVICEREMOVECOMPLETE`) : la lettre pourra arriver de nouveau.
    pub fn retrait(&mut self, masque: u32) {
        self.presents &= !masque;
    }
}

/// Lettres d'un masque de lecteurs (bit 0 = `A`).
pub fn lettres(masque: u32) -> Vec<char> {
    (0..26u8)
        .filter(|i| masque & (1 << i) != 0)
        .map(|i| char::from(b'A' + i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jokers() {
        assert!(joker("sauv*", "SAUVEGARDE"));
        assert!(joker("*", ""));
        assert!(joker("1A2B-*", "1a2b-3c4d"));
        assert!(joker("note?ad.exe", "Notepad.EXE"));
        assert!(!joker("note?ad.exe", "notepd.exe"));
        assert!(joker("*a*b*c", "xxaxxbxxc"));
        assert!(!joker("*a*b*c", "xxaxxbxxcx"));
        assert!(joker("é*", "École"));
        assert!(!joker("", "x"));
        assert!(joker("", ""));
    }

    #[test]
    fn filtres_de_volume_en_et() {
        let d = |l: &str, e: &str, n: &str| DeclPeripherique {
            lettre: l.into(),
            etiquette: e.into(),
            numero_serie: n.into(),
            delai_s: 5,
        };
        let v = VolumeArrive {
            lettre: 'F',
            etiquette: "SAUVEGARDE",
            numero_serie: "1A2B-3C4D",
        };
        assert!(volume_correspond(&d("", "sauv*", "1A2B-*"), &v));
        assert!(volume_correspond(&d("f:", "", ""), &v));
        assert!(volume_correspond(&d("F:\\", "", ""), &v));
        assert!(!volume_correspond(&d("E:", "sauv*", ""), &v));
        assert!(!volume_correspond(
            &d("", "sauv*", "1A2B-*"),
            &VolumeArrive {
                etiquette: "AUTRE",
                ..v.clone()
            }
        ));
        assert!(!volume_correspond(&d("", "", ""), &v));
        assert_eq!(formater_numero_serie(0x1A2B_3C4D), "1A2B-3C4D");
        assert_eq!(formater_numero_serie(0xBEEF), "0000-BEEF");
    }

    #[test]
    fn programmes() {
        assert!(programme_correspond("note*.exe", "notepad.exe"));
        assert!(programme_correspond("OUTLOOK.EXE", "outlook.exe"));
        assert!(programme_correspond("outlook", "Outlook.exe"));
        assert!(!programme_correspond("outlook", "outlook2.exe"));
        assert!(!programme_correspond("", "x.exe"));
    }

    fn t(j: u32, h: u32, m: u32) -> DateTime<Local> {
        // Décembre 2026 : lundi 14.
        Local.with_ymd_and_hms(2026, 12, j, h, m, 0).unwrap()
    }

    #[test]
    fn plage_simple_et_jours() {
        let p = Plage::depuis("08:00-10:00", &[]).unwrap();
        assert!(!p.admet(&t(14, 7, 59)));
        assert!(p.admet(&t(14, 8, 0)));
        assert!(!p.admet(&t(14, 10, 0)));
        assert_eq!(p.prochaine(t(14, 7, 30)), Some(t(14, 8, 0)));
        assert_eq!(p.prochaine(t(14, 9, 0)), Some(t(14, 9, 0)));
        assert_eq!(p.prochaine(t(14, 10, 0)), Some(t(15, 8, 0)));
        // Lundi et mercredi seulement.
        let p = Plage::depuis("08:00-10:00", &[JourSemaine::Lun, JourSemaine::Mer]).unwrap();
        assert_eq!(p.prochaine(t(14, 11, 0)), Some(t(16, 8, 0)));
        // Jours sans fenêtre : minuit du prochain jour permis.
        let p = Plage::depuis("", &[JourSemaine::Ven]).unwrap();
        assert_eq!(p.prochaine(t(14, 11, 0)), Some(t(18, 0, 0)));
        assert!(Plage::default().admet(&t(14, 3, 0)));
    }

    #[test]
    fn plage_a_cheval_sur_minuit() {
        let p = Plage::depuis("22:00-06:00", &[JourSemaine::Lun]).unwrap();
        assert!(p.admet(&t(14, 23, 0)));
        // Mardi 02:00 : appartient à la fenêtre du lundi.
        assert!(p.admet(&t(15, 2, 0)));
        // Lundi 02:00 : fenêtre du dimanche, non permise.
        assert!(!p.admet(&t(14, 2, 0)));
        assert!(!p.admet(&t(15, 6, 0)));
        assert_eq!(p.prochaine(t(14, 12, 0)), Some(t(14, 22, 0)));
        assert_eq!(p.prochaine(t(15, 7, 0)), Some(t(21, 22, 0)));
    }

    #[test]
    fn codes_des_raccourcis() {
        let c = |s: &str| codes_raccourci(&Raccourci::analyser(s).unwrap()).unwrap();
        assert_eq!(
            c("Ctrl+Alt+S"),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, 0x53)
        );
        assert_eq!(c("Win+F12"), (MOD_NOREPEAT | MOD_WIN, 0x7B));
        assert_eq!(
            c("Maj+Ctrl+1"),
            (MOD_NOREPEAT | MOD_SHIFT | MOD_CONTROL, 0x31)
        );
        assert_eq!(c("Alt+F24").1, 0x87);
        assert_eq!(c("Ctrl+Pause").1, 0x13);
        assert!(Raccourci::analyser("S").is_err());
    }

    #[test]
    fn suivi_des_volumes() {
        // C: et D: présents au démarrage.
        let mut s = SuiviVolumes::nouveau(0b1100);
        assert_eq!(s.arrivee(0b0100), Vec::<char>::new());
        assert_eq!(s.arrivee(0b11_0000), vec!['E', 'F']);
        assert_eq!(s.arrivee(0b1_0000), Vec::<char>::new());
        s.retrait(0b1_0000);
        assert_eq!(s.arrivee(0b1_0000), vec!['E']);
        assert_eq!(lettres(1 | (1 << 25)), vec!['A', 'Z']);
    }
}
