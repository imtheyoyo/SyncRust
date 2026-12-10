//! Liens symboliques, jonctions et liens physiques.
//!
//! Noyau PUR (testé sous Linux) : [`corriger_cible`], [`decider_suivi`],
//! [`analyser_reparse`], [`tampon_jonction`], [`liens_equivalents`]. Les accès
//! au système de fichiers ont une version Unix (vrais liens, testés sous Linux)
//! et une version Windows (`liens_win.rs` : points d'analyse, identité de
//! fichier), vérifiée par la CI.
//!
//! Invariants (plan v0.3 §3.1) :
//! - on n'écrit et ne supprime jamais À TRAVERS un lien (règle v0.2 maintenue) ;
//! - en `copier_lien`, remplacer ou supprimer un lien n'agit que sur LE LIEN :
//!   `remove_file` pour un lien de fichier, `remove_dir` pour un lien de dossier
//!   ou une jonction, jamais `remove_dir_all`, jamais la cible ;
//! - `suivre` : anti-récursion obligatoire (chemins canoniques et identité de
//!   fichier), garde de profondeur de [`PROFONDEUR_MAX_LIENS`] liens suivis ;
//! - les liens ne sont jamais mis en version ;
//! - un lien physique n'est créé que vers un fichier de la destination, via un
//!   temporaire puis un renommage.

use crate::journal::Journal;
use crate::profil::Versions;
use crate::scan::{IdentiteFichier, Lien, NatureLien};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[path = "liens_win.rs"]
mod imp;

/// Nombre maximal de liens de dossier suivis l'un dans l'autre.
pub const PROFONDEUR_MAX_LIENS: usize = 64;

/// Nom du fichier marqueur qui force le suivi d'un dossier déjà parcouru
/// (double scan voulu). Il ne force jamais un cycle.
pub const NOM_MARQUEUR: &str = "syncrust.scan";

// ---------------------------------------------------------------------------
// Noyau pur : chemins sous forme de texte
// ---------------------------------------------------------------------------

/// Retire les préfixes NT d'un chemin (`\??\`, `\\?\`, `\\?\UNC\`). Les cibles
/// de volume (`\??\Volume{...}\`) sont rendues telles quelles.
pub fn nettoyer_prefixe(chemin: &str) -> String {
    for p in ["\\??\\", "\\\\?\\"] {
        if let Some(reste) = chemin.strip_prefix(p) {
            if reste.starts_with("Volume{") {
                return chemin.to_string();
            }
            if let Some(unc) = reste.strip_prefix("UNC\\") {
                return format!("\\\\{unc}");
            }
            return reste.to_string();
        }
    }
    chemin.to_string()
}

/// Le texte a-t-il la forme d'un chemin Windows (lecteur, UNC, antislash) ?
fn forme_windows(chemin: &str) -> bool {
    let o = chemin.as_bytes();
    chemin.contains('\\') || (o.len() >= 2 && o[0].is_ascii_alphabetic() && o[1] == b':')
}

/// Chemin absolu : lecteur (`C:\` ou `C:/`), UNC ou racine Unix.
fn est_absolu(chemin: &str) -> bool {
    let o = chemin.as_bytes();
    chemin.starts_with('/')
        || chemin.starts_with("\\\\")
        || (o.len() >= 3
            && o[0].is_ascii_alphabetic()
            && o[1] == b':'
            && (o[2] == b'\\' || o[2] == b'/'))
}

/// Composants d'un chemin, casse d'origine (séparateurs `/` et `\` pour un
/// chemin de forme Windows, `/` seul sinon). Le second membre vaut vrai pour
/// un chemin de forme Windows (comparaison insensible à la casse).
fn decouper(chemin: &str) -> (Vec<String>, bool) {
    let propre = nettoyer_prefixe(chemin);
    let win = forme_windows(&propre);
    let morceaux: Vec<String> = if win {
        propre
            .split(['/', '\\'])
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        propre
            .split('/')
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .collect()
    };
    (morceaux, win)
}

/// Composants comparables : en minuscules pour un chemin de forme Windows.
fn composants_cle(chemin: &str) -> Vec<String> {
    let (morceaux, win) = decouper(chemin);
    if win {
        morceaux.into_iter().map(|m| m.to_lowercase()).collect()
    } else {
        morceaux
    }
}

/// `a` est-il égal à `b` ou l'un de ses ancêtres ?
fn est_prefixe(a: &[String], b: &[String]) -> bool {
    a.len() <= b.len() && a == &b[..a.len()]
}

/// Forme comparable d'une cible (sans préfixe NT, séparateurs unifiés, sans
/// séparateur final, minuscules pour un chemin de forme Windows).
pub fn forme_comparable(cible: &str) -> String {
    let propre = nettoyer_prefixe(cible);
    if forme_windows(&propre) {
        let t = propre.replace('\\', "/").to_lowercase();
        let t = t.trim_end_matches('/');
        if t.is_empty() {
            "/".to_string()
        } else {
            t.to_string()
        }
    } else if propre.len() > 1 {
        propre.trim_end_matches('/').to_string()
    } else {
        propre
    }
}

/// Réécrit une cible ABSOLUE située sous `racine_src` pour qu'elle pointe sous
/// `racine_dst` (fonction pure). `None` : aucune correction (cible relative,
/// ou hors de `racine_src`). Les préfixes NT sont ignorés ; le résultat n'en a
/// pas. La casse de la partie réécrite est conservée.
pub fn corriger_cible(cible: &str, racine_src: &str, racine_dst: &str) -> Option<String> {
    let propre = nettoyer_prefixe(cible);
    if !est_absolu(&propre) {
        return None;
    }
    let (originaux, _) = decouper(&propre);
    let cle_cible = composants_cle(&propre);
    let cle_racine = composants_cle(racine_src);
    if cle_racine.is_empty() || !est_prefixe(&cle_racine, &cle_cible) {
        return None;
    }
    let reste = &originaux[cle_racine.len()..];
    let dst = nettoyer_prefixe(racine_dst);
    let sep = if forme_windows(&dst) { '\\' } else { '/' };
    let mut resultat = dst.trim_end_matches(['/', '\\']).to_string();
    if resultat.is_empty() || resultat.ends_with(':') {
        resultat.push(sep);
    }
    for m in reste {
        if !resultat.ends_with(['/', '\\']) {
            resultat.push(sep);
        }
        resultat.push_str(m);
    }
    Some(resultat)
}

/// Cible que le lien `l` doit avoir une fois recréé sous `racine_dst`
/// (corrigée si `corriger` et si la cible est absolue sous `racine_src`).
pub fn cible_attendue(l: &Lien, racine_src: &str, racine_dst: &str, corriger: bool) -> String {
    if corriger {
        if let Some(c) = corriger_cible(&l.cible, racine_src, racine_dst) {
            return c;
        }
    }
    l.cible.clone()
}

/// Classe de nature comparée : sous Windows, fichier, dossier et jonction
/// restent distincts ; ailleurs, seule la jonction se distingue (la nature
/// d'un lien Unix dépend de l'existence de sa cible).
fn classe_nature(n: NatureLien) -> u8 {
    match n {
        NatureLien::Jonction => 2,
        NatureLien::SymboliqueDossier if cfg!(windows) => 1,
        _ => 0,
    }
}

/// Le lien `d` (destination) est-il ce que donnerait la recopie du lien `g`
/// (source) ? Compare la nature et la cible attendue.
pub fn liens_equivalents(
    g: &Lien,
    d: &Lien,
    racine_g: &str,
    racine_d: &str,
    corriger: bool,
) -> bool {
    classe_nature(g.nature) == classe_nature(d.nature)
        && forme_comparable(&cible_attendue(g, racine_g, racine_d, corriger))
            == forme_comparable(&d.cible)
}

/// Empreinte stable d'un lien (nature et cible comparable) : sert à enregistrer
/// un lien dans l'état de base sans changer le format de cet état.
pub fn empreinte_lien(l: &Lien) -> u64 {
    let texte = format!("{}|{}", classe_nature(l.nature), forme_comparable(&l.cible));
    let h = blake3::hash(texte.as_bytes());
    let o = h.as_bytes();
    u64::from_le_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]])
}

/// Décision de suivi d'un lien en mode `suivre`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionSuivi {
    Suivre,
    /// Ignoré, avec la raison (devient un avertissement).
    Ignorer(String),
}

/// Décide s'il faut suivre un lien de dossier (fonction pure, chemins
/// canoniques) :
/// - `cible` : cible canonique du lien ;
/// - `racine` : racine canonique du scan ;
/// - `suivis` : cibles canoniques déjà suivies ;
/// - `ancetres` : chemins canoniques des dossiers physiques en cours de
///   parcours (le dossier courant et ceux où un lien a été franchi) ;
/// - `marqueur` : vrai si la cible contient le fichier [`NOM_MARQUEUR`].
///
/// Règles : une cible qui est un ancêtre (ou égale) d'un dossier en cours de
/// parcours est un cycle, ignoré MÊME avec le marqueur. Sans marqueur, une cible
/// sous la racine, qui contient la racine ou qui chevauche un lien déjà suivi
/// est ignorée (le contenu serait copié deux fois). Avec le marqueur, ces trois
/// cas sont suivis (double scan voulu).
pub fn decider_suivi(
    cible: &str,
    racine: &str,
    suivis: &[String],
    ancetres: &[String],
    marqueur: bool,
) -> DecisionSuivi {
    let c = composants_cle(cible);
    if ancetres.iter().any(|a| est_prefixe(&c, &composants_cle(a))) {
        return DecisionSuivi::Ignorer(
            "cycle : la cible est un ancêtre du dossier en cours de parcours".to_string(),
        );
    }
    if marqueur {
        return DecisionSuivi::Suivre;
    }
    let r = composants_cle(racine);
    if est_prefixe(&r, &c) {
        return DecisionSuivi::Ignorer(
            "la cible est sous la racine : son contenu est déjà parcouru".to_string(),
        );
    }
    if est_prefixe(&c, &r) {
        return DecisionSuivi::Ignorer("la cible contient la racine".to_string());
    }
    if suivis.iter().any(|s| {
        let s = composants_cle(s);
        est_prefixe(&s, &c) || est_prefixe(&c, &s)
    }) {
        return DecisionSuivi::Ignorer("la cible chevauche un lien déjà suivi".to_string());
    }
    DecisionSuivi::Suivre
}

// ---------------------------------------------------------------------------
// Noyau pur : tampons de point d'analyse (REPARSE_DATA_BUFFER)
// ---------------------------------------------------------------------------

const TAG_SYMLINK: u32 = 0xA000_000C;
const TAG_POINT_DE_MONTAGE: u32 = 0xA000_0003;

fn u16_le(t: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*t.get(i)?, *t.get(i + 1)?]))
}

fn u32_le(t: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *t.get(i)?,
        *t.get(i + 1)?,
        *t.get(i + 2)?,
        *t.get(i + 3)?,
    ]))
}

/// Lit un nom UTF-16 (`offset` et `longueur` en octets, depuis `base`).
fn lire_nom(t: &[u8], base: usize, offset: u16, longueur: u16) -> Option<String> {
    if longueur & 1 != 0 {
        return None;
    }
    let debut = base.checked_add(usize::from(offset))?;
    let fin = debut.checked_add(usize::from(longueur))?;
    let octets = t.get(debut..fin)?;
    let unites: Vec<u16> = octets
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16(&unites).ok()
}

/// Analyse un tampon de point d'analyse (`REPARSE_DATA_BUFFER`) : lien
/// symbolique ou point de montage (jonction). Fonction pure ; `None` pour tout
/// autre point d'analyse ou un tampon invalide.
///
/// Le tampon ne dit pas si un lien symbolique vise un fichier ou un dossier :
/// la nature renvoyée est `SymboliqueFichier`, à corriger par l'appelant avec
/// l'attribut « dossier » du lien. La cible est le nom affiché s'il existe,
/// sinon le nom de substitution sans préfixe `\??\`.
pub fn analyser_reparse(tampon: &[u8]) -> Option<Lien> {
    let tag = u32_le(tampon, 0)?;
    let taille_donnees = usize::from(u16_le(tampon, 4)?);
    if tampon.len() < 8usize.checked_add(taille_donnees)? {
        return None;
    }
    let (base, nature) = match tag {
        TAG_SYMLINK => (20usize, NatureLien::SymboliqueFichier),
        TAG_POINT_DE_MONTAGE => (16usize, NatureLien::Jonction),
        _ => return None,
    };
    let sub = lire_nom(tampon, base, u16_le(tampon, 8)?, u16_le(tampon, 10)?)?;
    let affiche = lire_nom(tampon, base, u16_le(tampon, 12)?, u16_le(tampon, 14)?)?;
    let brut = if affiche.is_empty() {
        nettoyer_prefixe(&sub)
    } else {
        affiche
    };
    // Une cible de racine de lecteur garde son séparateur (`C:\`) ; sinon le
    // séparateur final d'une jonction est retiré.
    let cible = if brut.len() > 3 {
        brut.trim_end_matches('\\').to_string()
    } else {
        brut
    };
    if cible.is_empty() {
        return None;
    }
    Some(Lien { nature, cible })
}

/// Taille maximale d'un `REPARSE_DATA_BUFFER` (`MAXIMUM_REPARSE_DATA_BUFFER_SIZE`).
pub const TAILLE_MAX_REPARSE: usize = 16 * 1024;

/// Construit le tampon `REPARSE_DATA_BUFFER` d'une jonction vers `cible`
/// (fonction pure) : chemin absolu local, nom de substitution `\??\<cible>` et
/// nom affiché `<cible>`.
///
/// Refuse (`InvalidInput`) une cible dont le tampon dépasserait
/// [`TAILLE_MAX_REPARSE`] octets : les longueurs du tampon sont des `u16`, et
/// une troncature produirait un point d'analyse corrompu.
pub fn tampon_jonction(cible: &str) -> io::Result<Vec<u8>> {
    let affiche = nettoyer_prefixe(cible);
    let substitution = format!("\\??\\{affiche}");
    let sub: Vec<u16> = substitution.encode_utf16().collect();
    let aff: Vec<u16> = affiche.encode_utf16().collect();
    let sub_octets = sub.len() * 2;
    let aff_octets = aff.len() * 2;
    // PathBuffer : substitution, 0, affichage, 0.
    let chemin_octets = sub_octets + 2 + aff_octets + 2;
    // Quatre champs de 2 octets avant le PathBuffer.
    let donnees = 8 + chemin_octets;
    // En-tête de 8 octets (tag, longueur des données, réservé, champs de nom).
    let total = 8 + donnees;
    let trop_long = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "la cible de la jonction est trop longue : le point d'analyse ferait {total} \
                 octets (au plus {TAILLE_MAX_REPARSE})"
            ),
        )
    };
    if total > TAILLE_MAX_REPARSE {
        return Err(trop_long());
    }
    // Garde-fou : toutes les longueurs écrites ci-dessous tiennent dans un u16.
    let u16_de = |n: usize| u16::try_from(n).map_err(|_| trop_long());
    let mut t = Vec::with_capacity(total);
    t.extend_from_slice(&TAG_POINT_DE_MONTAGE.to_le_bytes());
    t.extend_from_slice(&u16_de(donnees)?.to_le_bytes());
    t.extend_from_slice(&0u16.to_le_bytes());
    t.extend_from_slice(&0u16.to_le_bytes());
    t.extend_from_slice(&u16_de(sub_octets)?.to_le_bytes());
    t.extend_from_slice(&u16_de(sub_octets + 2)?.to_le_bytes());
    t.extend_from_slice(&u16_de(aff_octets)?.to_le_bytes());
    for u in &sub {
        t.extend_from_slice(&u.to_le_bytes());
    }
    t.extend_from_slice(&[0, 0]);
    for u in &aff {
        t.extend_from_slice(&u.to_le_bytes());
    }
    t.extend_from_slice(&[0, 0]);
    Ok(t)
}

// ---------------------------------------------------------------------------
// Système de fichiers : lecture
// ---------------------------------------------------------------------------

/// Lit le lien (symbolique ou jonction) situé à `chemin`, sans suivre sa cible.
/// `Ok(None)` : l'élément n'est pas un lien (fichier, dossier, point d'analyse
/// d'un autre type comme un fichier « à la demande »).
pub fn lire_lien(chemin: &Path) -> io::Result<Option<Lien>> {
    #[cfg(windows)]
    {
        imp::lire_lien(chemin)
    }
    #[cfg(not(windows))]
    {
        let meta = std::fs::symlink_metadata(chemin)?;
        if !meta.file_type().is_symlink() {
            return Ok(None);
        }
        let cible = std::fs::read_link(chemin)?.to_string_lossy().into_owned();
        let nature = if std::fs::metadata(chemin).is_ok_and(|m| m.is_dir()) {
            NatureLien::SymboliqueDossier
        } else {
            NatureLien::SymboliqueFichier
        };
        Ok(Some(Lien { nature, cible }))
    }
}

/// Identité d'un élément (volume et index) et nombre de liens physiques.
/// `suivre` : si l'élément est un lien, lit l'identité de sa CIBLE.
pub fn lire_identite(chemin: &Path, suivre: bool) -> io::Result<(IdentiteFichier, u32)> {
    #[cfg(windows)]
    {
        imp::lire_identite(chemin, suivre)
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = if suivre {
            std::fs::metadata(chemin)?
        } else {
            std::fs::symlink_metadata(chemin)?
        };
        let nlink = u32::try_from(meta.nlink()).unwrap_or(u32::MAX);
        Ok((
            IdentiteFichier {
                volume: meta.dev(),
                index: u128::from(meta.ino()),
            },
            nlink,
        ))
    }
}

// ---------------------------------------------------------------------------
// Système de fichiers : création et suppression
// ---------------------------------------------------------------------------

/// Crée à `chemin` un lien de la nature donnée vers `cible` (texte stocké tel
/// quel, sauf sous Windows où les `/` deviennent `\`). Le dossier parent doit
/// exister. Une jonction exige une cible absolue
/// locale (jamais un chemin réseau).
pub fn creer_lien(cible: &str, chemin: &Path, nature: NatureLien) -> io::Result<()> {
    #[cfg(windows)]
    {
        imp::creer_lien(cible, chemin, nature)
    }
    #[cfg(not(windows))]
    {
        if nature == NatureLien::Jonction {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "les jonctions n'existent que sous Windows",
            ));
        }
        std::os::unix::fs::symlink(cible, chemin)
    }
}

/// Supprime LE LIEN `chemin` sans jamais toucher à sa cible. Refuse (erreur
/// `InvalidInput`) tout élément qui n'est pas un lien symbolique ou une
/// jonction.
pub fn supprimer_lien(chemin: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(chemin)?;
    if !meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "l'élément n'est pas un lien",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        // Un lien (ou une jonction) de dossier se supprime comme un dossier
        // vide : `remove_dir` ne suit pas le lien.
        if meta.file_type().is_symlink_dir() {
            return std::fs::remove_dir(chemin);
        }
    }
    std::fs::remove_file(chemin)
}

fn nom_temporaire(dst: &Path) -> PathBuf {
    let mut nom = dst.file_name().unwrap_or_default().to_os_string();
    nom.push(".syncrust.tmp");
    dst.with_file_name(nom)
}

/// Supprime un élément temporaire qui serait un lien, sans jamais le suivre.
fn nettoyer_temporaire(tmp: &Path) {
    if let Ok(m) = std::fs::symlink_metadata(tmp) {
        if m.file_type().is_symlink() {
            let _ = supprimer_lien(tmp);
        } else if m.is_file() {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

/// Recrée à `dst` le lien de `src` (`src` est le chemin de LECTURE, éventuellement
/// dans un instantané). `racines` = racines VIVANTES source et destination :
/// avec `corriger`, une cible absolue située sous la racine source est réécrite
/// sous la racine destination. Le dossier parent de `dst` a déjà été contrôlé
/// (aucun lien traversé).
///
/// Un lien déjà présent à `dst` est remplacé (le lien seul, jamais sa cible) ;
/// il est laissé intact s'il est déjà identique. Un élément RÉEL (fichier ou
/// dossier) à `dst` n'est jamais remplacé : erreur. Le nouveau lien est créé
/// sous `<nom>.syncrust.tmp` puis renommé. Renvoie la nature du lien créé.
pub fn copier_lien(
    src: &Path,
    dst: &Path,
    racines: (&Path, &Path),
    corriger: bool,
) -> Result<NatureLien, String> {
    let lien = lire_lien(src)
        .map_err(|e| format!("lecture du lien {} impossible : {e}", src.display()))?
        .ok_or_else(|| format!("{} n'est pas un lien", src.display()))?;
    let (rs, rd) = (
        racines.0.to_string_lossy().into_owned(),
        racines.1.to_string_lossy().into_owned(),
    );
    let mut cible = cible_attendue(&lien, &rs, &rd, corriger);
    // La racine peut avoir été donnée sous une autre forme que la cible (lien
    // résolu) : essai avec sa forme canonique.
    if corriger && cible == lien.cible {
        if let Ok(canon) = racines.0.canonicalize() {
            cible = cible_attendue(&lien, &canon.to_string_lossy(), &rd, true);
        }
    }
    if lien.nature == NatureLien::Jonction {
        let propre = nettoyer_prefixe(&cible);
        let b = propre.as_bytes();
        let local = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':';
        if !local {
            return Err(format!(
                "une jonction ne peut viser qu'un chemin local absolu (cible : {cible}) ; \
                 un chemin réseau ou relatif n'est pas possible"
            ));
        }
    }
    match lire_lien(dst) {
        Ok(Some(existant)) => {
            if classe_nature(existant.nature) == classe_nature(lien.nature)
                && forme_comparable(&existant.cible) == forme_comparable(&cible)
            {
                return Ok(lien.nature);
            }
        }
        Ok(None) => {
            if std::fs::symlink_metadata(dst).is_ok() {
                return Err(format!(
                    "{} existe déjà et n'est pas un lien : il n'est pas remplacé",
                    dst.display()
                ));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("lecture de {} impossible : {e}", dst.display())),
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("création de {} impossible : {e}", parent.display()))?;
    }
    let tmp = nom_temporaire(dst);
    nettoyer_temporaire(&tmp);
    if std::fs::symlink_metadata(&tmp).is_ok() {
        return Err(format!(
            "le temporaire {} existe et n'est pas un lien",
            tmp.display()
        ));
    }
    creer_lien(&cible, &tmp, lien.nature)
        .map_err(|e| format!("création du lien {} impossible : {e}", dst.display()))?;
    // Remplacement : le lien existant est retiré SEUL (jamais sa cible).
    if matches!(lire_lien(dst), Ok(Some(_))) {
        if let Err(e) = supprimer_lien(dst) {
            nettoyer_temporaire(&tmp);
            return Err(format!(
                "remplacement du lien {} impossible : {e}",
                dst.display()
            ));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, dst) {
        nettoyer_temporaire(&tmp);
        return Err(format!(
            "renommage du lien {} impossible : {e}",
            dst.display()
        ));
    }
    Ok(lien.nature)
}

// ---------------------------------------------------------------------------
// Liens physiques
// ---------------------------------------------------------------------------

/// Bilan de [`creer_liens_physiques`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResultatLiensPhysiques {
    /// Liens physiques créés (ou à créer, en simulation).
    pub crees: usize,
    pub erreurs: Vec<String>,
    pub avertissements: Vec<String>,
}

/// Tolérance (secondes) sur la date d'un fichier remplacé par un lien physique.
const TOLERANCE_LIEN_PHYSIQUE_S: u64 = 2;

fn dates_proches(a: std::time::SystemTime, b: std::time::SystemTime) -> bool {
    let ecart = match a.duration_since(b) {
        Ok(d) => d,
        Err(e) => e.duration(),
    };
    ecart.as_secs() <= TOLERANCE_LIEN_PHYSIQUE_S
}

/// Accroche d'exécution des liens physiques, appelée UNE fois après les
/// copies avec `Plan::groupes_liens_physiques` (chemins relatifs sous
/// `racine_dst`). Pour chaque membre sauf le premier (la référence) : créer
/// `<nom>.syncrust.tmp` par `fs::hard_link` vers la référence, créer la version
/// de l'ancien fichier selon `versions` si besoin, puis renommer.
///
/// Un membre déjà lié à la référence est laissé tel quel (deuxième passage
/// vide). Un membre dont la taille ou la date diffère de la référence n'est PAS
/// remplacé (sa copie a échoué ou a été évitée) : avertissement. En simulation,
/// rien n'est écrit.
pub fn creer_liens_physiques(
    groupes: &[Vec<String>],
    racine_dst: &Path,
    versions: &Versions,
    simulation: bool,
    journal: &mut Journal,
) -> ResultatLiensPhysiques {
    let mut r = ResultatLiensPhysiques::default();
    for groupe in groupes {
        let Some((reference, membres)) = groupe.split_first() else {
            continue;
        };
        let chemin_ref = crate::scan::joindre(racine_dst, reference);
        if let Err(m) = crate::executer::verifier_chemin_sans_lien(racine_dst, &chemin_ref) {
            r.erreurs
                .push(format!("lien physique {reference} refusé : {m}"));
            continue;
        }
        let meta_ref = match std::fs::symlink_metadata(&chemin_ref) {
            Ok(m) if m.is_file() => m,
            // Simulation : les copies ne sont pas faites, la référence n'existe
            // pas encore ; les liens qui seraient créés sont comptés.
            _ if simulation => {
                r.crees += membres.len();
                continue;
            }
            _ => {
                r.avertissements.push(format!(
                    "lien physique : la référence {reference} est absente de la destination, \
                     groupe ignoré"
                ));
                continue;
            }
        };
        let identite_ref = lire_identite(&chemin_ref, false).ok().map(|(i, _)| i);
        for membre in membres {
            let chemin = crate::scan::joindre(racine_dst, membre);
            if let Err(m) = crate::executer::verifier_chemin_sans_lien(racine_dst, &chemin) {
                r.erreurs
                    .push(format!("lien physique {membre} refusé : {m}"));
                continue;
            }
            let existant = std::fs::symlink_metadata(&chemin);
            if let Ok(m) = &existant {
                if !m.is_file() {
                    r.avertissements.push(format!(
                        "lien physique : {membre} n'est pas un fichier ordinaire, ignoré"
                    ));
                    continue;
                }
                let deja_lie = identite_ref.is_some_and(|i| {
                    lire_identite(&chemin, false)
                        .ok()
                        .is_some_and(|(autre, _)| autre == i)
                });
                if deja_lie {
                    continue;
                }
                let proche = match (m.modified(), meta_ref.modified()) {
                    (Ok(a), Ok(b)) => dates_proches(a, b),
                    _ => false,
                };
                if m.len() != meta_ref.len() || !proche {
                    r.avertissements.push(format!(
                        "lien physique : {membre} diffère de {reference} (taille ou date), \
                         il n'est pas remplacé"
                    ));
                    continue;
                }
            }
            if simulation {
                r.crees += 1;
                continue;
            }
            match lier(&chemin, &chemin_ref, membre, existant.is_ok(), versions) {
                Ok(detail) => {
                    r.crees += 1;
                    if let Some(d) = detail {
                        journal.detail(&d);
                    }
                    journal.info(&format!("lien physique créé : {membre} -> {reference}"));
                }
                Err(m) => r
                    .erreurs
                    .push(format!("lien physique {membre} impossible : {m}")),
            }
        }
    }
    r
}

/// Crée le lien physique `chemin` vers `reference` en passant par un
/// temporaire ; l'éventuel fichier remplacé est mis en version avant le
/// renommage et remis en place si le renommage échoue.
fn lier(
    chemin: &Path,
    reference: &Path,
    relatif: &str,
    remplace: bool,
    versions: &Versions,
) -> Result<Option<String>, String> {
    let tmp = nom_temporaire(chemin);
    nettoyer_temporaire(&tmp);
    if std::fs::symlink_metadata(&tmp).is_ok() {
        return Err(format!("le temporaire {} existe déjà", tmp.display()));
    }
    if let Some(parent) = chemin.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::hard_link(reference, &tmp).map_err(|e| format!("création du lien : {e}"))?;
    let mut version = None;
    let mut detail = None;
    if remplace && crate::versions::doit_versionner(versions, versions.droite, true, relatif) {
        // Le chemin de la racine est le parent « virtuel » : on remonte du
        // nombre de composants du chemin relatif.
        let racine = racine_depuis(chemin, relatif);
        match crate::versions::creer_version_avec_detail(
            &racine,
            relatif,
            versions,
            crate::versions::maintenant_local(),
        ) {
            Ok((v, d)) => {
                version = Some(v);
                detail = d;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("mise en version impossible : {e}"));
            }
        }
    }
    if let Err(e) = std::fs::rename(&tmp, chemin) {
        let _ = std::fs::remove_file(&tmp);
        if let Some(v) = &version {
            if let Err(e2) = std::fs::rename(v, chemin) {
                return Err(format!(
                    "{e} ; remise en place impossible, l'ancien contenu reste dans {} ({e2})",
                    v.display()
                ));
            }
        }
        return Err(format!("renommage : {e}"));
    }
    Ok(detail)
}

/// Racine d'un chemin dont on connaît la partie relative.
fn racine_depuis(chemin: &Path, relatif: &str) -> PathBuf {
    let mut r = chemin.to_path_buf();
    for _ in relatif.split('/').filter(|m| !m.is_empty()) {
        r.pop();
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lien(nature: NatureLien, cible: &str) -> Lien {
        Lien {
            nature,
            cible: cible.to_string(),
        }
    }

    #[test]
    fn nettoyer_les_prefixes_nt() {
        assert_eq!(nettoyer_prefixe("\\??\\C:\\a"), "C:\\a");
        assert_eq!(nettoyer_prefixe("\\\\?\\C:\\a"), "C:\\a");
        assert_eq!(nettoyer_prefixe("\\??\\UNC\\h\\s\\x"), "\\\\h\\s\\x");
        assert_eq!(
            nettoyer_prefixe("\\??\\Volume{abc}\\"),
            "\\??\\Volume{abc}\\"
        );
        assert_eq!(nettoyer_prefixe("/tmp/a"), "/tmp/a");
    }

    #[test]
    fn corriger_cible_windows() {
        assert_eq!(
            corriger_cible("C:\\Data\\src\\a\\b", "C:\\Data\\src", "D:\\Back\\dst"),
            Some("D:\\Back\\dst\\a\\b".to_string())
        );
        // Casse ignorée pour la comparaison, conservée dans le reste.
        assert_eq!(
            corriger_cible("c:\\data\\SRC\\Sous\\F.txt", "C:\\Data\\src\\", "D:\\X\\"),
            Some("D:\\X\\Sous\\F.txt".to_string())
        );
        // La racine elle-même.
        assert_eq!(
            corriger_cible("C:\\Data\\src", "C:\\Data\\src", "D:\\Back"),
            Some("D:\\Back".to_string())
        );
        // Préfixe NT de jonction.
        assert_eq!(
            corriger_cible("\\??\\C:\\Data\\src\\a", "C:\\Data\\src", "D:\\Back"),
            Some("D:\\Back\\a".to_string())
        );
        // Racine de lecteur comme destination.
        assert_eq!(
            corriger_cible("C:\\s\\a", "C:\\s", "E:\\"),
            Some("E:\\a".to_string())
        );
    }

    #[test]
    fn corriger_cible_ne_touche_pas_au_reste() {
        // Relative : aucune correction.
        assert_eq!(corriger_cible("..\\a", "C:\\Data", "D:\\B"), None);
        assert_eq!(corriger_cible("a/b", "/mnt/g", "/mnt/d"), None);
        // Hors de la base (même préfixe textuel, autre dossier).
        assert_eq!(corriger_cible("C:\\Data2\\a", "C:\\Data", "D:\\B"), None);
        assert_eq!(corriger_cible("C:\\Autre\\a", "C:\\Data", "D:\\B"), None);
        assert_eq!(corriger_cible("/mnt/g2/a", "/mnt/g", "/mnt/d"), None);
        // Racine vide : jamais de correction.
        assert_eq!(corriger_cible("/a", "", "/d"), None);
    }

    #[test]
    fn corriger_cible_unix() {
        assert_eq!(
            corriger_cible("/mnt/g/a/b", "/mnt/g", "/mnt/d/"),
            Some("/mnt/d/a/b".to_string())
        );
        // La casse compte pour un chemin Unix.
        assert_eq!(corriger_cible("/mnt/G/a", "/mnt/g", "/mnt/d"), None);
    }

    #[test]
    fn equivalence_et_empreinte() {
        let g = lien(NatureLien::SymboliqueDossier, "/mnt/g/a");
        let d = lien(NatureLien::SymboliqueDossier, "/mnt/d/a");
        assert!(liens_equivalents(&g, &d, "/mnt/g", "/mnt/d", true));
        assert!(!liens_equivalents(&g, &d, "/mnt/g", "/mnt/d", false));
        let relatif = lien(NatureLien::SymboliqueFichier, "../x");
        assert!(liens_equivalents(
            &relatif,
            &relatif.clone(),
            "/g",
            "/d",
            true
        ));
        // Séparateur final ignoré.
        let j1 = lien(NatureLien::Jonction, "C:\\a\\b\\");
        let j2 = lien(NatureLien::Jonction, "C:\\A\\B");
        assert!(liens_equivalents(&j1, &j2, "C:\\g", "C:\\d", true));
        assert_eq!(empreinte_lien(&j1), empreinte_lien(&j2));
        assert_ne!(
            empreinte_lien(&lien(NatureLien::SymboliqueFichier, "x")),
            empreinte_lien(&lien(NatureLien::SymboliqueFichier, "y"))
        );
        // Jonction et lien symbolique ne sont jamais équivalents.
        assert!(!liens_equivalents(
            &lien(NatureLien::Jonction, "C:\\a"),
            &lien(NatureLien::SymboliqueDossier, "C:\\a"),
            "C:\\g",
            "C:\\d",
            true
        ));
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn decider_suivi_cas_simples() {
        let suivre = DecisionSuivi::Suivre;
        // Cible externe, rien de suivi : on suit.
        assert_eq!(
            decider_suivi("/ext/a", "/racine", &[], &s(&["/racine"]), false),
            suivre
        );
        // Cible sous la racine : ignorée sans marqueur.
        assert!(matches!(
            decider_suivi("/racine/sous", "/racine", &[], &s(&["/racine"]), false),
            DecisionSuivi::Ignorer(_)
        ));
        // ... suivie avec le marqueur (double scan voulu).
        assert_eq!(
            decider_suivi("/racine/sous", "/racine", &[], &s(&["/racine"]), true),
            suivre
        );
        // Cible qui contient la racine : ignorée.
        assert!(matches!(
            decider_suivi("/", "/racine", &[], &[], false),
            DecisionSuivi::Ignorer(_)
        ));
    }

    #[test]
    fn decider_suivi_jamais_un_cycle() {
        // Cible = ancêtre du dossier courant : cycle, MÊME avec le marqueur.
        for marqueur in [false, true] {
            assert!(
                matches!(
                    decider_suivi(
                        "/racine/a",
                        "/racine",
                        &[],
                        &s(&["/racine", "/racine/a/b"]),
                        marqueur
                    ),
                    DecisionSuivi::Ignorer(_)
                ),
                "marqueur = {marqueur}"
            );
        }
        // La cible égale au dossier courant est un cycle aussi.
        assert!(matches!(
            decider_suivi("/ext/x", "/racine", &[], &s(&["/ext/x"]), true),
            DecisionSuivi::Ignorer(_)
        ));
        // Cycle à travers un lien déjà franchi (ancêtre = dossier du franchissement).
        assert!(matches!(
            decider_suivi(
                "/racine/x",
                "/racine",
                &s(&["/ext"]),
                &s(&["/racine", "/racine/x", "/ext/y"]),
                true
            ),
            DecisionSuivi::Ignorer(_)
        ));
    }

    #[test]
    fn decider_suivi_chevauchement() {
        let suivis = s(&["/ext/a"]);
        let anc = s(&["/racine"]);
        // Même cible, ou contenu ou contenant d'une cible déjà suivie.
        for cible in ["/ext/a", "/ext/a/sous", "/ext"] {
            assert!(
                matches!(
                    decider_suivi(cible, "/racine", &suivis, &anc, false),
                    DecisionSuivi::Ignorer(_)
                ),
                "{cible}"
            );
            // Le marqueur autorise le double scan.
            assert_eq!(
                decider_suivi(cible, "/racine", &suivis, &anc, true),
                DecisionSuivi::Suivre,
                "{cible}"
            );
        }
        assert_eq!(
            decider_suivi("/ext/b", "/racine", &suivis, &anc, false),
            DecisionSuivi::Suivre
        );
    }

    #[test]
    fn decider_suivi_windows_insensible_a_la_casse() {
        assert!(matches!(
            decider_suivi("C:\\DATA\\Sous", "c:\\data", &[], &s(&["c:\\data"]), false),
            DecisionSuivi::Ignorer(_)
        ));
        assert!(matches!(
            decider_suivi("\\\\?\\C:\\Data", "C:\\Data\\x", &[], &[], false),
            DecisionSuivi::Ignorer(_)
        ));
        assert_eq!(
            decider_suivi("D:\\Ext", "C:\\Data", &[], &s(&["C:\\Data"]), false),
            DecisionSuivi::Suivre
        );
    }

    /// Construit un tampon de lien symbolique (même format que le système).
    fn tampon_symlink(sub: &str, affiche: &str, flags: u32) -> Vec<u8> {
        let s16: Vec<u16> = sub.encode_utf16().collect();
        let a16: Vec<u16> = affiche.encode_utf16().collect();
        let donnees = 12 + (s16.len() + a16.len()) * 2;
        let mut t = Vec::new();
        t.extend_from_slice(&TAG_SYMLINK.to_le_bytes());
        t.extend_from_slice(&(donnees as u16).to_le_bytes());
        t.extend_from_slice(&0u16.to_le_bytes());
        t.extend_from_slice(&0u16.to_le_bytes());
        t.extend_from_slice(&((s16.len() * 2) as u16).to_le_bytes());
        t.extend_from_slice(&((s16.len() * 2) as u16).to_le_bytes());
        t.extend_from_slice(&((a16.len() * 2) as u16).to_le_bytes());
        t.extend_from_slice(&flags.to_le_bytes());
        for u in s16.iter().chain(&a16) {
            t.extend_from_slice(&u.to_le_bytes());
        }
        t
    }

    #[test]
    fn jonction_aller_retour() {
        let t = tampon_jonction("C:\\Dossier\\Cible").unwrap();
        // En-tête : étiquette de point de montage, longueur cohérente.
        assert_eq!(&t[0..4], &TAG_POINT_DE_MONTAGE.to_le_bytes());
        assert_eq!(usize::from(u16_le(&t, 4).unwrap()) + 8, t.len());
        assert_eq!(
            analyser_reparse(&t),
            Some(lien(NatureLien::Jonction, "C:\\Dossier\\Cible"))
        );
        // Préfixe NT accepté en entrée, retiré en sortie.
        assert_eq!(
            analyser_reparse(&tampon_jonction("\\??\\D:\\x").unwrap()).map(|l| l.cible),
            Some("D:\\x".to_string())
        );
    }

    #[test]
    fn tampon_jonction_refuse_une_cible_trop_longue() {
        // Limite exacte : 16 384 octets au plus, pas un de plus.
        // total = 8 + 8 + (2*(4+n) + 2) + (2*n + 2) = 4n + 28 pour n unités de cible.
        let cible = |n: usize| format!("C:\\{}", "a".repeat(n - 3));
        let n_max = (TAILLE_MAX_REPARSE - 28) / 4;
        let t = tampon_jonction(&cible(n_max)).unwrap();
        assert!(t.len() <= TAILLE_MAX_REPARSE);
        let e = tampon_jonction(&cible(n_max + 1)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(e.to_string().contains("trop longue"), "{e}");
        // Très au-delà de u16 : erreur, jamais de troncature ni de panique.
        assert!(tampon_jonction(&cible(100_000)).is_err());
    }

    #[test]
    fn analyser_symlink_absolu_et_relatif() {
        let t = tampon_symlink("\\??\\C:\\a\\b", "C:\\a\\b", 0);
        assert_eq!(
            analyser_reparse(&t),
            Some(lien(NatureLien::SymboliqueFichier, "C:\\a\\b"))
        );
        // Nom affiché vide : on retombe sur le nom de substitution sans préfixe.
        let t = tampon_symlink("\\??\\C:\\a\\b", "", 0);
        assert_eq!(
            analyser_reparse(&t).map(|l| l.cible),
            Some("C:\\a\\b".to_string())
        );
        // Lien relatif.
        let t = tampon_symlink("..\\x\\y.txt", "..\\x\\y.txt", 1);
        assert_eq!(
            analyser_reparse(&t).map(|l| l.cible),
            Some("..\\x\\y.txt".to_string())
        );
    }

    #[test]
    fn analyser_reparse_refuse_le_reste() {
        assert!(analyser_reparse(&[]).is_none());
        assert!(analyser_reparse(&[0; 7]).is_none());
        // Autre étiquette (ex. fichier « à la demande »).
        let mut t = tampon_jonction("C:\\a").unwrap();
        t[0..4].copy_from_slice(&0x9000_001Au32.to_le_bytes());
        assert!(analyser_reparse(&t).is_none());
        // Tampon tronqué : jamais de panique.
        let t = tampon_jonction("C:\\a\\b\\c").unwrap();
        for n in 0..t.len() {
            let _ = analyser_reparse(&t[..n]);
        }
        // Décalages hors tampon.
        let mut t = tampon_jonction("C:\\a").unwrap();
        t[8..10].copy_from_slice(&0xFFF0u16.to_le_bytes());
        assert!(analyser_reparse(&t).is_none());
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::fs;
        use std::os::unix::fs::symlink;

        #[test]
        fn supprimer_lien_supprime_le_lien_seul() {
            let d = tempfile::tempdir().unwrap();
            let cible = d.path().join("cible");
            fs::create_dir(&cible).unwrap();
            fs::write(cible.join("f.txt"), b"x").unwrap();
            let lien = d.path().join("lien");
            symlink(&cible, &lien).unwrap();
            supprimer_lien(&lien).unwrap();
            assert!(fs::symlink_metadata(&lien).is_err());
            assert!(cible.join("f.txt").exists());
            let lf = d.path().join("lf");
            symlink(cible.join("f.txt"), &lf).unwrap();
            supprimer_lien(&lf).unwrap();
            assert!(cible.join("f.txt").exists());
        }

        #[test]
        fn supprimer_lien_refuse_un_element_ordinaire() {
            let d = tempfile::tempdir().unwrap();
            let f = d.path().join("f.txt");
            fs::write(&f, b"x").unwrap();
            let e = supprimer_lien(&f).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
            assert!(f.exists());
            let sous = d.path().join("sous");
            fs::create_dir(&sous).unwrap();
            assert!(supprimer_lien(&sous).is_err());
            assert!(sous.exists());
            assert!(supprimer_lien(&d.path().join("absent")).is_err());
        }

        #[test]
        fn lire_lien_nature_et_cible() {
            let d = tempfile::tempdir().unwrap();
            fs::create_dir(d.path().join("dos")).unwrap();
            fs::write(d.path().join("f"), b"x").unwrap();
            symlink("dos", d.path().join("ld")).unwrap();
            symlink("f", d.path().join("lf")).unwrap();
            symlink("absent", d.path().join("pendant")).unwrap();
            let ld = lire_lien(&d.path().join("ld")).unwrap().unwrap();
            assert_eq!(
                (ld.nature, ld.cible.as_str()),
                (NatureLien::SymboliqueDossier, "dos")
            );
            let lf = lire_lien(&d.path().join("lf")).unwrap().unwrap();
            assert_eq!(lf.nature, NatureLien::SymboliqueFichier);
            let lp = lire_lien(&d.path().join("pendant")).unwrap().unwrap();
            assert_eq!(lp.nature, NatureLien::SymboliqueFichier);
            assert!(lire_lien(&d.path().join("f")).unwrap().is_none());
            assert!(lire_lien(&d.path().join("absent")).is_err());
        }

        #[test]
        fn copier_lien_relatif_a_l_identique() {
            let d = tempfile::tempdir().unwrap();
            let (g, dst) = (d.path().join("g"), d.path().join("d"));
            fs::create_dir_all(&g).unwrap();
            fs::create_dir_all(&dst).unwrap();
            symlink("../x/y.txt", g.join("l")).unwrap();
            let n = copier_lien(&g.join("l"), &dst.join("l"), (&g, &dst), true).unwrap();
            assert_eq!(n, NatureLien::SymboliqueFichier);
            assert_eq!(
                fs::read_link(dst.join("l")).unwrap().to_str(),
                Some("../x/y.txt")
            );
            // Idempotent : un lien déjà identique n'est pas touché.
            copier_lien(&g.join("l"), &dst.join("l"), (&g, &dst), true).unwrap();
            assert!(!dst.join("l.syncrust.tmp").exists());
        }

        #[test]
        fn copier_lien_corrige_la_cible_absolue_sous_la_base() {
            let d = tempfile::tempdir().unwrap();
            let (g, dst) = (d.path().join("g"), d.path().join("d"));
            fs::create_dir_all(g.join("sous")).unwrap();
            fs::create_dir_all(&dst).unwrap();
            // Sous la base : réécrite. Hors base : inchangée.
            symlink(g.join("sous"), g.join("interne")).unwrap();
            symlink("/usr/lib", g.join("externe")).unwrap();
            copier_lien(&g.join("interne"), &dst.join("interne"), (&g, &dst), true).unwrap();
            copier_lien(&g.join("externe"), &dst.join("externe"), (&g, &dst), true).unwrap();
            assert_eq!(
                fs::read_link(dst.join("interne")).unwrap(),
                dst.join("sous")
            );
            assert_eq!(
                fs::read_link(dst.join("externe")).unwrap().to_str(),
                Some("/usr/lib")
            );
            // Sans correction : copié tel quel.
            copier_lien(&g.join("interne"), &dst.join("brut"), (&g, &dst), false).unwrap();
            assert_eq!(fs::read_link(dst.join("brut")).unwrap(), g.join("sous"));
        }

        #[test]
        fn copier_lien_remplace_un_lien_sans_toucher_a_sa_cible() {
            let d = tempfile::tempdir().unwrap();
            let (g, dst) = (d.path().join("g"), d.path().join("d"));
            fs::create_dir_all(&g).unwrap();
            fs::create_dir_all(dst.join("precieux")).unwrap();
            fs::write(dst.join("precieux/f.txt"), b"garder").unwrap();
            symlink("nouvelle", g.join("l")).unwrap();
            symlink(dst.join("precieux"), dst.join("l")).unwrap();
            copier_lien(&g.join("l"), &dst.join("l"), (&g, &dst), true).unwrap();
            assert_eq!(
                fs::read_link(dst.join("l")).unwrap().to_str(),
                Some("nouvelle")
            );
            assert_eq!(fs::read(dst.join("precieux/f.txt")).unwrap(), b"garder");
            assert!(!dst.join("l.syncrust.tmp").exists());
        }

        #[test]
        fn copier_lien_ne_remplace_jamais_un_element_reel() {
            let d = tempfile::tempdir().unwrap();
            let (g, dst) = (d.path().join("g"), d.path().join("d"));
            fs::create_dir_all(&g).unwrap();
            fs::create_dir_all(dst.join("dos")).unwrap();
            fs::write(dst.join("f"), b"reel").unwrap();
            symlink("x", g.join("dos")).unwrap();
            symlink("x", g.join("f")).unwrap();
            assert!(copier_lien(&g.join("dos"), &dst.join("dos"), (&g, &dst), true).is_err());
            assert!(copier_lien(&g.join("f"), &dst.join("f"), (&g, &dst), true).is_err());
            assert!(dst.join("dos").is_dir());
            assert_eq!(fs::read(dst.join("f")).unwrap(), b"reel");
        }

        #[test]
        fn copier_lien_refuse_une_source_qui_n_est_pas_un_lien() {
            let d = tempfile::tempdir().unwrap();
            fs::write(d.path().join("f"), b"x").unwrap();
            let r = copier_lien(
                &d.path().join("f"),
                &d.path().join("l"),
                (d.path(), d.path()),
                true,
            );
            assert!(r.is_err());
            assert!(fs::symlink_metadata(d.path().join("l")).is_err());
        }

        #[test]
        fn identite_et_liens_physiques() {
            let d = tempfile::tempdir().unwrap();
            fs::write(d.path().join("a"), b"x").unwrap();
            fs::hard_link(d.path().join("a"), d.path().join("b")).unwrap();
            fs::write(d.path().join("c"), b"x").unwrap();
            let (ia, na) = lire_identite(&d.path().join("a"), false).unwrap();
            let (ib, nb) = lire_identite(&d.path().join("b"), false).unwrap();
            let (ic, nc) = lire_identite(&d.path().join("c"), false).unwrap();
            assert_eq!((ia, na), (ib, 2));
            assert_ne!(ia, ic);
            assert_eq!((nb, nc), (2, 1));
        }

        fn banc_physique() -> (tempfile::TempDir, std::path::PathBuf) {
            let d = tempfile::tempdir().unwrap();
            let dst = d.path().join("d");
            fs::create_dir_all(&dst).unwrap();
            for n in ["a", "b", "c"] {
                fs::write(dst.join(n), b"contenu").unwrap();
            }
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
            for n in ["a", "b", "c"] {
                fs::OpenOptions::new()
                    .write(true)
                    .open(dst.join(n))
                    .unwrap()
                    .set_modified(t)
                    .unwrap();
            }
            (d, dst)
        }

        #[test]
        fn creer_liens_physiques_remplace_les_copies_et_est_idempotent() {
            let (_d, dst) = banc_physique();
            let mut j = Journal::new();
            let groupes = vec![vec!["a".to_string(), "b".to_string(), "c".to_string()]];
            let r = creer_liens_physiques(&groupes, &dst, &Versions::default(), false, &mut j);
            assert_eq!(r.crees, 2, "{r:?}");
            assert!(r.erreurs.is_empty() && r.avertissements.is_empty(), "{r:?}");
            let (ia, na) = lire_identite(&dst.join("a"), false).unwrap();
            assert_eq!(na, 3);
            assert_eq!(lire_identite(&dst.join("c"), false).unwrap().0, ia);
            assert!(j.contenu().contains("lien physique créé"));
            assert!(!dst.join("b.syncrust.tmp").exists());
            // Deuxième passage : plus rien à créer.
            let r = creer_liens_physiques(&groupes, &dst, &Versions::default(), false, &mut j);
            assert_eq!(r, ResultatLiensPhysiques::default());
        }

        #[test]
        fn creer_liens_physiques_simulation_n_ecrit_rien() {
            let (_d, dst) = banc_physique();
            let groupes = vec![vec!["a".to_string(), "b".to_string()]];
            let r = creer_liens_physiques(
                &groupes,
                &dst,
                &Versions::default(),
                true,
                &mut Journal::new(),
            );
            assert_eq!(r.crees, 1);
            assert_eq!(lire_identite(&dst.join("b"), false).unwrap().1, 1);
        }

        #[test]
        fn creer_liens_physiques_ne_remplace_pas_un_fichier_different() {
            let (_d, dst) = banc_physique();
            fs::write(dst.join("b"), b"autre contenu plus long").unwrap();
            let groupes = vec![vec!["a".to_string(), "b".to_string()]];
            let r = creer_liens_physiques(
                &groupes,
                &dst,
                &Versions::default(),
                false,
                &mut Journal::new(),
            );
            assert_eq!(r.crees, 0);
            assert_eq!(r.avertissements.len(), 1, "{r:?}");
            assert_eq!(fs::read(dst.join("b")).unwrap(), b"autre contenu plus long");
        }

        #[test]
        fn creer_liens_physiques_cree_un_membre_absent_et_signale_une_reference_absente() {
            let (_d, dst) = banc_physique();
            let r = creer_liens_physiques(
                &[vec!["a".to_string(), "nouveau".to_string()]],
                &dst,
                &Versions::default(),
                false,
                &mut Journal::new(),
            );
            assert_eq!(r.crees, 1);
            assert_eq!(fs::read(dst.join("nouveau")).unwrap(), b"contenu");
            let r = creer_liens_physiques(
                &[vec!["absente".to_string(), "b".to_string()]],
                &dst,
                &Versions::default(),
                false,
                &mut Journal::new(),
            );
            assert_eq!((r.crees, r.avertissements.len()), (0, 1));
        }

        #[test]
        fn creer_liens_physiques_ne_traverse_pas_un_lien() {
            let (d, dst) = banc_physique();
            let hors = d.path().join("hors");
            fs::create_dir_all(&hors).unwrap();
            fs::write(hors.join("x"), b"contenu").unwrap();
            symlink(&hors, dst.join("sl")).unwrap();
            let r = creer_liens_physiques(
                &[vec!["a".to_string(), "sl/x".to_string()]],
                &dst,
                &Versions::default(),
                false,
                &mut Journal::new(),
            );
            assert_eq!(r.crees, 0);
            assert_eq!(r.erreurs.len(), 1, "{r:?}");
            assert_eq!(lire_identite(&hors.join("x"), false).unwrap().1, 1);
        }
    }
}
