//! Emplacements distants (v0.4) : FTP, FTPS et SFTP.
//!
//! Le cœur ne contient aucun client réseau : les protocoles vivent dans le
//! crate `syncrust-distant`, branché par injection (trait [`FabriqueDistant`],
//! champ `OptionsLancement::distant`). Ce module définit ce que le moteur et
//! les clients partagent :
//!
//! - l'analyse des URL des champs `gauche` et `droite` ([`analyser_url`]) ;
//! - la racine d'un côté du profil ([`Racine`]) ;
//! - le confinement des URL (serveur MCP, [`PrefixeDistant`]) ;
//! - le contexte et la fabrique des emplacements distants ;
//! - l'emplacement en mémoire des tests ([`memoire`]) et le fichier des hôtes
//!   connus ([`hotes_connus`]).
//!
//! Voir `docs/PLAN_v0.4.md` §1, §3 et §8.

pub mod dates;
pub mod executer;
pub mod hotes_connus;
pub mod local;
pub mod memoire;
pub mod reprise;
pub mod scan;

use crate::emplacement::Emplacement;
use crate::erreur::{Erreur, Result};
use crate::journal::Journal;
use crate::plan::ComparateurContenu;
use crate::profil::OptionsDistant;
use crate::secrets::Coffre;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Protocole d'un emplacement distant (convention de FileZilla, décision P2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocole {
    /// `ftp://` : FTP en clair.
    Ftp,
    /// `ftpes://` : FTP avec TLS explicite (`AUTH TLS`).
    FtpsExplicite,
    /// `ftps://` : FTP avec TLS implicite.
    FtpsImplicite,
    /// `sftp://` : SSH.
    Sftp,
}

impl Protocole {
    /// Préfixe de l'URL, sans `://`.
    pub fn schema(self) -> &'static str {
        match self {
            Protocole::Ftp => "ftp",
            Protocole::FtpsExplicite => "ftpes",
            Protocole::FtpsImplicite => "ftps",
            Protocole::Sftp => "sftp",
        }
    }

    /// Port par défaut : 21 (`ftp`, `ftpes`), 990 (`ftps`), 22 (`sftp`).
    pub fn port_defaut(self) -> u16 {
        match self {
            Protocole::Ftp | Protocole::FtpsExplicite => 21,
            Protocole::FtpsImplicite => 990,
            Protocole::Sftp => 22,
        }
    }

    /// Protocole de la famille FTP (en clair ou chiffré).
    pub fn est_ftp(self) -> bool {
        !matches!(self, Protocole::Sftp)
    }

    /// Protocole chiffré par TLS (`ftpes`, `ftps`).
    pub fn est_tls(self) -> bool {
        matches!(self, Protocole::FtpsExplicite | Protocole::FtpsImplicite)
    }

    fn depuis_schema(schema: &str) -> Option<Protocole> {
        match schema.to_ascii_lowercase().as_str() {
            "ftp" => Some(Protocole::Ftp),
            "ftpes" => Some(Protocole::FtpsExplicite),
            "ftps" => Some(Protocole::FtpsImplicite),
            "sftp" => Some(Protocole::Sftp),
            _ => None,
        }
    }
}

/// Emplacement distant désigné par une URL `protocole://hote[:port]/chemin`.
/// Ne contient jamais d'identifiant (refusé par [`analyser_url`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CibleDistante {
    pub protocole: Protocole,
    /// Nom d'hôte en minuscules, adresse IPv4, ou adresse IPv6 SANS crochets.
    pub hote: String,
    pub port: u16,
    /// Chemin décodé, séparateur `/`, sans barre finale : `/` ou `/a/b`
    /// (absolu), `~` ou `~/a/b` (relatif au dossier de connexion).
    pub chemin: String,
}

impl CibleDistante {
    /// Hôte tel qu'il s'écrit dans une URL (`[::1]` pour une adresse IPv6).
    pub fn hote_url(&self) -> String {
        if self.hote.contains(':') {
            format!("[{}]", self.hote)
        } else {
            self.hote.clone()
        }
    }

    /// Description lisible, pour le journal : `sftp://hote:22/chemin`. Le port
    /// est toujours écrit ; jamais d'identifiant (aucun n'est possible).
    pub fn description(&self) -> String {
        let chemin = if self.chemin.starts_with('~') {
            format!("/{}", self.chemin)
        } else {
            self.chemin.clone()
        };
        format!(
            "{}://{}:{}{}",
            self.protocole.schema(),
            self.hote_url(),
            self.port,
            chemin
        )
    }

    /// Clé de l'hôte dans `hotes_connus` : `[hote]:port`.
    pub fn cle_hote(&self) -> String {
        format!("[{}]:{}", self.hote, self.port)
    }

    /// Chemin distant complet de l'élément `relatif` (séparateur `/`) situé
    /// sous la racine de la cible. `relatif` vide : la racine elle-même.
    pub fn chemin_de(&self, relatif: &str) -> String {
        let relatif = relatif.trim_matches('/');
        if relatif.is_empty() {
            self.chemin.clone()
        } else if self.chemin == "/" {
            format!("/{relatif}")
        } else {
            format!("{}/{relatif}", self.chemin)
        }
    }

    /// Composants du chemin, base (`/` ou `~`) en tête.
    fn composants(&self) -> Vec<&str> {
        let (base, reste) = match self.chemin.strip_prefix('~') {
            Some(r) => ("~", r),
            None => ("/", self.chemin.as_str()),
        };
        std::iter::once(base)
            .chain(reste.split('/').filter(|c| !c.is_empty()))
            .collect()
    }

    /// Même serveur (hôte et port ; le protocole n'entre pas en compte : `ftp`
    /// et `ftpes` sur le même port désignent les mêmes fichiers) et chemins
    /// identiques ou imbriqués. Un chemin relatif au dossier de connexion (`~`)
    /// et un chemin absolu ne sont pas comparables : ils sont considérés comme
    /// se recouvrant (prudence : deux côtés sur le même dossier détruiraient
    /// des données).
    pub fn recouvre(&self, autre: &CibleDistante) -> bool {
        if hote_canonique(&self.hote) != hote_canonique(&autre.hote) || self.port != autre.port {
            return false;
        }
        let (a, b) = (self.composants(), autre.composants());
        if a[0] != b[0] {
            return true;
        }
        let n = a.len().min(b.len());
        a[..n] == b[..n]
    }
}

/// Hôte comparé par [`CibleDistante::recouvre`] : les alias de bouclage
/// (`localhost`, `127.0.0.0/8`, `::1`, `::ffff:127.x.x.x`) désignent la même
/// machine.
fn hote_canonique(hote: &str) -> &str {
    let h = hote.trim_end_matches('.');
    let v4 = h.strip_prefix("::ffff:").unwrap_or(h);
    let bouclage = h.eq_ignore_ascii_case("localhost")
        || h == "::1"
        || h.parse::<std::net::Ipv6Addr>()
            .is_ok_and(|a| a.is_loopback())
        || v4
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback());
    if bouclage {
        "localhost"
    } else {
        hote
    }
}

/// Erreur d'analyse d'URL. Le message ne recopie jamais la partie hôte de
/// l'URL (elle pourrait contenir un mot de passe mal placé).
fn refus_url(message: &str) -> Erreur {
    Erreur::Profil(format!("URL invalide : {message}"))
}

/// Analyse le champ `gauche` ou `droite` d'un profil (variables déjà
/// développées).
///
/// - `Ok(None)` : pas une URL, c'est un chemin local ou UNC (comportement
///   v0.3). Un préfixe d'une seule lettre (`C://dossier`) est un lecteur
///   Windows, pas un protocole.
/// - `Ok(Some(cible))` : `ftp://`, `ftpes://`, `ftps://` ou `sftp://` (casse
///   indifférente), port par défaut selon le protocole, chemin décodé (`%20`).
/// - `Err` : protocole inconnu (`http://`, `smb://`…), identifiants dans l'URL
///   (`user@`, `user:mdp@` ; le mot de passe n'est jamais recopié), `.` ou
///   `..`, `?`, `#`, `\`, caractère de contrôle, port 0 ou supérieur à 65 535,
///   hôte vide ou invalide, encodage `%` invalide.
pub fn analyser_url(texte: &str) -> Result<Option<CibleDistante>> {
    let Some(pos) = texte.find("://") else {
        return Ok(None);
    };
    let schema = &texte[..pos];
    let est_schema = schema.len() >= 2
        && schema.starts_with(|c: char| c.is_ascii_alphabetic())
        && schema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !est_schema {
        return Ok(None);
    }
    let protocole = Protocole::depuis_schema(schema).ok_or_else(|| {
        Erreur::Profil(format!(
            "protocole non pris en charge : « {schema}:// » (protocoles acceptés : ftp://, \
             ftpes://, ftps://, sftp://)"
        ))
    })?;
    let reste = &texte[pos + 3..];
    // Un « @ » n'est jamais permis en clair : il sépare des identifiants (même
    // un mot de passe contenant « / » le ferait apparaître dans le chemin).
    if reste.contains('@') {
        return Err(refus_url(
            "identifiants interdits dans l'URL : utilisez la clé « identifiant » de la \
             section [distant.gauche] ou [distant.droite] (un « @ » dans un nom s'écrit %40)",
        ));
    }
    if reste.chars().any(|c| c.is_control()) {
        return Err(refus_url("caractère de contrôle"));
    }
    if reste.contains(['?', '#']) {
        return Err(refus_url(
            "« ? » et « # » sont interdits (écrivez %3F et %23)",
        ));
    }
    if reste.contains('\\') {
        return Err(refus_url("« \\ » est interdit (séparateur : « / »)"));
    }
    let (autorite, chemin_brut) = match reste.find('/') {
        Some(i) => (&reste[..i], &reste[i..]),
        None => (reste, ""),
    };
    let (hote, port_texte) = separer_hote_port(autorite)?;
    let port = match port_texte {
        None => protocole.port_defaut(),
        Some(p) => match p.parse::<u32>() {
            Ok(n) if p.chars().all(|c| c.is_ascii_digit()) && (1..=65_535).contains(&n) => n as u16,
            _ => {
                return Err(refus_url(
                    "port invalide (attendu : un nombre de 1 à 65535)",
                ))
            }
        },
    };
    let chemin = analyser_chemin(chemin_brut)?;
    Ok(Some(CibleDistante {
        protocole,
        hote,
        port,
        chemin,
    }))
}

/// Sépare `hote[:port]` ou `[ipv6][:port]`. Hôte en minuscules.
fn separer_hote_port(autorite: &str) -> Result<(String, Option<&str>)> {
    if autorite.is_empty() {
        return Err(refus_url("hôte vide"));
    }
    if let Some(r) = autorite.strip_prefix('[') {
        let fin = r
            .find(']')
            .ok_or_else(|| refus_url("adresse IPv6 sans « ] »"))?;
        let ip = &r[..fin];
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(refus_url("adresse IPv6 invalide"));
        }
        let apres = &r[fin + 1..];
        let port = match apres {
            "" => None,
            _ => Some(
                apres
                    .strip_prefix(':')
                    .ok_or_else(|| refus_url("texte inattendu après l'adresse IPv6"))?,
            ),
        };
        return Ok((ip.to_ascii_lowercase(), port));
    }
    let (hote, port) = match autorite.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (autorite, None),
    };
    if hote.is_empty() {
        return Err(refus_url("hôte vide"));
    }
    let valide = hote
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        && !hote.starts_with(['.', '-'])
        && !hote.contains("..");
    if !valide {
        return Err(refus_url(
            "hôte invalide (lettres, chiffres, « - », « . » et « _ » ; IPv6 entre crochets)",
        ));
    }
    Ok((hote.to_ascii_lowercase(), port))
}

/// Chemin brut (commençant par `/` ou vide) : composants décodés un à un,
/// barres multiples et finale ignorées, `/~` en tête pour le dossier de
/// connexion.
fn analyser_chemin(brut: &str) -> Result<String> {
    let mut composants = Vec::new();
    for c in brut.split('/').filter(|c| !c.is_empty()) {
        let d = decoder_pourcent(c)?;
        if d == "." || d == ".." {
            return Err(refus_url("les composants « . » et « .. » sont interdits"));
        }
        if d.contains(['/', '\\']) || d.chars().any(|x| x.is_control()) {
            return Err(refus_url(
                "un composant décodé contient « / », « \\ » ou un caractère de contrôle",
            ));
        }
        composants.push(d);
    }
    let relatif = brut
        .split('/')
        .find(|c| !c.is_empty())
        .is_some_and(|premier| premier == "~");
    Ok(if relatif {
        let suite = &composants[1..];
        if suite.is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", suite.join("/"))
        }
    } else {
        format!("/{}", composants.join("/"))
    })
}

/// Décode `%XX` (UTF-8). Un `%` isolé ou suivi de caractères non hexadécimaux,
/// ou une suite d'octets qui n'est pas de l'UTF-8, est refusé.
fn decoder_pourcent(texte: &str) -> Result<String> {
    let octets = texte.as_bytes();
    let mut sortie = Vec::with_capacity(octets.len());
    let mut i = 0;
    while i < octets.len() {
        if octets[i] == b'%' {
            let hex = octets
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| refus_url("encodage « % » invalide (attendu : %XX hexadécimal)"))?;
            sortie.push(hex);
            i += 3;
        } else {
            sortie.push(octets[i]);
            i += 1;
        }
    }
    String::from_utf8(sortie).map_err(|_| refus_url("encodage « % » qui n'est pas de l'UTF-8"))
}

/// Côté d'un profil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoteProfil {
    Gauche,
    Droite,
}

impl CoteProfil {
    /// `gauche` ou `droite`.
    pub fn nom(self) -> &'static str {
        match self {
            CoteProfil::Gauche => "gauche",
            CoteProfil::Droite => "droite",
        }
    }
}

/// Racine d'un côté du profil : un dossier local (ou UNC), ou une cible distante.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Racine {
    Locale(PathBuf),
    Distante(CibleDistante),
}

impl Racine {
    /// Description pour le journal (chemin local, ou URL sans identifiant).
    pub fn description(&self) -> String {
        match self {
            Racine::Locale(p) => p.display().to_string(),
            Racine::Distante(c) => c.description(),
        }
    }

    pub fn est_distante(&self) -> bool {
        matches!(self, Racine::Distante(_))
    }
}

/// Préfixe d'URL autorisé (serveur MCP : `--hote-distant`, ports des serveurs
/// de test). Contrôle purement lexical, comme `--racine-reseau`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixeDistant {
    pub cible: CibleDistante,
}

impl PrefixeDistant {
    /// Analyse un préfixe d'URL (`sftp://nas.local:22/srv/recette`) ; un texte
    /// qui n'est pas une URL distante est refusé.
    pub fn analyser(texte: &str) -> Result<PrefixeDistant> {
        match analyser_url(texte)? {
            Some(cible) => Ok(PrefixeDistant { cible }),
            None => Err(Erreur::Profil(
                "préfixe distant attendu : ftp://, ftpes://, ftps:// ou sftp://hote[:port]/chemin"
                    .into(),
            )),
        }
    }

    /// `cible` est-elle permise par ce préfixe ? Protocole, hôte et port égaux,
    /// et chemin de la cible égal au préfixe ou situé dessous (par composants,
    /// casse comprise ; `.` et `..` sont déjà refusés par l'analyse).
    pub fn autorise(&self, cible: &CibleDistante) -> bool {
        let p = &self.cible;
        if p.protocole != cible.protocole || p.hote != cible.hote || p.port != cible.port {
            return false;
        }
        let (a, b) = (p.composants(), cible.composants());
        b.len() >= a.len() && b[..a.len()] == a[..]
    }
}

/// `cible` est-elle permise par l'un des préfixes ?
pub fn cible_autorisee(cible: &CibleDistante, prefixes: &[PrefixeDistant]) -> bool {
    prefixes.iter().any(|p| p.autorise(cible))
}

/// Contexte d'ouverture d'un emplacement distant.
#[derive(Clone, Copy)]
pub struct ContexteDistant<'a> {
    /// Exécution en simulation : rien n'est écrit (ni sur le serveur, ni dans
    /// `hotes_connus`).
    pub simulation: bool,
    /// Calcul d'un plan seul (`calculer_plan`) : comme la simulation.
    pub plan_seul: bool,
    /// Coffre de secrets (identifiants, phrases de passe des clés).
    pub coffre: Option<&'a Coffre>,
    /// Dossier `data` des données portables (fichier `hotes_connus`).
    pub dossier_donnees: Option<&'a Path>,
    /// Serveur MCP : les fichiers locaux cités (clé privée) doivent être
    /// sous ce dossier.
    pub confinement: Option<&'a Path>,
}

impl ContexteDistant<'_> {
    /// Simulation ou plan : aucune écriture (clé d'hôte acceptée sans être
    /// mémorisée, décision P3).
    pub fn sans_ecriture(&self) -> bool {
        self.simulation || self.plan_seul
    }
}

impl std::fmt::Debug for ContexteDistant<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContexteDistant")
            .field("simulation", &self.simulation)
            .field("plan_seul", &self.plan_seul)
            .field("coffre", &self.coffre.map(|_| "<coffre>"))
            .field("dossier_donnees", &self.dossier_donnees)
            .field("confinement", &self.confinement)
            .finish()
    }
}

/// Emplacement distant ouvert par une [`FabriqueDistant`].
pub struct Ouverture {
    /// Emplacement connecté et authentifié.
    pub emplacement: Box<dyn Emplacement>,
    /// Avertissements à reporter dans le rapport (clé d'hôte mémorisée,
    /// certificat expiré épinglé…). Ils sont aussi écrits au journal.
    pub avertissements: Vec<String>,
    /// Une clé d'hôte inconnue a été mémorisée dans `hotes_connus` (premier
    /// contact en exécution réelle) : compté dans `Rapport::cles_hote_memorisees`.
    pub cle_hote_memorisee: bool,
}

/// Fabrique des emplacements distants, injectée par la CLI et le serveur MCP
/// (`syncrust_distant::Fabrique`) ou par les tests (emplacements en mémoire).
pub trait FabriqueDistant: Send + Sync {
    /// Connecte et authentifie (TLS, clé d'hôte, TOFU selon le contexte). Les
    /// informations (clé mémorisée, FTP en clair…) vont au journal ; celles du
    /// rapport sont aussi renvoyées dans [`Ouverture::avertissements`]. Une
    /// erreur de connexion, d'authentification, de clé d'hôte ou de certificat
    /// est une `Erreur::Distant` dont le message ne contient aucun secret.
    fn ouvrir(
        &self,
        cible: &CibleDistante,
        options: &OptionsDistant,
        ctx: &ContexteDistant,
        journal: &mut Journal,
    ) -> Result<Ouverture>;
}

/// Comparaison du contenu (`methode_lente`) entre deux emplacements : chaque
/// fichier est lu par [`Emplacement::ouvrir_lecture`] et haché (blake3). Coûte
/// un téléchargement par fichier distant comparé (décision P5).
pub struct ComparateurEmplacements<'a> {
    pub gauche: &'a mut dyn Emplacement,
    pub droite: &'a mut dyn Emplacement,
}

impl ComparateurContenu for ComparateurEmplacements<'_> {
    fn identiques(&mut self, g: &str, d: &str) -> std::io::Result<bool> {
        Ok(hacher_emplacement(self.gauche, g)? == hacher_emplacement(self.droite, d)?)
    }
}

/// Hache (blake3) le fichier `chemin` d'un emplacement.
pub fn hacher_emplacement(e: &mut dyn Emplacement, chemin: &str) -> std::io::Result<blake3::Hash> {
    let mut lecture = e
        .ouvrir_lecture(chemin, 0)
        .map_err(|x| std::io::Error::other(x.message))?;
    let mut hacheur = blake3::Hasher::new();
    let mut tampon = vec![0u8; 64 * 1024];
    loop {
        let n = lecture.read(&mut tampon)?;
        if n == 0 {
            break;
        }
        hacheur.update(&tampon[..n]);
    }
    Ok(hacheur.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(t: &str) -> CibleDistante {
        analyser_url(t)
            .unwrap_or_else(|e| panic!("{t} : {e}"))
            .unwrap_or_else(|| panic!("{t} : pas une URL"))
    }

    fn refus(t: &str) -> String {
        match analyser_url(t) {
            Err(e) => e.to_string(),
            Ok(r) => panic!("{t} accepté : {r:?}"),
        }
    }

    #[test]
    fn protocoles_et_ports_par_defaut() {
        let cas = [
            ("ftp://h/x", Protocole::Ftp, 21),
            ("ftpes://h/x", Protocole::FtpsExplicite, 21),
            ("ftps://h/x", Protocole::FtpsImplicite, 990),
            ("sftp://h/x", Protocole::Sftp, 22),
            ("SFTP://h/x", Protocole::Sftp, 22),
            ("FtPeS://h/x", Protocole::FtpsExplicite, 21),
        ];
        for (url, p, port) in cas {
            let c = ok(url);
            assert_eq!(
                (c.protocole, c.port, c.chemin.as_str()),
                (p, port, "/x"),
                "{url}"
            );
        }
        assert_eq!(ok("sftp://h:2222/x").port, 2222);
        assert_eq!(ok("ftp://h:65535/x").port, 65535);
        assert_eq!(ok("ftp://h:1").port, 1);
    }

    #[test]
    fn hotes() {
        assert_eq!(ok("sftp://NAS.Local/x").hote, "nas.local");
        assert_eq!(ok("sftp://192.168.1.20/x").hote, "192.168.1.20");
        let v6 = ok("sftp://[::1]:2222/x");
        assert_eq!((v6.hote.as_str(), v6.port), ("::1", 2222));
        assert_eq!(v6.description(), "sftp://[::1]:2222/x");
        assert_eq!(v6.cle_hote(), "[::1]:2222");
        assert_eq!(ok("ftp://[FE80::1]/").hote, "fe80::1");
        assert_eq!(ok("sftp://mon_nas-2/x").hote, "mon_nas-2");
    }

    #[test]
    fn chemins() {
        assert_eq!(ok("sftp://h").chemin, "/");
        assert_eq!(ok("sftp://h/").chemin, "/");
        assert_eq!(ok("sftp://h//a///b/").chemin, "/a/b");
        assert_eq!(ok("sftp://h/a%20b/%C3%A9t%C3%A9").chemin, "/a b/été");
        assert_eq!(ok("sftp://h/a b/été").chemin, "/a b/été");
        assert_eq!(ok("sftp://h/a%40b").chemin, "/a@b");
        assert_eq!(ok("sftp://h/~/sauvegardes").chemin, "~/sauvegardes");
        assert_eq!(ok("sftp://h/~").chemin, "~");
        assert_eq!(ok("sftp://h/~/").chemin, "~");
        assert_eq!(ok("sftp://h/a/~").chemin, "/a/~");
        assert_eq!(ok("sftp://h/~/a").description(), "sftp://h:22/~/a");
        assert_eq!(ok("ftp://h/srv/x/").description(), "ftp://h:21/srv/x");
    }

    #[test]
    fn chemins_locaux_ne_sont_pas_des_url() {
        for t in [
            "D:\\Photos",
            "C://dossier",
            "relatif/dossier",
            "/srv/x",
            "\\\\nas\\partage\\x",
            "\\\\?\\C:\\x",
            "%LABEL=SAUVEGARDE%Archives",
            "a:b",
            "",
        ] {
            assert_eq!(analyser_url(t).unwrap(), None, "{t}");
        }
    }

    #[test]
    fn refus_des_identifiants_sans_fuite() {
        for t in [
            "sftp://user@h/x",
            "sftp://user:MotDePasseSecret@h/x",
            "ftp://user:Mot/DePasseSecret@h/x",
            "ftps://:MotDePasseSecret@h/x",
        ] {
            let e = refus(t);
            assert!(e.contains("identifiants interdits"), "{t} : {e}");
            assert!(
                !e.contains("MotDePasse") && !e.contains("Secret"),
                "{t} : {e}"
            );
            assert!(!e.contains("user"), "{t} : {e}");
        }
    }

    #[test]
    fn refus_divers() {
        let cas = [
            ("http://h/x", "protocole non pris en charge"),
            ("smb://h/x", "protocole non pris en charge"),
            ("webdav://h/x", "protocole non pris en charge"),
            ("sftp://h/a/../b", "« .. »"),
            ("sftp://h/a/./b", "« .. »"),
            ("sftp://h/a/%2E%2E/b", "« .. »"),
            ("sftp://h/..", "« .. »"),
            ("sftp://h/x?y=1", "« ? »"),
            ("sftp://h/x#y", "« # »"),
            ("sftp://h/a\\b", "« \\ »"),
            ("sftp://h/a\u{1}b", "contrôle"),
            ("sftp://h/a%00b", "contrôle"),
            ("sftp://h/a%2Fb", "« / »"),
            ("sftp://h/a%5Cb", "« \\ »"),
            ("sftp://h/a%G0", "encodage"),
            ("sftp://h/a%", "encodage"),
            ("sftp://h/%FF", "UTF-8"),
            ("sftp://h:0/x", "port invalide"),
            ("sftp://h:70000/x", "port invalide"),
            ("sftp://h:/x", "port invalide"),
            ("sftp://h:+22/x", "port invalide"),
            ("sftp://h:2a/x", "port invalide"),
            ("sftp:///x", "hôte vide"),
            ("sftp://", "hôte vide"),
            ("sftp://:22/x", "hôte vide"),
            ("sftp://h%20x/y", "hôte invalide"),
            ("sftp://h..x/y", "hôte invalide"),
            ("sftp://[::1/x", "« ] »"),
            ("sftp://[zz]/x", "IPv6 invalide"),
            ("sftp://[::1]x/y", "après l'adresse IPv6"),
        ];
        for (t, attendu) in cas {
            let e = refus(t);
            assert!(e.contains(attendu), "{t} : {e}");
        }
    }

    #[test]
    fn recouvrement() {
        let a = ok("sftp://h/srv/a");
        assert!(a.recouvre(&ok("sftp://h/srv/a")));
        assert!(a.recouvre(&ok("sftp://h/srv")));
        assert!(a.recouvre(&ok("sftp://h/srv/a/b")));
        assert!(a.recouvre(&ok("ftp://h:22/srv/a")), "même hôte et port");
        assert!(!a.recouvre(&ok("sftp://h/srv/ab")));
        assert!(!a.recouvre(&ok("sftp://h/srv/b")));
        assert!(!a.recouvre(&ok("sftp://h:2222/srv/a")));
        assert!(!a.recouvre(&ok("sftp://autre/srv/a")));
        // Alias de bouclage : même machine.
        let l = ok("sftp://127.0.0.1/srv/a");
        for alias in [
            "sftp://localhost/srv",
            "sftp://[::1]/srv/a/b",
            "sftp://127.0.1.1/srv",
        ] {
            assert!(l.recouvre(&ok(alias)), "{alias}");
            assert!(ok(alias).recouvre(&l), "{alias}");
        }
        assert!(!l.recouvre(&ok("sftp://localhost/srv/b")));
        assert!(!l.recouvre(&ok("sftp://127.0.0.1:2222/srv/a")));
        assert!(a.recouvre(&ok("sftp://h/~/x")), "~ et / incomparables");
        assert!(ok("sftp://h/~/a").recouvre(&ok("sftp://h/~")));
        assert!(!ok("sftp://h/~/a").recouvre(&ok("sftp://h/~/b")));
        assert!(ok("sftp://h/").recouvre(&ok("sftp://h/x")));
    }

    #[test]
    fn chemin_de() {
        assert_eq!(ok("sftp://h").chemin_de("a/b"), "/a/b");
        assert_eq!(ok("sftp://h/srv").chemin_de("a"), "/srv/a");
        assert_eq!(ok("sftp://h/~").chemin_de("a"), "~/a");
        assert_eq!(ok("sftp://h/srv").chemin_de(""), "/srv");
    }

    #[test]
    fn prefixes() {
        let p = PrefixeDistant::analyser("sftp://nas.local:22/srv/recette").unwrap();
        assert!(p.autorise(&ok("sftp://nas.local/srv/recette")));
        assert!(p.autorise(&ok("sftp://NAS.local:22/srv/recette/a/b")));
        assert!(!p.autorise(&ok("sftp://nas.local/srv/recette2")));
        assert!(!p.autorise(&ok("sftp://nas.local/srv")));
        assert!(!p.autorise(&ok("sftp://nas.local:2222/srv/recette")));
        assert!(!p.autorise(&ok("ftp://nas.local:22/srv/recette")));
        assert!(!p.autorise(&ok("sftp://autre/srv/recette")));
        assert!(!p.autorise(&ok("sftp://nas.local/~/srv/recette")));
        let racine = PrefixeDistant::analyser("ftp://127.0.0.1:52121").unwrap();
        assert!(racine.autorise(&ok("ftp://127.0.0.1:52121/a")));
        assert!(!racine.autorise(&ok("ftp://127.0.0.1:21/a")));
        assert!(PrefixeDistant::analyser("D:\\x").is_err());
        assert!(PrefixeDistant::analyser("http://h/x").is_err());
        assert!(cible_autorisee(
            &ok("ftp://127.0.0.1:52121/z"),
            &[p, racine]
        ));
    }
}
