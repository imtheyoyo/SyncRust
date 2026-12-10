//! Chemins UNC et connexions réseau temporaires (`WNetAddConnection2W`).
//!
//! [`racine_unc`] (confinement MCP) et l'algorithme de connexion de la
//! spécification (§2.3) sont purs : l'algorithme travaille sur un trait
//! [`Connecteur`], implémenté par [`ConnecteurWindows`] (WNet*) et, dans les
//! tests, par un faux.
//!
//! Invariants (plan v0.3 §3.1) : connexion temporaire sans nom local
//! (`CONNECT_TEMPORARY`), jamais `CONNECT_UPDATE_PROFILE` (rien n'est écrit dans
//! le profil Windows) ; on ne déconnecte que ce que cette exécution a créé,
//! sans déconnexion forcée, et la déconnexion est garantie par le `Drop` de
//! [`Connexion`] (donc de la `Session`), même sur erreur ou panique ; un échec
//! arrête l'exécution avant tout accès aux dossiers ; le mot de passe n'apparaît
//! jamais dans un message ni dans le journal (le nom d'utilisateur, si).
//!
//! Algorithme (spécification C §2.3), pour un partage et ses options :
//! 1. une connexion existe déjà : sans identifiant configuré et sans
//!    `sans_identite_courante`, elle est réutilisée ; avec un identifiant
//!    configuré, elle est réutilisée si son utilisateur est celui configuré,
//!    sinon l'exécution s'arrête avec une erreur claire : SyncRust ne ferme
//!    JAMAIS une connexion qu'il n'a pas ouverte (ni en simulation, ni pour un
//!    plan, ni en exécution réelle, avec ou sans `ne_pas_deconnecter`) ;
//! 2. `identifiant_d_abord` ou `sans_identite_courante` : essai avec
//!    l'identifiant configuré, puis (sauf `sans_identite_courante`) avec
//!    l'identité courante ;
//! 3. sinon : identité courante d'abord, puis identifiant configuré.
//!
//! Une connexion réutilisée n'est jamais fermée par SyncRust.
//!
//! Détection d'une connexion existante ([`Connecteur::connexion_existante`]) :
//! sous Windows, par énumération des connexions de la session de connexion
//! (`WNetOpenEnumW(RESOURCE_CONNECTED)`, y compris celles SANS lettre de lecteur
//! faites par `net use \\hote\partage`) et par la table des connexions SMB
//! (`NetUseGetInfo`, celle qu'affiche `net use`), et non plus par le seul
//! `WNetGetUserW` sur le nom distant, qui ne signale pas toujours une connexion
//! sans lettre. Seul le partage exact est comparé (sans casse) : une connexion
//! vers un autre partage du même serveur (ou `IPC$`) n'est jamais fermée par
//! SyncRust (il ne ferme que la racine qu'il a ouverte) et un conflit
//! d'identifiants avec elle est signalé par Windows (code 1219, message dédié).
//! Une connexion existante dont l'utilisateur ne peut être déterminé est
//! réutilisée sans identifiant configuré, et refusée avec un identifiant
//! configuré (on ne peut pas vérifier qu'elle l'utilise).

use crate::erreur::{Erreur, Result};
use crate::journal::Journal;
use crate::profil::{ConnexionReseau, Profil};
use crate::secrets::{Coffre, Secret};
use crate::session::OptionsLancement;
use std::fmt;
use std::sync::Arc;

/// Code d'erreur Win32 renvoyé par un [`Connecteur`].
pub type CodeWin32 = u32;

/// `ERROR_ACCESS_DENIED`.
pub const ERREUR_ACCES_REFUSE: CodeWin32 = 5;
/// `ERROR_BAD_NETPATH` : chemin réseau introuvable.
pub const ERREUR_CHEMIN_RESEAU_INTROUVABLE: CodeWin32 = 53;
/// `ERROR_BAD_NET_NAME` : nom de partage introuvable.
pub const ERREUR_NOM_RESEAU_INTROUVABLE: CodeWin32 = 67;
/// `ERROR_INVALID_PASSWORD`.
pub const ERREUR_MOT_DE_PASSE_INVALIDE: CodeWin32 = 86;
/// `ERROR_SESSION_CREDENTIAL_CONFLICT` : connexion existante avec d'autres identifiants.
pub const ERREUR_CONFLIT_IDENTIFIANTS: CodeWin32 = 1219;
/// `ERROR_NO_NETWORK`.
pub const ERREUR_PAS_DE_RESEAU: CodeWin32 = 1222;
/// `ERROR_LOGON_FAILURE` : identifiants refusés.
pub const ERREUR_IDENTIFIANTS_REFUSES: CodeWin32 = 1326;

/// Accès au réseau : implémenté par [`ConnecteurWindows`] (WNet*) et par des
/// faux dans les tests. Toutes les méthodes prennent `&self` : l'objet est
/// partagé (`Arc`) avec les [`Connexion`] qui s'en servent pour se fermer.
pub trait Connecteur: Send + Sync {
    /// Connexion déjà ouverte vers ce partage exact (comparé sans casse), avant
    /// toute connexion de SyncRust ; `None` s'il n'y en a pas.
    fn connexion_existante(&self, racine: &str) -> Option<ConnexionExistante>;
    /// Ouvre une connexion temporaire (sans lettre de lecteur). `identifiants` :
    /// `(utilisateur, mot de passe)`, ou `None` pour l'identité courante.
    fn connecter(
        &self,
        racine: &str,
        identifiants: Option<(&str, &str)>,
    ) -> std::result::Result<(), CodeWin32>;
    /// Ferme la connexion SANS la forcer (échoue si des fichiers sont ouverts).
    fn deconnecter(&self, racine: &str) -> std::result::Result<(), CodeWin32>;
}

/// Connexion vers un partage trouvée AVANT toute connexion de SyncRust : elle
/// n'est jamais fermée par SyncRust.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnexionExistante {
    /// Utilisateur de la connexion (`DOMAINE\nom` ou `nom`), `None` s'il n'a pas
    /// pu être déterminé.
    pub utilisateur: Option<String>,
}

/// Deux racines UNC désignent-elles le même partage ? Insensible à la casse,
/// aux `/` et à une barre finale (`\\SRV\Partage\` = `//srv/partage`). Des
/// noms différents du même serveur (`\\localhost\x` et `\\127.0.0.1\x`) sont
/// des connexions distinctes pour Windows, donc distinctes ici.
pub fn memes_racines(a: &str, b: &str) -> bool {
    let norm = |t: &str| {
        t.trim()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Connexion réseau créée par cette exécution ; elle est fermée à la
/// destruction (sans force). Les connexions réutilisées ou laissées ouvertes
/// (`ne_pas_deconnecter`) ne produisent pas de `Connexion`.
pub struct Connexion {
    /// Racine UNC connectée (`\\hote\partage`).
    pub racine: String,
    connecteur: Option<Arc<dyn Connecteur>>,
}

impl Connexion {
    /// Connexion fermée à la destruction par `connecteur`.
    pub fn nouvelle(racine: &str, connecteur: Arc<dyn Connecteur>) -> Connexion {
        Connexion {
            racine: racine.to_string(),
            connecteur: Some(connecteur),
        }
    }
}

impl fmt::Debug for Connexion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connexion")
            .field("racine", &self.racine)
            .finish()
    }
}

impl Drop for Connexion {
    fn drop(&mut self) {
        if let Some(c) = self.connecteur.take() {
            // Pas d'erreur possible ici : une connexion qu'on ne peut pas fermer
            // (fichier ouvert) est laissée à Windows, qui la libère à la fin de la session.
            let _ = c.deconnecter(&self.racine);
        }
    }
}

/// Racine UNC (`\\hote\partage`) d'un chemin, `None` si ce n'est pas un chemin
/// UNC. Accepte `\\hote\partage\…`, `//hote/partage/…` et `\\?\UNC\hote\partage\…` ;
/// l'hôte et le partage ne peuvent être vides.
pub fn racine_unc(chemin: &str) -> Option<String> {
    let norm = chemin.replace('/', "\\");
    let reste = if let Some(r) = norm.strip_prefix("\\\\?\\") {
        let (tete, reste) = (r.get(..4)?, r.get(4..)?);
        if !tete.eq_ignore_ascii_case("UNC\\") {
            return None;
        }
        reste
    } else {
        norm.strip_prefix("\\\\")?
    };
    let mut morceaux = reste.split('\\');
    let hote = morceaux
        .next()
        .filter(|h| !h.is_empty() && *h != "?" && *h != ".")?;
    let partage = morceaux.next().filter(|s| !s.is_empty())?;
    Some(format!("\\\\{hote}\\{partage}"))
}

/// Message en français pour un code Win32 de connexion. Ne contient jamais
/// d'identifiant ni de mot de passe.
pub fn message_win32(code: CodeWin32) -> String {
    match code {
        ERREUR_IDENTIFIANTS_REFUSES => {
            "identifiants refusés par le serveur (nom d'utilisateur ou mot de passe incorrect)"
                .into()
        }
        ERREUR_CONFLIT_IDENTIFIANTS => {
            "une connexion existe déjà vers ce serveur avec un autre utilisateur ; Windows \
             n'admet qu'un seul jeu d'identifiants par serveur : utilisez l'adresse IP du serveur \
             (\\\\IP\\partage) ou fermez la connexion existante"
                .into()
        }
        ERREUR_CHEMIN_RESEAU_INTROUVABLE | ERREUR_NOM_RESEAU_INTROUVABLE => {
            "chemin réseau introuvable (serveur ou nom de partage incorrect, serveur éteint ou \
             injoignable)"
                .into()
        }
        ERREUR_ACCES_REFUSE => "accès refusé au partage".into(),
        ERREUR_MOT_DE_PASSE_INVALIDE => "mot de passe réseau invalide".into(),
        ERREUR_PAS_DE_RESEAU | 1203 => "aucun réseau disponible".into(),
        1244 | 1245 => "authentification impossible auprès du serveur".into(),
        1311 | 1355 => "aucun serveur d'authentification disponible pour ce compte".into(),
        1385 | 1909 | 1331 => "ouverture de session refusée pour ce compte".into(),
        n => format!("échec Windows (code {n})"),
    }
}

/// Deux noms d'utilisateur désignent-ils le même compte ? Insensible à la
/// casse ; `DOMAINE\alice` et `alice` sont considérés identiques (Windows
/// renvoie parfois le nom qualifié, parfois le nom court).
pub fn memes_utilisateurs(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (da, na) = a.rsplit_once('\\').map_or(("", a), |(d, n)| (d, n));
    let (db, nb) = b.rsplit_once('\\').map_or(("", b), |(d, n)| (d, n));
    let (da, db) = (da.trim_start_matches('\\'), db.trim_start_matches('\\'));
    na.eq_ignore_ascii_case(nb) && (da.is_empty() || db.is_empty() || da.eq_ignore_ascii_case(db))
}

/// Essais échoués : (identifiant utilisé ou `None` pour l'identité courante, code).
type Echecs = Vec<(Option<String>, CodeWin32)>;

fn erreur_connexion(racine: &str, tentatives: &[(Option<String>, CodeWin32)]) -> Erreur {
    let detail: Vec<String> = tentatives
        .iter()
        .map(|(utilisateur, code)| {
            let qui = match utilisateur {
                Some(u) => format!("avec l'identifiant « {u} »"),
                None => "avec l'identité Windows courante".to_string(),
            };
            format!("{qui} : {} [code {code}]", message_win32(*code))
        })
        .collect();
    Erreur::Reseau(format!(
        "connexion à {racine} impossible, {}",
        detail.join(" ; ")
    ))
}

/// Conseil de fin des messages de conflit : passer par l'adresse IP (Windows
/// voit un autre serveur), sauf si le chemin en est déjà une ; on propose
/// alors le nom de la machine.
fn conseil_autre_nom(racine: &str) -> &'static str {
    let hote = racine
        .trim_start_matches(['\\', '/'])
        .split(['\\', '/'])
        .next()
        .unwrap_or("");
    let ip = hote.parse::<std::net::Ipv4Addr>().is_ok()
        || hote
            .trim_matches(['[', ']'])
            .parse::<std::net::Ipv6Addr>()
            .is_ok();
    if ip {
        "ou utilisez le nom de la machine au lieu de son adresse IP"
    } else {
        "ou utilisez l'adresse IP du serveur"
    }
}

/// Connecte UN partage selon les options du profil (algorithme de la
/// spécification, voir le haut du module). Renvoie la [`Connexion`] à fermer en
/// fin d'exécution, ou `None` si la connexion existait déjà (réutilisée) ou doit
/// rester ouverte (`ne_pas_deconnecter`).
///
/// Une connexion existante n'est jamais fermée : sous un autre utilisateur que
/// celui configuré, ou sous un utilisateur non identifiable alors qu'un
/// identifiant est configuré, l'appelant reçoit une erreur claire (nom de
/// l'utilisateur existant, jamais de mot de passe) et aucune connexion n'est
/// tentée.
pub fn connecter_racine(
    c: &Arc<dyn Connecteur>,
    racine: &str,
    options: &ConnexionReseau,
    secret: Option<&Secret>,
    j: &mut Journal,
) -> Result<Option<Connexion>> {
    let utilisateur_configure = secret.map(Secret::utilisateur);
    let identifiants = secret.map(|s| (s.utilisateur(), s.mot_de_passe()));
    // Vérifiée AVANT tout `connecter` : c'est elle qui décide qu'on ne fermera rien.
    let existante = c.connexion_existante(racine);

    if let Some(ex) = &existante {
        let qui = ex.utilisateur.as_deref().unwrap_or("non identifiable");
        match (utilisateur_configure, ex.utilisateur.as_deref()) {
            // 1.a : sans identifiant configuré, réutiliser la connexion existante
            // (avec ou sans `sans_identite_courante` : l'identité courante est
            // alors la seule possible), sans nouvel appel au réseau.
            (None, _) => {
                j.info(&format!(
                    "Réseau : connexion existante vers {racine} réutilisée (utilisateur {qui})"
                ));
                return Ok(None);
            }
            // 1.b : même utilisateur que celui configuré : réutilisée.
            (Some(configure), Some(u)) if memes_utilisateurs(u, configure) => {
                j.info(&format!(
                    "Réseau : connexion existante vers {racine} réutilisée (utilisateur {u})"
                ));
                return Ok(None);
            }
            // Jamais de fermeture d'une connexion qu'on n'a pas ouverte.
            (Some(_), Some(u)) => {
                return Err(Erreur::Reseau(format!(
                    "{racine} est déjà connecté sous un autre utilisateur (« {u} ») ; \
                     SyncRust ne ferme pas une connexion qu'il n'a pas ouverte : fermez-la \
                     (net use {racine} /delete) {}",
                    conseil_autre_nom(racine)
                )));
            }
            (Some(_), None) => {
                return Err(Erreur::Reseau(format!(
                    "{racine} est déjà connecté (utilisateur non identifiable, peut-être un \
                     autre utilisateur que celui de l'identifiant configuré) ; SyncRust ne \
                     ferme pas une connexion qu'il n'a pas ouverte : fermez-la \
                     (net use {racine} /delete) {}",
                    conseil_autre_nom(racine)
                )));
            }
        }
    }

    // Étapes 2 et 3 : l'ordre des essais.
    let courante_interdite = options.sans_identite_courante;
    let identifiant_d_abord = options.identifiant_d_abord || courante_interdite;
    let mut echecs: Echecs = Vec::new();
    let mut utilise: Option<Option<&str>> = None;
    let essai_identifiant = |echecs: &mut Echecs| -> bool {
        match identifiants {
            Some(i) => match c.connecter(racine, Some(i)) {
                Ok(()) => true,
                Err(code) => {
                    echecs.push((utilisateur_configure.map(str::to_string), code));
                    false
                }
            },
            None => false,
        }
    };
    let essai_courant = |echecs: &mut Echecs| -> bool {
        match c.connecter(racine, None) {
            Ok(()) => true,
            Err(code) => {
                echecs.push((None, code));
                false
            }
        }
    };
    if identifiant_d_abord {
        if essai_identifiant(&mut echecs) {
            utilise = Some(utilisateur_configure);
        } else if !courante_interdite && essai_courant(&mut echecs) {
            utilise = Some(None);
        } else if courante_interdite && identifiants.is_none() {
            // Aucun identifiant donné : l'identité courante reste la seule option.
            echecs.clear();
            if essai_courant(&mut echecs) {
                utilise = Some(None);
            }
        }
    } else if essai_courant(&mut echecs) {
        utilise = Some(None);
    } else if essai_identifiant(&mut echecs) {
        utilise = Some(utilisateur_configure);
    }
    let Some(qui) = utilise else {
        return Err(erreur_connexion(racine, &echecs));
    };
    match qui {
        Some(u) => j.info(&format!("Réseau : connecté à {racine} (utilisateur {u})")),
        None => j.info(&format!(
            "Réseau : connecté à {racine} (identité Windows courante)"
        )),
    }
    // Garde-fou : une connexion présente avant notre `connecter` n'est jamais
    // fermée par nous (les cas ci-dessus reviennent déjà plus tôt).
    if existante.is_some() {
        return Ok(None);
    }
    if options.ne_pas_deconnecter {
        j.info(&format!(
            "Réseau : connexion à {racine} laissée ouverte (ne_pas_deconnecter)"
        ));
        return Ok(None);
    }
    Ok(Some(Connexion::nouvelle(racine, Arc::clone(c))))
}

/// Connecte les partages du profil (`reseau.gauche`, `reseau.droite`) AVANT tout
/// accès aux dossiers, avec le connecteur du système. Voir [`connecter_profil_avec`].
pub fn connecter_profil(
    p: &Profil,
    coffre: Option<&Coffre>,
    o: &OptionsLancement,
    j: &mut Journal,
) -> Result<Vec<Connexion>> {
    connecter_profil_avec(p, coffre, o, j, &connecteur_systeme())
}

/// Connecteur du système : WNet* sous Windows, sinon un connecteur qui refuse
/// toute connexion (« réseau Windows indisponible »).
pub fn connecteur_systeme() -> Arc<dyn Connecteur> {
    #[cfg(windows)]
    {
        Arc::new(ConnecteurWindows)
    }
    #[cfg(not(windows))]
    {
        Arc::new(ConnecteurAbsent)
    }
}

/// Connecteur des systèmes sans WNet : aucune connexion n'est possible.
#[cfg(not(windows))]
struct ConnecteurAbsent;

#[cfg(not(windows))]
impl Connecteur for ConnecteurAbsent {
    fn connexion_existante(&self, _racine: &str) -> Option<ConnexionExistante> {
        None
    }
    fn connecter(
        &self,
        _racine: &str,
        _i: Option<(&str, &str)>,
    ) -> std::result::Result<(), CodeWin32> {
        Err(ERREUR_PAS_DE_RESEAU)
    }
    fn deconnecter(&self, _racine: &str) -> std::result::Result<(), CodeWin32> {
        Ok(())
    }
}

/// Le partage `racine` est-il autorisé par `--racine-reseau` (serveur MCP) ?
fn racine_autorisee(racine: &str, autorisees: &[String]) -> bool {
    autorisees
        .iter()
        .filter_map(|a| racine_unc(a))
        .any(|a| a.eq_ignore_ascii_case(racine))
}

/// Un partage à connecter, validé.
struct Cible<'a> {
    racine: String,
    section: &'a ConnexionReseau,
    secret: Option<&'a Secret>,
}

/// Valide les sections `reseau` du profil SANS toucher au réseau : le chemin
/// (déjà développé) de chaque côté concerné doit être un chemin UNC, sous
/// confinement MCP son partage doit figurer dans `racines_reseau` (seconde
/// barrière après le contrôle du serveur), et tous les secrets cités doivent
/// exister dans le coffre et avoir un identifiant.
fn valider<'a>(
    p: &'a Profil,
    coffre: Option<&'a Coffre>,
    o: &OptionsLancement,
) -> Result<Vec<Cible<'a>>> {
    let mut cibles = Vec::new();
    for (cote, section, chemin) in [
        ("gauche", &p.reseau.gauche, &p.gauche),
        ("droite", &p.reseau.droite, &p.droite),
    ] {
        let Some(section) = section else { continue };
        let texte = chemin.to_string_lossy();
        let racine = racine_unc(&texte).ok_or_else(|| {
            Erreur::Reseau(format!(
                "la section reseau.{cote} est définie, mais « {cote} » n'est pas un chemin \
                 réseau (\\\\hote\\partage\\…)"
            ))
        })?;
        if o.confinement.is_some() && !racine_autorisee(&racine, &o.racines_reseau) {
            return Err(Erreur::Reseau(format!(
                "partage {racine} non autorisé (option --racine-reseau)"
            )));
        }
        let secret = if section.identifiant.trim().is_empty() {
            None
        } else {
            let coffre = coffre.ok_or_else(|| {
                Erreur::Secret(format!(
                    "reseau.{cote} cite le secret « {} », mais aucun coffre de secrets n'est disponible",
                    section.identifiant
                ))
            })?;
            let s = coffre.lire(&section.identifiant)?;
            if s.utilisateur().trim().is_empty() {
                return Err(Erreur::Secret(format!(
                    "le secret « {} » n'a pas d'identifiant utilisateur (nécessaire pour une \
                     connexion réseau)",
                    section.identifiant
                )));
            }
            Some(s)
        };
        cibles.push(Cible {
            racine,
            section,
            secret,
        });
    }
    Ok(cibles)
}

/// Vérifie les sections `reseau` du profil sans ouvrir de connexion (voir
/// `valider`). Le moteur l'appelle avec les autres contrôles du profil, AVANT le
/// programme « avant » : un secret introuvable arrête tout sans aucun effet.
pub fn verifier_connexions(
    p: &Profil,
    coffre: Option<&Coffre>,
    o: &OptionsLancement,
) -> Result<()> {
    valider(p, coffre, o).map(|_| ())
}

/// Connecte les partages du profil avec le `connecteur` donné.
///
/// Les sections sont d'abord validées entièrement (secrets lus, chemins UNC,
/// confinement) : aucune connexion n'est ouverte si l'une est refusée. Un
/// partage cité des deux côtés n'est connecté qu'une fois. En cas d'échec d'un
/// partage, ceux déjà connectés sont fermés (le `Vec` est détruit) et l'erreur
/// est renvoyée.
pub fn connecter_profil_avec(
    p: &Profil,
    coffre: Option<&Coffre>,
    o: &OptionsLancement,
    j: &mut Journal,
    connecteur: &Arc<dyn Connecteur>,
) -> Result<Vec<Connexion>> {
    let cibles = valider(p, coffre, o)?;
    let mut traites: Vec<&str> = Vec::new();
    let mut connexions = Vec::new();
    for c in &cibles {
        if traites.iter().any(|r| r.eq_ignore_ascii_case(&c.racine)) {
            j.info(&format!(
                "Réseau : {} déjà traité pour l'autre côté, une seule connexion",
                c.racine
            ));
            continue;
        }
        traites.push(&c.racine);
        if let Some(x) = connecter_racine(connecteur, &c.racine, c.section, c.secret, j)? {
            connexions.push(x);
        }
    }
    Ok(connexions)
}

// ---------------------------------------------------------------------------
// Implémentation Windows (WNet*)
// ---------------------------------------------------------------------------

/// Connecteur Windows : `WNetAddConnection2W` (connexion temporaire sans nom
/// local), `WNetCancelConnection2W` (sans force) ; connexions existantes par
/// `WNetOpenEnumW`/`WNetEnumResourceW` et `NetUseGetInfo`, utilisateur par
/// `WNetGetUserW` et `NetUseGetInfo`.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ConnecteurWindows;

/// Texte en UTF-16 terminé par un NUL, effacé à la destruction. La capacité est
/// exacte dès l'allocation : aucune réallocation (donc aucune copie du mot de
/// passe restée en mémoire libérée sans effacement) pendant la construction.
#[cfg_attr(not(windows), allow(dead_code))]
fn vers_utf16(texte: &str) -> zeroize::Zeroizing<Vec<u16>> {
    let mut v: Vec<u16> = Vec::with_capacity(texte.encode_utf16().count() + 1);
    v.extend(texte.encode_utf16());
    v.push(0);
    zeroize::Zeroizing::new(v)
}

/// Fonctions WNet / NetUse de détection des connexions existantes.
#[cfg(windows)]
mod wnet {
    use super::vers_utf16;
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, HANDLE, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetUseGetInfo, USE_INFO_2,
    };
    use windows_sys::Win32::NetworkManagement::WNet::{
        WNetCloseEnum, WNetEnumResourceW, WNetGetUserW, WNetOpenEnumW, NETRESOURCEW,
        RESOURCETYPE_DISK, RESOURCE_CONNECTED,
    };

    /// Lit une chaîne UTF-16 terminée par un NUL ; `None` si le pointeur est nul
    /// ou la chaîne vide.
    ///
    /// # Safety
    /// `p` est nul ou pointe une chaîne UTF-16 terminée par un NUL, lisible
    /// jusqu'à ce NUL compris.
    unsafe fn lire_utf16(p: *const u16) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let mut n = 0usize;
        // SAFETY: d'après le contrat de la fonction, chaque u16 jusqu'au NUL
        // compris est lisible ; on s'arrête au premier NUL.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: les `n` u16 précédant le NUL viennent d'être lus un à un.
        let texte = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) });
        (!texte.is_empty()).then_some(texte)
    }

    /// Ferme une énumération WNet à la destruction.
    struct Enumeration(HANDLE);

    impl Drop for Enumeration {
        fn drop(&mut self) {
            // SAFETY: la poignée vient d'un `WNetOpenEnumW` réussi et n'est
            // fermée qu'ici, une seule fois.
            unsafe { WNetCloseEnum(self.0) };
        }
    }

    /// Connexions disque de la session de connexion, AVEC ou SANS lettre de
    /// lecteur : `(nom local, nom distant)`. Vide si l'énumération échoue.
    pub(super) fn connexions_enumerees() -> Vec<(Option<String>, String)> {
        let mut poignee: HANDLE = std::ptr::null_mut();
        // SAFETY: avec RESOURCE_CONNECTED, `lpnetresource` doit être nul et
        // `dwusage` est ignoré ; `poignee` est valide en écriture.
        let code = unsafe {
            WNetOpenEnumW(
                RESOURCE_CONNECTED,
                RESOURCETYPE_DISK,
                0,
                std::ptr::null(),
                &mut poignee,
            )
        };
        if code != NO_ERROR {
            return Vec::new();
        }
        let enumeration = Enumeration(poignee);
        let mut resultat = Vec::new();
        // Tampon de u64 : alignement suffisant pour des NETRESOURCEW.
        let mut tampon: Vec<u64> = vec![0; 2048];
        loop {
            let mut nombre: u32 = u32::MAX; // « autant que possible »
            let mut taille = u32::try_from(tampon.len() * 8).unwrap_or(u32::MAX);
            // SAFETY: `enumeration.0` est une poignée d'énumération ouverte ;
            // `tampon` est valide en écriture pour `taille` octets et aligné
            // pour NETRESOURCEW ; `nombre` et `taille` sont valides en écriture.
            let code = unsafe {
                WNetEnumResourceW(
                    enumeration.0,
                    &mut nombre,
                    tampon.as_mut_ptr().cast(),
                    &mut taille,
                )
            };
            if code == ERROR_MORE_DATA {
                let octets = taille as usize;
                if octets <= tampon.len() * 8 || octets > 16 * 1024 * 1024 {
                    break;
                }
                tampon = vec![0; octets.div_ceil(8)];
                continue;
            }
            // ERROR_NO_MORE_ITEMS (fin) ou erreur : on garde ce qui a été lu.
            if code != NO_ERROR {
                break;
            }
            let n = nombre as usize;
            if n == 0 || n * std::mem::size_of::<NETRESOURCEW>() > tampon.len() * 8 {
                break;
            }
            // SAFETY: WNetEnumResourceW a écrit `n` NETRESOURCEW au début du
            // tampon (taille vérifiée ci-dessus, alignement de u64), et les
            // chaînes qu'ils citent sont dans ce même tampon, vivant ici.
            let entrees =
                unsafe { std::slice::from_raw_parts(tampon.as_ptr().cast::<NETRESOURCEW>(), n) };
            for e in entrees {
                // SAFETY: pointeurs nuls ou chaînes terminées par un NUL écrites
                // par WNetEnumResourceW dans `tampon`.
                let (local, distant) =
                    unsafe { (lire_utf16(e.lpLocalName), lire_utf16(e.lpRemoteName)) };
                if let Some(distant) = distant {
                    resultat.push((local, distant));
                }
            }
        }
        resultat
    }

    /// Utilisateur d'une connexion (`WNetGetUserW`) par nom local (`Z:`) ou nom
    /// distant ; `None` en cas d'échec (ERROR_NOT_CONNECTED…).
    pub(super) fn utilisateur_wnet(nom: &str) -> Option<String> {
        let nom = vers_utf16(nom);
        let mut tampon = vec![0u16; 256];
        for _ in 0..2 {
            let mut taille = u32::try_from(tampon.len()).unwrap_or(u32::MAX);
            // SAFETY: `nom` est terminé par un NUL ; `tampon` est valide pour
            // `taille` u16 ; `taille` est un u32 valide en lecture/écriture.
            let code = unsafe { WNetGetUserW(nom.as_ptr(), tampon.as_mut_ptr(), &mut taille) };
            if code == NO_ERROR {
                let fin = tampon.iter().position(|&c| c == 0).unwrap_or(tampon.len());
                let u = String::from_utf16_lossy(&tampon[..fin]);
                return (!u.trim().is_empty()).then_some(u);
            }
            if code == ERROR_MORE_DATA && taille as usize > tampon.len() {
                tampon = vec![0u16; taille as usize];
                continue;
            }
            return None;
        }
        None
    }

    /// Tampon renvoyé par une fonction NetApi, libéré à la destruction.
    struct TamponNetApi(*mut u8);

    impl Drop for TamponNetApi {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: tampon alloué par NetUseGetInfo, libéré une seule fois.
                unsafe { NetApiBufferFree(self.0.cast_const().cast()) };
            }
        }
    }

    /// Entrée de la table des connexions SMB (`NetUseGetInfo`, niveau 2 : ce
    /// qu'affiche `net use`) pour ce nom : `None` si elle n'existe pas, sinon
    /// `Some(utilisateur)` (`DOMAINE\nom` ou `nom`, `None` si non renseigné).
    pub(super) fn connexion_smb(nom: &str) -> Option<Option<String>> {
        let nom = vers_utf16(nom);
        let mut brut: *mut u8 = std::ptr::null_mut();
        // SAFETY: serveur nul = machine locale ; `nom` est terminé par un NUL ;
        // `brut` est valide en écriture et reçoit un tampon NetApi (libéré par
        // `TamponNetApi`).
        let code = unsafe { NetUseGetInfo(std::ptr::null(), nom.as_ptr(), 2, &mut brut) };
        let tampon = TamponNetApi(brut);
        if code != NO_ERROR || tampon.0.is_null() {
            return None;
        }
        // SAFETY: au niveau 2, le tampon commence par un USE_INFO_2 dont les
        // chaînes, terminées par un NUL, sont dans le même tampon, vivant
        // jusqu'à la fin de la fonction (copiées avant sa libération).
        let (utilisateur, domaine) = unsafe {
            let info = &*tampon.0.cast::<USE_INFO_2>();
            (
                lire_utf16(info.ui2_username),
                lire_utf16(info.ui2_domainname),
            )
        };
        Some(match (domaine, utilisateur) {
            (Some(d), Some(u)) if !u.contains('\\') && !u.contains('@') => {
                Some(format!("{d}\\{u}"))
            }
            (_, u) => u,
        })
    }
}

#[cfg(windows)]
impl Connecteur for ConnecteurWindows {
    /// Énumère les connexions (`WNetOpenEnumW`) et interroge la table SMB
    /// (`NetUseGetInfo`) : une connexion trouvée par l'une OU l'autre existe.
    /// Utilisateur : `WNetGetUserW` sur le nom local s'il y en a un, sinon
    /// l'utilisateur de la table SMB, sinon `WNetGetUserW` sur le nom distant.
    fn connexion_existante(&self, racine: &str) -> Option<ConnexionExistante> {
        let enumerees: Vec<(Option<String>, String)> = wnet::connexions_enumerees()
            .into_iter()
            .filter(|(_, distant)| memes_racines(distant, racine))
            .collect();
        // Noms distants à interroger : la racine et l'orthographe enregistrée.
        let mut noms: Vec<&str> = vec![racine];
        for (_, distant) in &enumerees {
            if !noms.iter().any(|n| n == distant) {
                noms.push(distant);
            }
        }
        let smb: Vec<Option<String>> = noms.iter().filter_map(|n| wnet::connexion_smb(n)).collect();
        if enumerees.is_empty() && smb.is_empty() {
            return None;
        }
        let utilisateur = enumerees
            .iter()
            .filter_map(|(local, _)| local.as_deref())
            .find_map(wnet::utilisateur_wnet)
            .or_else(|| smb.iter().flatten().next().cloned())
            .or_else(|| noms.iter().find_map(|n| wnet::utilisateur_wnet(n)));
        Some(ConnexionExistante { utilisateur })
    }

    fn connecter(
        &self,
        racine: &str,
        identifiants: Option<(&str, &str)>,
    ) -> std::result::Result<(), CodeWin32> {
        use windows_sys::Win32::Foundation::NO_ERROR;
        use windows_sys::Win32::NetworkManagement::WNet::{
            WNetAddConnection2W, CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_DISK,
        };

        let mut nom = vers_utf16(racine);
        let ressource = NETRESOURCEW {
            dwScope: 0,
            dwType: RESOURCETYPE_DISK,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: nom.as_mut_ptr(),
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        let utilisateur = identifiants.map(|(u, _)| vers_utf16(u));
        let mot_de_passe = identifiants.map(|(_, m)| vers_utf16(m));
        let ptr_u = utilisateur
            .as_ref()
            .map_or(std::ptr::null(), |v| v.as_ptr());
        let ptr_m = mot_de_passe
            .as_ref()
            .map_or(std::ptr::null(), |v| v.as_ptr());
        // SAFETY: `ressource` ne cite que `nom`, vivant et terminé par un NUL, et
        // des pointeurs nuls permis (pas de lettre de lecteur, pas de fournisseur) ;
        // `ptr_u` et `ptr_m` sont nuls (identité courante) ou pointent des chaînes
        // UTF-16 terminées par un NUL, vivantes pendant l'appel. CONNECT_TEMPORARY :
        // jamais CONNECT_UPDATE_PROFILE.
        let code = unsafe { WNetAddConnection2W(&ressource, ptr_m, ptr_u, CONNECT_TEMPORARY) };
        if code == NO_ERROR {
            Ok(())
        } else {
            Err(code)
        }
    }

    fn deconnecter(&self, racine: &str) -> std::result::Result<(), CodeWin32> {
        use windows_sys::Win32::Foundation::NO_ERROR;
        use windows_sys::Win32::NetworkManagement::WNet::WNetCancelConnection2W;

        let nom = vers_utf16(racine);
        // SAFETY: `nom` est terminé par un NUL ; drapeaux 0 (rien n'est écrit dans
        // le profil) et fforce = FALSE : pas de déconnexion forcée.
        let code = unsafe { WNetCancelConnection2W(nom.as_ptr(), 0, 0) };
        if code == NO_ERROR {
            Ok(())
        } else {
            Err(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conseil_selon_nom_ou_adresse_ip() {
        assert!(conseil_autre_nom(r"\\127.0.0.1\sr_test").contains("nom de la machine"));
        assert!(conseil_autre_nom(r"\\[::1]\p").contains("nom de la machine"));
        assert!(conseil_autre_nom(r"\\nas\save").contains("adresse IP"));
        assert!(conseil_autre_nom("//nas/save").contains("adresse IP"));
    }
    use crate::profil::Mode;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Faux réseau : partages joignables avec leurs comptes, journal des appels.
    #[derive(Default)]
    struct Faux {
        /// partage (minuscules) -> utilisateur de la connexion ouverte (`None` :
        /// connexion dont l'utilisateur n'est pas identifiable).
        ouvertes: Mutex<BTreeMap<String, Option<String>>>,
        /// partage (minuscules) -> comptes acceptés (utilisateur, mot de passe).
        /// `*` = l'identité courante.
        comptes: Mutex<BTreeMap<String, Vec<(String, String)>>>,
        appels: Mutex<Vec<String>>,
        /// Fermeture impossible (fichiers ouverts).
        deconnexion_refusee: bool,
    }

    const COURANTE: &str = "*";

    impl Faux {
        fn avec(partage: &str, comptes: &[(&str, &str)]) -> Arc<Faux> {
            let f = Faux::default();
            f.comptes.lock().unwrap().insert(
                partage.to_lowercase(),
                comptes
                    .iter()
                    .map(|(u, m)| (u.to_string(), m.to_string()))
                    .collect(),
            );
            Arc::new(f)
        }
        fn ouvrir_deja(&self, partage: &str, utilisateur: &str) {
            self.ouvertes
                .lock()
                .unwrap()
                .insert(partage.to_lowercase(), Some(utilisateur.to_string()));
        }
        /// Connexion existante dont l'utilisateur n'est pas identifiable (cas
        /// de la recette R-47 : `net use \\hote\partage` sans lettre).
        fn ouvrir_deja_inconnu(&self, partage: &str) {
            self.ouvertes
                .lock()
                .unwrap()
                .insert(partage.to_lowercase(), None);
        }
        fn existe(&self, partage: &str) -> bool {
            self.ouvertes
                .lock()
                .unwrap()
                .contains_key(&partage.to_lowercase())
        }
        fn appels(&self) -> Vec<String> {
            self.appels.lock().unwrap().clone()
        }
        fn nb_ouvertes(&self) -> usize {
            self.ouvertes.lock().unwrap().len()
        }
        fn utilisateur_ouvert(&self, partage: &str) -> Option<String> {
            self.ouvertes
                .lock()
                .unwrap()
                .get(&partage.to_lowercase())
                .cloned()
                .flatten()
        }
    }

    impl Connecteur for Faux {
        fn connexion_existante(&self, racine: &str) -> Option<ConnexionExistante> {
            self.appels.lock().unwrap().push(format!("existe {racine}"));
            self.ouvertes
                .lock()
                .unwrap()
                .get(&racine.to_lowercase())
                .map(|u| ConnexionExistante {
                    utilisateur: u.clone(),
                })
        }
        fn connecter(
            &self,
            racine: &str,
            identifiants: Option<(&str, &str)>,
        ) -> std::result::Result<(), CodeWin32> {
            let cle = racine.to_lowercase();
            // Jamais de mot de passe dans le journal des appels.
            self.appels.lock().unwrap().push(match identifiants {
                Some((u, _)) => format!("connecter {racine} {u}"),
                None => format!("connecter {racine} {COURANTE}"),
            });
            let comptes = self.comptes.lock().unwrap();
            let Some(acceptes) = comptes.get(&cle) else {
                return Err(ERREUR_NOM_RESEAU_INTROUVABLE);
            };
            let (u, m) = identifiants.unwrap_or((COURANTE, ""));
            let mut ouvertes = self.ouvertes.lock().unwrap();
            if let Some(existant) = ouvertes.get(&cle) {
                // Utilisateur inconnu : comme observé sous Windows (R-47),
                // l'ajout réussit en partageant l'entrée existante.
                if let Some(existant) = existant {
                    if !existant.eq_ignore_ascii_case(u) && u != COURANTE {
                        return Err(ERREUR_CONFLIT_IDENTIFIANTS);
                    }
                }
                return Ok(());
            }
            if acceptes.iter().any(|(au, am)| au == u && am == m) {
                ouvertes.insert(cle, Some(u.to_string()));
                Ok(())
            } else {
                Err(ERREUR_IDENTIFIANTS_REFUSES)
            }
        }
        fn deconnecter(&self, racine: &str) -> std::result::Result<(), CodeWin32> {
            self.appels
                .lock()
                .unwrap()
                .push(format!("deconnecter {racine}"));
            if self.deconnexion_refusee {
                return Err(2401);
            }
            self.ouvertes.lock().unwrap().remove(&racine.to_lowercase());
            Ok(())
        }
    }

    const R: &str = "\\\\srv\\partage";

    fn dyn_(f: &Arc<Faux>) -> Arc<dyn Connecteur> {
        f.clone()
    }

    fn secret() -> Secret {
        Secret::nouveau("alice", "mdp-tres-secret")
    }

    fn lancer(
        f: &Arc<Faux>,
        o: ConnexionReseau,
        s: Option<&Secret>,
    ) -> (Result<Option<Connexion>>, String) {
        let mut j = Journal::new();
        let r = connecter_racine(&dyn_(f), R, &o, s, &mut j);
        (r, j.contenu())
    }

    #[test]
    fn identite_courante_d_abord_par_defaut() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let (r, journal) = lancer(&f, ConnexionReseau::default(), Some(&secret()));
        let connexion = r.unwrap();
        assert!(connexion.is_some());
        assert_eq!(
            f.appels(),
            vec![format!("existe {R}"), format!("connecter {R} *")]
        );
        assert!(journal.contains("identité Windows courante"));
    }

    #[test]
    fn repli_sur_l_identifiant_si_la_courante_echoue() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        let (r, journal) = lancer(&f, ConnexionReseau::default(), Some(&secret()));
        let connexion = r.unwrap();
        assert!(connexion.is_some());
        assert_eq!(
            f.appels(),
            vec![
                format!("existe {R}"),
                format!("connecter {R} *"),
                format!("connecter {R} alice")
            ]
        );
        assert_eq!(f.utilisateur_ouvert(R).as_deref(), Some("alice"));
        assert!(journal.contains("utilisateur alice"));
        assert!(!journal.contains("mdp-tres-secret"));
    }

    #[test]
    fn identifiant_d_abord_puis_repli() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret"), (COURANTE, "")]);
        let o = ConnexionReseau {
            identifiant_d_abord: true,
            ..Default::default()
        };
        let (r, _) = lancer(&f, o.clone(), Some(&secret()));
        let connexion = r.unwrap();
        assert!(connexion.is_some());
        assert_eq!(f.appels().last().unwrap(), &format!("connecter {R} alice"));
        assert_eq!(f.appels().len(), 2, "pas d'essai de l'identité courante");

        // Mauvais mot de passe : repli sur l'identité courante.
        let f = Faux::avec(R, &[("alice", "autre"), (COURANTE, "")]);
        let (r, _) = lancer(&f, o, Some(&secret()));
        let connexion = r.unwrap();
        assert!(connexion.is_some());
        assert_eq!(f.utilisateur_ouvert(R).as_deref(), Some(COURANTE));
        assert_eq!(f.appels().len(), 3);
    }

    #[test]
    fn identite_courante_interdite() {
        let o = ConnexionReseau {
            sans_identite_courante: true,
            ..Default::default()
        };
        // Identifiant refusé : aucun repli sur l'identité courante.
        let f = Faux::avec(R, &[("alice", "autre"), (COURANTE, "")]);
        let (r, _) = lancer(&f, o.clone(), Some(&secret()));
        let e = r.unwrap_err().to_string();
        assert!(
            e.contains("identifiants refusés") && e.contains("alice"),
            "{e}"
        );
        assert!(!e.contains("mdp-tres-secret"));
        assert!(!f.appels().iter().any(|a| a.ends_with(" *")));
        assert_eq!(f.nb_ouvertes(), 0);
        // Sans identifiant configuré, l'identité courante reste la seule option.
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let (r, _) = lancer(&f, o, None);
        assert!(r.unwrap().is_some());
    }

    #[test]
    fn echec_total_nomme_les_deux_essais_sans_mot_de_passe() {
        let f = Faux::avec(R, &[("bob", "x")]);
        let (r, journal) = lancer(&f, ConnexionReseau::default(), Some(&secret()));
        let e = r.unwrap_err().to_string();
        assert!(
            e.contains("identité Windows courante") && e.contains("« alice »"),
            "{e}"
        );
        assert!(e.contains("[code 1326]"));
        assert!(!e.contains("mdp-tres-secret") && !journal.contains("mdp-tres-secret"));
    }

    #[test]
    fn connexion_existante_reutilisee_sans_identifiant() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        f.ouvrir_deja(R, "DOM\\moi");
        let (r, journal) = lancer(&f, ConnexionReseau::default(), None);
        assert!(r.unwrap().is_none(), "rien à fermer : on ne l'a pas créée");
        assert_eq!(f.appels(), vec![format!("existe {R}")]);
        assert!(journal.contains("réutilisée"));
        assert_eq!(f.nb_ouvertes(), 1);
    }

    #[test]
    fn ne_pas_deconnecter_meme_utilisateur_reutilise() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja(R, "DOM\\Alice");
        let o = ConnexionReseau {
            ne_pas_deconnecter: true,
            ..Default::default()
        };
        let (r, _) = lancer(&f, o, Some(&secret()));
        assert!(r.unwrap().is_none());
        assert_eq!(f.appels(), vec![format!("existe {R}")]);
    }

    /// Erreur attendue : message clair, utilisateur existant cité, jamais de
    /// mot de passe, connexion existante intacte et aucun `deconnecter`.
    fn verifier_refus(f: &Faux, e: &str) {
        assert!(
            e.contains("déjà connecté sous un autre utilisateur")
                && e.contains("« bob »")
                && e.contains("ne ferme pas une connexion qu'il n'a pas ouverte")
                && e.contains(&format!("net use {R} /delete"))
                && e.contains("adresse IP"),
            "{e}"
        );
        assert!(!e.contains("mdp-tres-secret"));
        assert_eq!(f.appels(), vec![format!("existe {R}")]);
        assert_eq!(f.utilisateur_ouvert(R).as_deref(), Some("bob"));
    }

    #[test]
    fn autre_utilisateur_jamais_ferme_avec_ou_sans_ne_pas_deconnecter() {
        for ne_pas_deconnecter in [true, false] {
            let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
            f.ouvrir_deja(R, "bob");
            let o = ConnexionReseau {
                ne_pas_deconnecter,
                ..Default::default()
            };
            let (r, _) = lancer(&f, o, Some(&secret()));
            verifier_refus(&f, &r.unwrap_err().to_string());
        }
    }

    #[test]
    fn meme_utilisateur_reutilise_sans_ne_pas_deconnecter() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja(R, "DOM\\Alice");
        let (r, journal) = lancer(&f, ConnexionReseau::default(), Some(&secret()));
        assert!(r.unwrap().is_none());
        assert_eq!(f.appels(), vec![format!("existe {R}")]);
        assert!(journal.contains("réutilisée"));
    }

    #[test]
    fn profil_autre_utilisateur_erreur_sans_rien_fermer() {
        let mut p = profil_reseau("g", "\\\\srv\\partage\\d");
        p.reseau.droite = Some(ConnexionReseau {
            identifiant: "nas".into(),
            ne_pas_deconnecter: true,
            ..Default::default()
        });
        let c = coffre();
        let o = OptionsLancement::default();
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja(R, "bob");
        let e =
            connecter_profil_avec(&p, Some(&c), &o, &mut Journal::new(), &dyn_(&f)).unwrap_err();
        assert!(matches!(e, Erreur::Reseau(_)), "{e:?}");
        verifier_refus(&f, &e.to_string());
    }

    #[test]
    fn existante_et_sans_identite_courante_meme_refus() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja(R, "bob");
        let o = ConnexionReseau {
            sans_identite_courante: true,
            ..Default::default()
        };
        let (r, _) = lancer(&f, o, Some(&secret()));
        verifier_refus(&f, &r.unwrap_err().to_string());
    }

    /// R-47 : connexion existante (sans lettre) dont l'utilisateur n'est pas
    /// identifiable, identifiant configuré : refus clair, aucun `connecter`, aucun
    /// `deconnecter`, la connexion existante reste en place.
    #[test]
    fn existante_utilisateur_inconnu_avec_identifiant_refusee_sans_rien_fermer() {
        for (identifiant_d_abord, sans_identite_courante, ne_pas_deconnecter) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (false, false, true),
        ] {
            let f = Faux::avec(R, &[("alice", "mdp-tres-secret"), (COURANTE, "")]);
            f.ouvrir_deja_inconnu(R);
            let o = ConnexionReseau {
                identifiant_d_abord,
                sans_identite_courante,
                ne_pas_deconnecter,
                ..Default::default()
            };
            let (r, journal) = lancer(&f, o, Some(&secret()));
            let e = r.unwrap_err().to_string();
            assert!(
                e.contains(&format!(
                    "{R} est déjà connecté (utilisateur non identifiable"
                )) && e.contains("ne ferme pas une connexion qu'il n'a pas ouverte")
                    && e.contains(&format!("net use {R} /delete")),
                "{e}"
            );
            assert!(!e.contains("mdp-tres-secret") && !journal.contains("mdp-tres-secret"));
            assert_eq!(f.appels(), vec![format!("existe {R}")]);
            assert!(f.existe(R), "la connexion existante est intacte");
        }
    }

    #[test]
    fn existante_utilisateur_inconnu_sans_identifiant_reutilisee_sans_fermer() {
        for sans_identite_courante in [false, true] {
            let f = Faux::avec(R, &[(COURANTE, "")]);
            f.ouvrir_deja_inconnu(R);
            let o = ConnexionReseau {
                sans_identite_courante,
                ..Default::default()
            };
            let (r, journal) = lancer(&f, o, None);
            assert!(r.unwrap().is_none(), "rien à fermer : on ne l'a pas créée");
            assert_eq!(f.appels(), vec![format!("existe {R}")]);
            assert!(
                journal.contains("réutilisée (utilisateur non identifiable)"),
                "{journal}"
            );
            assert!(f.existe(R));
        }
    }

    /// Profil complet (comme la recette R-47) : erreur, connexion intacte et
    /// aucun `deconnecter`, même après destruction du résultat.
    #[test]
    fn profil_existante_utilisateur_inconnu_rien_ferme() {
        let mut p = profil_reseau("g", "\\\\SRV\\Partage\\d");
        p.reseau.droite = Some(ConnexionReseau {
            identifiant: "nas".into(),
            identifiant_d_abord: true,
            ..Default::default()
        });
        let c = coffre();
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja_inconnu(R);
        let r = connecter_profil_avec(
            &p,
            Some(&c),
            &OptionsLancement::default(),
            &mut Journal::new(),
            &dyn_(&f),
        );
        let e = r.unwrap_err();
        assert!(matches!(e, Erreur::Reseau(_)), "{e:?}");
        assert!(f.existe(R));
        assert!(!f.appels().iter().any(|a| a.starts_with("deconnecter")));
        assert!(!f.appels().iter().any(|a| a.starts_with("connecter")));
    }

    /// Même utilisateur, connexion existante : réutilisée et jamais fermée, même
    /// si le résultat est détruit.
    #[test]
    fn existante_meme_utilisateur_jamais_fermee_a_la_destruction() {
        let mut p = profil_reseau("g", "\\\\srv\\partage\\d");
        p.reseau.droite = section("nas");
        let c = coffre();
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        f.ouvrir_deja(R, "PC\\alice");
        let v = connecter_profil_avec(
            &p,
            Some(&c),
            &OptionsLancement::default(),
            &mut Journal::new(),
            &dyn_(&f),
        )
        .unwrap();
        assert!(v.is_empty());
        drop(v);
        assert_eq!(f.utilisateur_ouvert(R).as_deref(), Some("PC\\alice"));
        assert_eq!(f.appels(), vec![format!("existe {R}")]);
    }

    #[test]
    fn comparaison_des_racines() {
        assert!(memes_racines("\\\\SRV\\Partage", "\\\\srv\\partage"));
        assert!(memes_racines("\\\\srv\\partage\\", "//srv/partage"));
        assert!(memes_racines(
            " \\\\127.0.0.1\\sr_test ",
            "\\\\127.0.0.1\\SR_TEST"
        ));
        assert!(!memes_racines("\\\\srv\\partage", "\\\\srv\\partage2"));
        assert!(!memes_racines("\\\\localhost\\x", "\\\\127.0.0.1\\x"));
        assert!(!memes_racines("\\\\srv\\IPC$", "\\\\srv\\partage"));
    }

    #[test]
    fn ne_pas_deconnecter_garde_la_connexion_creee() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let o = ConnexionReseau {
            ne_pas_deconnecter: true,
            ..Default::default()
        };
        let (r, journal) = lancer(&f, o, None);
        assert!(r.unwrap().is_none());
        assert_eq!(f.nb_ouvertes(), 1, "laissée ouverte");
        assert!(journal.contains("laissée ouverte"));
    }

    #[test]
    fn la_destruction_deconnecte_seulement_ce_qui_a_ete_cree() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let (r, _) = lancer(&f, ConnexionReseau::default(), None);
        let c = r.unwrap().unwrap();
        assert_eq!(c.racine, R);
        assert_eq!(f.nb_ouvertes(), 1);
        drop(c);
        assert_eq!(f.nb_ouvertes(), 0);
        assert_eq!(f.appels().last().unwrap(), &format!("deconnecter {R}"));
    }

    #[test]
    fn deconnexion_garantie_meme_en_cas_de_panique() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let (r, _) = lancer(&f, ConnexionReseau::default(), None);
        let c = r.unwrap().unwrap();
        let resultat = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _garde = c;
            panic!("panne simulée");
        }));
        assert!(resultat.is_err());
        assert_eq!(f.nb_ouvertes(), 0);
    }

    #[test]
    fn deconnexion_refusee_ne_panique_pas() {
        let faux = Faux {
            deconnexion_refusee: true,
            ..Faux::default()
        };
        faux.comptes
            .lock()
            .unwrap()
            .insert(R.to_lowercase(), vec![(COURANTE.into(), String::new())]);
        let f = Arc::new(faux);
        let (r, _) = lancer(&f, ConnexionReseau::default(), None);
        drop(r.unwrap().unwrap());
        assert_eq!(f.nb_ouvertes(), 1, "fichiers ouverts : Windows libérera");
    }

    #[test]
    fn messages_par_code() {
        let m = message_win32(1326);
        assert!(m.contains("identifiants refusés"));
        let m = message_win32(1219);
        assert!(m.contains("autre utilisateur") && m.contains("\\\\IP\\partage"));
        assert!(message_win32(53).contains("introuvable"));
        assert!(message_win32(67).contains("introuvable"));
        assert!(message_win32(5).contains("accès refusé"));
        assert!(message_win32(99_999).contains("99999"));
    }

    #[test]
    fn comparaison_des_utilisateurs() {
        assert!(memes_utilisateurs("alice", "ALICE"));
        assert!(memes_utilisateurs("DOM\\alice", "alice"));
        assert!(memes_utilisateurs("alice", "PC\\Alice"));
        assert!(memes_utilisateurs("DOM\\alice", "dom\\ALICE"));
        assert!(!memes_utilisateurs("DOM\\alice", "AUTRE\\alice"));
        assert!(!memes_utilisateurs("alice", "bob"));
        assert!(!memes_utilisateurs("alice", "alice2"));
    }

    // --- connecter_profil_avec ---

    fn profil_reseau(g: &str, d: &str) -> Profil {
        Profil::nouveau("t", g, d, Mode::Sauvegarde)
    }

    fn coffre() -> Coffre {
        let mut c = Coffre::en_memoire();
        c.definir("nas", secret()).unwrap();
        c.definir("sans-utilisateur", Secret::nouveau("", "x"))
            .unwrap();
        c
    }

    fn section(nom: &str) -> Option<ConnexionReseau> {
        Some(ConnexionReseau {
            identifiant: nom.into(),
            ..Default::default()
        })
    }

    #[test]
    fn profil_sans_section_ne_touche_pas_au_reseau() {
        let f = Faux::avec(R, &[]);
        let mut j = Journal::new();
        let v = connecter_profil_avec(
            &profil_reseau("g", "d"),
            None,
            &OptionsLancement::default(),
            &mut j,
            &dyn_(&f),
        )
        .unwrap();
        assert!(v.is_empty() && f.appels().is_empty());
    }

    #[test]
    fn secret_introuvable_arrete_tout_avant_toute_connexion() {
        let f = Faux::avec(R, &[(COURANTE, ""), ("alice", "mdp-tres-secret")]);
        let mut p = profil_reseau("\\\\srv\\partage\\g", "\\\\srv\\partage\\d");
        p.reseau.gauche = section("nas");
        p.reseau.droite = section("absent");
        let mut j = Journal::new();
        let c = coffre();
        let e = connecter_profil_avec(
            &p,
            Some(&c),
            &OptionsLancement::default(),
            &mut j,
            &dyn_(&f),
        )
        .unwrap_err();
        assert!(matches!(e, Erreur::Secret(_)), "{e:?}");
        assert!(e.to_string().contains("absent") && e.to_string().contains("introuvable"));
        assert!(
            f.appels().is_empty(),
            "aucune connexion avant la validation"
        );
        // Sans coffre du tout.
        let e = connecter_profil_avec(&p, None, &OptionsLancement::default(), &mut j, &dyn_(&f))
            .unwrap_err();
        assert!(e.to_string().contains("aucun coffre"));
        // Secret sans identifiant.
        p.reseau.droite = section("sans-utilisateur");
        let e = connecter_profil_avec(
            &p,
            Some(&c),
            &OptionsLancement::default(),
            &mut j,
            &dyn_(&f),
        )
        .unwrap_err();
        assert!(e.to_string().contains("pas d'identifiant utilisateur"));
        assert!(f.appels().is_empty());
    }

    #[test]
    fn section_sur_chemin_local_refusee() {
        let f = Faux::avec(R, &[]);
        let mut p = profil_reseau("g", "d");
        p.reseau.droite = Some(ConnexionReseau::default());
        let mut j = Journal::new();
        let e = connecter_profil_avec(&p, None, &OptionsLancement::default(), &mut j, &dyn_(&f))
            .unwrap_err();
        assert!(matches!(e, Erreur::Reseau(_)));
        assert!(e.to_string().contains("reseau.droite"));
    }

    #[test]
    fn deux_cotes_meme_partage_une_seule_connexion() {
        let f = Faux::avec(R, &[("alice", "mdp-tres-secret")]);
        let mut p = profil_reseau("\\\\SRV\\Partage\\g", "\\\\srv\\partage\\d");
        p.reseau.gauche = section("nas");
        p.reseau.droite = section("nas");
        let mut j = Journal::new();
        let c = coffre();
        let v = connecter_profil_avec(
            &p,
            Some(&c),
            &OptionsLancement::default(),
            &mut j,
            &dyn_(&f),
        )
        .unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(
            f.appels()
                .iter()
                .filter(|a| a.starts_with("connecter"))
                .count(),
            2,
            "courante puis identifiant, une seule fois"
        );
        drop(v);
        assert_eq!(f.nb_ouvertes(), 0);
    }

    #[test]
    fn echec_du_second_partage_ferme_le_premier() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let mut p = profil_reseau("\\\\srv\\partage\\g", "\\\\autre\\partage\\d");
        p.reseau.gauche = Some(ConnexionReseau::default());
        p.reseau.droite = Some(ConnexionReseau::default());
        let mut j = Journal::new();
        let e = connecter_profil_avec(&p, None, &OptionsLancement::default(), &mut j, &dyn_(&f))
            .unwrap_err();
        assert!(e.to_string().contains("\\\\autre\\partage"), "{e}");
        assert_eq!(f.nb_ouvertes(), 0, "le premier partage est refermé");
    }

    #[test]
    fn confinement_mcp_seulement_sous_racine_reseau() {
        let f = Faux::avec(R, &[(COURANTE, "")]);
        let mut p = profil_reseau("g", "\\\\srv\\partage\\d");
        p.reseau.droite = Some(ConnexionReseau::default());
        let mut j = Journal::new();
        let mut o = OptionsLancement {
            confinement: Some(std::path::PathBuf::from("/racine")),
            ..Default::default()
        };
        let e = connecter_profil_avec(&p, None, &o, &mut j, &dyn_(&f)).unwrap_err();
        assert!(e.to_string().contains("--racine-reseau"), "{e}");
        assert!(f.appels().is_empty());
        o.racines_reseau = vec!["\\\\autre\\x".into()];
        assert!(connecter_profil_avec(&p, None, &o, &mut j, &dyn_(&f)).is_err());
        o.racines_reseau.push("\\\\SRV\\PARTAGE".into());
        assert_eq!(
            connecter_profil_avec(&p, None, &o, &mut j, &dyn_(&f))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn connecteur_du_systeme_hors_windows_refuse_proprement() {
        // Hors Windows : section sur chemin UNC => erreur claire, aucune panique.
        #[cfg(not(windows))]
        {
            let mut p = profil_reseau("g", "\\\\srv\\partage\\d");
            p.reseau.droite = Some(ConnexionReseau::default());
            let mut j = Journal::new();
            let e = connecter_profil(&p, None, &OptionsLancement::default(), &mut j).unwrap_err();
            assert!(matches!(e, Erreur::Reseau(_)));
            assert!(e.to_string().contains("aucun réseau"), "{e}");
        }
    }

    #[test]
    fn utf16_termine_par_nul_sans_reallocation() {
        let v = vers_utf16("mdp-é€😀");
        let attendu: Vec<u16> = "mdp-é€😀".encode_utf16().chain([0]).collect();
        assert_eq!(*v, attendu);
        // Capacité exacte : le tampon n'a jamais été réalloué.
        assert_eq!(v.capacity(), attendu.len());
        assert_eq!(*vers_utf16(""), vec![0u16]);
    }

    #[test]
    fn racines_unc() {
        assert_eq!(
            racine_unc("\\\\nas\\save\\d\\f").as_deref(),
            Some("\\\\nas\\save")
        );
        assert_eq!(racine_unc("//nas/save").as_deref(), Some("\\\\nas\\save"));
        assert_eq!(
            racine_unc("\\\\?\\UNC\\nas\\save\\x").as_deref(),
            Some("\\\\nas\\save")
        );
        assert_eq!(
            racine_unc("\\\\?\\unc\\nas\\save").as_deref(),
            Some("\\\\nas\\save")
        );
    }

    #[test]
    fn pas_unc() {
        for t in [
            "C:\\a",
            "a\\b",
            "\\\\nas",
            "\\\\nas\\",
            "\\\\\\save",
            "\\\\?\\C:\\a",
            "\\\\.\\pipe\\x",
            "",
            "/usr/bin",
        ] {
            assert_eq!(racine_unc(t), None, "{t}");
        }
    }
}
