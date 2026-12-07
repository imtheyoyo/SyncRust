//! Sécurité NTFS : lecture et écriture des descripteurs, empreinte normalisée,
//! déclassement des composants selon les privilèges.
//!
//! Noyau PUR (testé sous Linux) : [`normaliser_sddl`], [`analyser_sddl`],
//! [`aliaser_sid`], [`degrader`], [`construire_dacl`]. Les appels système
//! (`GetNamedSecurityInfoW` / `SetNamedSecurityInfoW`) sont dans
//! `securite_win.rs`, vérifié par la CI Windows.
//!
//! Invariants (plan v0.3 §3.1) :
//! - la sécurité est appliquée au temporaire AVANT le renommage ;
//! - un échec de DACL sur un fichier laisse la destination inchangée (erreur) ;
//! - un système de fichiers sans ACL persistantes, ou un premier
//!   `ERROR_NOT_SUPPORTED`/`ERROR_INVALID_FUNCTION`, donne UN avertissement et
//!   désactive la copie pour la suite de l'exécution ;
//! - propriétaire, groupe ou SACL sans le privilège : déclassement avec UN
//!   avertissement, puis DACL seule ;
//! - jamais d'ACL modifiée sur les racines, ni sur la source en
//!   sauvegarde/miroir ;
//! - héritage : on copie les ACE explicites et le drapeau « protégé » ; les ACE
//!   héritées sont recalculées par le système et ignorées dans l'empreinte.

use crate::privileges::{GardePrivileges, Privilege};
use crate::profil::Profil;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
#[path = "securite_win.rs"]
mod imp;

/// Composants de sécurité copiés ou comparés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Composants {
    pub proprietaire: bool,
    pub groupe: bool,
    pub dacl: bool,
    pub sacl: bool,
}

impl Composants {
    /// Aucun composant demandé.
    pub fn est_vide(&self) -> bool {
        !(self.proprietaire || self.groupe || self.dacl || self.sacl)
    }
}

/// État partagé entre les copies d'une exécution (désactivation tardive).
#[derive(Debug, Default)]
struct EtatPartage {
    desactive: AtomicBool,
    avertissements: Mutex<Vec<String>>,
}

/// Capacités de sécurité du processus pour une exécution (résultat de
/// [`preparer`]).
#[derive(Debug, Clone, Default)]
pub struct Capacites {
    /// La sécurité est-elle copiée pendant cette exécution ?
    pub actif: bool,
    /// Composants effectivement copiés (après déclassement).
    pub composants: Composants,
    /// Avertissements de préparation (déclassement, système de fichiers sans
    /// ACL…), à reporter dans le journal et le rapport par le moteur.
    pub avertissements: Vec<String>,
    partage: Arc<EtatPartage>,
    /// Privilèges activés pour la copie : tenus pendant toute l'exécution
    /// (partagée entre les copies de `Capacites`), rétablis quand la dernière
    /// copie est détruite.
    _garde: Option<Arc<GardePrivileges>>,
}

impl PartialEq for Capacites {
    fn eq(&self, autre: &Self) -> bool {
        self.actif == autre.actif
            && self.composants == autre.composants
            && self.avertissements == autre.avertissements
    }
}

impl Eq for Capacites {}

impl Capacites {
    /// Aucune copie de sécurité (comportement v0.2).
    pub fn inactives() -> Self {
        Capacites::default()
    }

    /// La copie a-t-elle été désactivée en cours d'exécution (premier
    /// `ERROR_NOT_SUPPORTED` ou `ERROR_INVALID_FUNCTION`) ?
    pub fn desactivee(&self) -> bool {
        self.partage.desactive.load(Ordering::SeqCst)
    }

    /// Désactive la copie pour la suite de l'exécution ; `avertissement` n'est
    /// enregistré que pour le PREMIER appel (un seul avertissement).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn desactiver(&self, avertissement: String) {
        if !self.partage.desactive.swap(true, Ordering::SeqCst) {
            if let Ok(mut v) = self.partage.avertissements.lock() {
                v.push(avertissement);
            }
        }
    }

    /// Retire et renvoie les avertissements apparus pendant l'exécution
    /// (désactivation tardive). À reporter dans le journal et le rapport.
    pub fn prendre_avertissements_tardifs(&self) -> Vec<String> {
        self.partage
            .avertissements
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Noyau pur : SDDL
// ---------------------------------------------------------------------------

/// Section d'un descripteur (DACL ou SACL) : drapeaux puis ACE (texte entre
/// parenthèses, sans elles).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Section {
    drapeaux: String,
    aces: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Descripteur {
    proprietaire: Option<String>,
    groupe: Option<String>,
    dacl: Option<Section>,
    sacl: Option<Section>,
}

/// Découpe une section « drapeaux (ace)(ace)… » en respectant les parenthèses
/// imbriquées (ACE conditionnelles).
fn lire_section(texte: &str) -> Section {
    let mut s = Section::default();
    let mut profondeur = 0usize;
    let mut courant = String::new();
    for c in texte.chars() {
        match c {
            '(' => {
                if profondeur > 0 {
                    courant.push(c);
                }
                profondeur += 1;
            }
            ')' if profondeur > 0 => {
                profondeur -= 1;
                if profondeur == 0 {
                    s.aces.push(std::mem::take(&mut courant));
                } else {
                    courant.push(c);
                }
            }
            _ if profondeur > 0 => courant.push(c),
            _ => s.drapeaux.push(c),
        }
    }
    s
}

fn lire_descripteur(sddl: &str) -> Descripteur {
    let mut d = Descripteur::default();
    let car: Vec<char> = sddl.chars().collect();
    // Positions des marqueurs de section hors parenthèses.
    let mut marqueurs: Vec<(usize, char)> = Vec::new();
    let mut profondeur = 0usize;
    for (i, &c) in car.iter().enumerate() {
        match c {
            '(' => profondeur += 1,
            ')' => profondeur = profondeur.saturating_sub(1),
            'O' | 'G' | 'D' | 'S' if profondeur == 0 && car.get(i + 1) == Some(&':') => {
                marqueurs.push((i, c));
            }
            _ => {}
        }
    }
    for (n, &(debut, lettre)) in marqueurs.iter().enumerate() {
        let fin = marqueurs.get(n + 1).map_or(car.len(), |m| m.0);
        let contenu: String = car[debut + 2..fin].iter().collect();
        match lettre {
            'O' => d.proprietaire = Some(contenu),
            'G' => d.groupe = Some(contenu),
            'D' => d.dacl = Some(lire_section(&contenu)),
            _ => d.sacl = Some(lire_section(&contenu)),
        }
    }
    d
}

/// Une ACE (champs séparés par `;` hors parenthèses) est-elle héritée (drapeau
/// `ID`) ? Le deuxième champ est la suite des drapeaux, par groupes de deux
/// lettres.
fn ace_heritee(ace: &str) -> bool {
    drapeaux_ace(ace).as_bytes().chunks(2).any(|c| c == b"ID")
}

fn champs_ace(ace: &str) -> Vec<String> {
    let mut champs = Vec::new();
    let mut courant = String::new();
    let mut profondeur = 0usize;
    for c in ace.chars() {
        match c {
            '(' => {
                profondeur += 1;
                courant.push(c);
            }
            ')' => {
                profondeur = profondeur.saturating_sub(1);
                courant.push(c);
            }
            ';' if profondeur == 0 => champs.push(std::mem::take(&mut courant)),
            _ => courant.push(c),
        }
    }
    champs.push(courant);
    champs
}

fn drapeaux_ace(ace: &str) -> String {
    champs_ace(ace).get(1).cloned().unwrap_or_default()
}

/// Retire des drapeaux de section les marques d'héritage automatique (`AI`,
/// `AR`) ; garde `P` (protégé) et `NO_ACCESS_CONTROL`.
fn nettoyer_drapeaux(drapeaux: &str) -> String {
    let mut sortie = String::new();
    let mut reste = drapeaux;
    while !reste.is_empty() {
        if let Some(r) = reste.strip_prefix("NO_ACCESS_CONTROL") {
            sortie.push_str("NO_ACCESS_CONTROL");
            reste = r;
        } else if let Some(r) = reste
            .strip_prefix("AI")
            .or_else(|| reste.strip_prefix("AR"))
        {
            reste = r;
        } else {
            let mut it = reste.chars();
            if let Some(c) = it.next() {
                sortie.push(c);
            }
            reste = it.as_str();
        }
    }
    sortie
}

/// Normalise un SDDL pour la comparaison (fonction pure) : ne garde que les
/// composants demandés, retire les ACE héritées (drapeau `ID`) et les marques
/// `AI`/`AR`, garde l'ordre des ACE et le drapeau protégé `P`. L'ordre de sortie
/// est toujours propriétaire, groupe, DACL, SACL.
pub fn normaliser_sddl(sddl: &str, c: Composants) -> String {
    let d = lire_descripteur(sddl);
    let mut sortie = String::new();
    if let (true, Some(o)) = (c.proprietaire, &d.proprietaire) {
        sortie.push_str("O:");
        sortie.push_str(o);
    }
    if let (true, Some(g)) = (c.groupe, &d.groupe) {
        sortie.push_str("G:");
        sortie.push_str(g);
    }
    for (actif, lettre, section) in [(c.dacl, "D:", &d.dacl), (c.sacl, "S:", &d.sacl)] {
        if let (true, Some(s)) = (actif, section) {
            sortie.push_str(lettre);
            sortie.push_str(&nettoyer_drapeaux(&s.drapeaux));
            for ace in s.aces.iter().filter(|a| !ace_heritee(a)) {
                sortie.push('(');
                sortie.push_str(ace);
                sortie.push(')');
            }
        }
    }
    sortie
}

/// Empreinte de 64 bits d'un SDDL normalisé (hachage stable, indépendant de la
/// version de Rust).
pub fn empreinte_sddl(sddl: &str, c: Composants) -> u64 {
    let h = blake3::hash(normaliser_sddl(sddl, c).as_bytes());
    let o = h.as_bytes();
    u64::from_le_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]])
}

/// Une ACE lue dans un descripteur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    /// `A` (autoriser), `D` (refuser), `AU` (audit)…
    pub type_ace: String,
    /// Drapeaux d'héritage (`OICI`, `ID`…).
    pub drapeaux: String,
    /// Droits (`FA`, `FR`, `0x1200a9`…).
    pub droits: String,
    /// SID ou abréviation SDDL.
    pub sid: String,
    /// ACE héritée du dossier parent (drapeau `ID`).
    pub heritee: bool,
}

/// Descripteur lu, sous forme structurée.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analyse {
    pub proprietaire: Option<String>,
    pub groupe: Option<String>,
    /// La DACL est protégée (n'hérite plus du parent).
    pub dacl_protegee: bool,
    pub dacl: Vec<Ace>,
    pub sacl: Vec<Ace>,
}

fn lire_aces(s: &Section) -> Vec<Ace> {
    s.aces
        .iter()
        .map(|a| {
            let c = champs_ace(a);
            let champ = |i: usize| c.get(i).cloned().unwrap_or_default();
            Ace {
                type_ace: champ(0),
                drapeaux: champ(1),
                droits: champ(2),
                sid: champ(5),
                heritee: ace_heritee(a),
            }
        })
        .collect()
}

/// Analyse un SDDL (fonction pure).
pub fn analyser_sddl(sddl: &str) -> Analyse {
    let d = lire_descripteur(sddl);
    Analyse {
        proprietaire: d.proprietaire,
        groupe: d.groupe,
        dacl_protegee: d.dacl.as_ref().is_some_and(|s| s.drapeaux.contains('P')),
        dacl: d.dacl.as_ref().map(lire_aces).unwrap_or_default(),
        sacl: d.sacl.as_ref().map(lire_aces).unwrap_or_default(),
    }
}

/// Alias lisible d'un SID ou d'une abréviation SDDL. Les SID connus gardent
/// leur nom ; le SID de l'utilisateur courant devient `UTILISATEUR_COURANT` ;
/// tout autre SID devient `AUTRE_SID` (aucun SID ni nom d'utilisateur ne fuit
/// dans un rapport).
///
/// Le SID courant est reconnu même quand le SDDL l'abrège (l'Administrateur
/// intégré sort en `LA`) : la comparaison se fait sur les SID binaires
/// ([`meme_sid`]) et non sur le texte.
pub fn aliaser_sid(sid: &str, courant: Option<&str>) -> String {
    aliaser_sid_avec(sid, courant, meme_sid)
}

/// [`aliaser_sid`] avec la comparaison de SID injectée (pure, testable sous Linux).
/// `egal(a, b)` n'est appelée que pour une abréviation SDDL de deux lettres
/// différente du texte du SID courant.
fn aliaser_sid_avec(sid: &str, courant: Option<&str>, egal: impl Fn(&str, &str) -> bool) -> String {
    let sid = sid.trim().trim_start_matches('*');
    if let Some(c) = courant {
        let abregee = sid.len() == 2 && sid.chars().all(|ch| ch.is_ascii_uppercase());
        if c.eq_ignore_ascii_case(sid) || (abregee && egal(sid, c)) {
            return "UTILISATEUR_COURANT".to_string();
        }
    }
    let nom = match sid {
        "SY" | "S-1-5-18" => "SYSTEM",
        "BA" | "S-1-5-32-544" => "ADMINISTRATEURS",
        "BU" | "S-1-5-32-545" => "UTILISATEURS",
        "BG" | "S-1-5-32-546" => "INVITES_LOCAUX",
        "PU" | "S-1-5-32-547" => "UTILISATEURS_AVANCES",
        "WD" | "S-1-1-0" => "TOUT_LE_MONDE",
        "AU" | "S-1-5-11" => "UTILISATEURS_AUTHENTIFIES",
        "LS" | "S-1-5-19" => "SERVICE_LOCAL",
        "NS" | "S-1-5-20" => "SERVICE_RESEAU",
        "IU" | "S-1-5-4" => "INTERACTIF",
        "CO" | "S-1-3-0" => "CREATEUR_PROPRIETAIRE",
        "CG" | "S-1-3-1" => "CREATEUR_GROUPE",
        "OW" | "S-1-3-4" => "DROITS_PROPRIETAIRE",
        "AC" | "S-1-15-2-1" => "TOUS_PAQUETS_APPLICATION",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464" => {
            "INSTALLATEUR_CONFIANCE"
        }
        _ if sid.starts_with("S-1-") => "AUTRE_SID",
        _ if sid.len() == 2 && sid.chars().all(|c| c.is_ascii_uppercase()) => "AUTRE_ABREVIATION",
        _ => "INCONNU",
    };
    nom.to_string()
}

/// Valide un SID (forme `S-1-…`, avec ou sans `*` initial) ou une abréviation
/// SDDL de deux lettres ; renvoie la forme à insérer dans un SDDL. Refuse tout
/// autre texte (aucune injection de SDDL).
pub fn valider_sid(texte: &str) -> Result<String, String> {
    let t = texte.trim().trim_start_matches('*');
    let sid_ok = t.strip_prefix("S-1-").is_some_and(|reste| {
        !reste.is_empty()
            && reste
                .split('-')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    });
    let abreviation_ok = t.len() == 2 && t.chars().all(|c| c.is_ascii_uppercase());
    if sid_ok || abreviation_ok {
        Ok(t.to_string())
    } else {
        Err(format!(
            "SID invalide : « {texte} » (attendu S-1-… ou une abréviation SDDL de deux lettres)"
        ))
    }
}

/// Traduit des droits nommés en droits SDDL ; accepte aussi un jeton SDDL
/// (`FA`, `FR`, `0x1200a9`).
pub fn droits_sddl(texte: &str) -> Result<String, String> {
    let t = texte.trim();
    Ok(match t {
        "controle_total" => "FA".to_string(),
        "lecture" => "FR".to_string(),
        "ecriture" => "FW".to_string(),
        "execution" => "FX".to_string(),
        "lecture_execution" => "0x1200a9".to_string(),
        "modification" => "0x1301bf".to_string(),
        _ => {
            let hex = t
                .strip_prefix("0x")
                .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit()));
            let jeton = !t.is_empty() && t.chars().all(|c| c.is_ascii_uppercase());
            if hex || jeton {
                t.to_string()
            } else {
                return Err(format!("droits invalides : « {texte} »"));
            }
        }
    })
}

/// Une ACE demandée par l'outil `syncrust_definir_securite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AceDemandee {
    pub autoriser: bool,
    pub sid: String,
    pub droits: String,
    /// L'ACE se transmet aux enfants (`OICI`).
    pub heritage: bool,
}

/// Construit le SDDL d'une DACL : un contrôle total EXPLICITE pour `courant`
/// est toujours placé en tête (impossible de s'enfermer dehors), puis les ACE
/// demandées dans l'ordre. `proteger` coupe l'héritage depuis le parent.
pub fn construire_dacl(
    aces: &[AceDemandee],
    proteger: bool,
    courant: &str,
) -> Result<String, String> {
    let courant = valider_sid(courant)?;
    let mut s = String::from("D:");
    if proteger {
        s.push('P');
    }
    s.push_str(&format!("(A;OICI;FA;;;{courant})"));
    for a in aces {
        let sid = valider_sid(&a.sid)?;
        let droits = droits_sddl(&a.droits)?;
        s.push_str(&format!(
            "({};{};{};;;{})",
            if a.autoriser { "A" } else { "D" },
            if a.heritage { "OICI" } else { "" },
            droits,
            sid
        ));
    }
    Ok(s)
}

/// Résultat du déclassement des composants selon les privilèges (fonction pure).
/// Le propriétaire et le groupe exigent le privilège de restauration, la SACL
/// celui de sécurité. Renvoie les composants conservés et les noms de ceux qui
/// ont été retirés.
pub fn degrader(
    demande: Composants,
    restauration: bool,
    securite: bool,
) -> (Composants, Vec<&'static str>) {
    let mut c = demande;
    let mut retires = Vec::new();
    if demande.proprietaire && !restauration {
        c.proprietaire = false;
        retires.push("propriétaire");
    }
    if demande.groupe && !restauration {
        c.groupe = false;
        retires.push("groupe");
    }
    if demande.sacl && !securite {
        c.sacl = false;
        retires.push("SACL");
    }
    (c, retires)
}

fn composants_du_profil(p: &Profil) -> Composants {
    let s = &p.securite;
    Composants {
        proprietaire: s.proprietaire,
        groupe: s.groupe,
        dacl: s.dacl,
        sacl: s.sacl,
    }
}

/// Composants utilisables avec les privilèges que `garde` peut obtenir : active
/// au besoin les privilèges de restauration et de sécurité DANS `garde` (ils
/// sont rétablis à sa destruction), puis déclasse.
#[cfg_attr(not(windows), allow(dead_code))]
fn utilisables_avec(
    demande: Composants,
    garde: &mut GardePrivileges,
) -> (Composants, Vec<&'static str>) {
    let restauration = !(demande.proprietaire || demande.groupe)
        || (garde.activer(Privilege::Restauration) | garde.activer(Privilege::PriseDePossession));
    let securite = !demande.sacl || garde.activer(Privilege::Securite);
    degrader(demande, restauration, securite)
}

/// Composants réellement utilisables par ce processus : active au besoin les
/// privilèges de restauration et de sécurité, puis déclasse. Les privilèges
/// restent actifs tant que la garde renvoyée vit : l'appelant la garde pour
/// toute l'opération (lecture, copie) qui en dépend, puis la détruit. Hors
/// Windows, aucun composant n'est utilisable.
pub fn composants_utilisables(
    demande: Composants,
) -> (Composants, Vec<&'static str>, GardePrivileges) {
    #[cfg(windows)]
    {
        let mut garde = GardePrivileges::nouvelle();
        let (c, retires) = utilisables_avec(demande, &mut garde);
        (c, retires, garde)
    }
    #[cfg(not(windows))]
    {
        let _ = demande;
        (Composants::default(), Vec::new(), GardePrivileges::inerte())
    }
}

// ---------------------------------------------------------------------------
// Préparation, lecture et écriture
// ---------------------------------------------------------------------------

/// Prépare la copie de sécurité d'un profil (privilèges, système de fichiers
/// capable d'ACL, déclassement des composants). Ne modifie rien sur le disque.
///
/// Sans `securite.copier` : [`Capacites::inactives`]. Hors Windows, ou si le
/// système de fichiers de la destination ne garde pas les ACL (FAT, exFAT…) :
/// inactif, avec UN avertissement. Un propriétaire, un groupe ou une SACL sans
/// privilège sont retirés avec UN seul avertissement ; la DACL reste copiée.
pub fn preparer(p: &Profil, simulation: bool) -> Capacites {
    let _ = simulation;
    let mut c = Capacites::inactives();
    if !p.securite.copier {
        return c;
    }
    let demande = composants_du_profil(p);
    if demande.est_vide() {
        c.avertissements.push(
            "sécurité NTFS : aucun composant à copier (propriétaire, groupe, dacl, sacl \
             sont tous désactivés), la sécurité n'est pas copiée"
                .to_string(),
        );
        return c;
    }
    #[cfg(not(windows))]
    {
        c.avertissements.push(
            "sécurité NTFS : la copie n'existe que sous Windows, la sécurité n'est pas copiée"
                .to_string(),
        );
        c
    }
    #[cfg(windows)]
    {
        use crate::profil::Mode;
        // Volumes concernés : la destination, et la gauche en synchro (copies
        // dans les deux sens).
        let mut dossiers = vec![&p.droite];
        if p.mode == Mode::Synchro {
            dossiers.push(&p.gauche);
        }
        for d in dossiers {
            match imp::volume_gere_les_acl(d) {
                Ok((true, _)) => {}
                Ok((false, systeme)) => {
                    c.avertissements.push(format!(
                        "sécurité NTFS : le système de fichiers « {systeme} » de {} ne conserve \
                         pas les ACL, la sécurité n'est pas copiée",
                        d.display()
                    ));
                    return c;
                }
                Err(e) => {
                    c.avertissements.push(format!(
                        "sécurité NTFS : volume de {} illisible ({e}), la sécurité n'est pas \
                         copiée",
                        d.display()
                    ));
                    return c;
                }
            }
        }
        let (utilisables, retires, garde) = composants_utilisables(demande);
        if !retires.is_empty() {
            c.avertissements.push(format!(
                "sécurité NTFS : privilèges insuffisants, composants non copiés : {} \
                 (seuls les autres composants sont copiés ; exécutez en administrateur)",
                retires.join(", ")
            ));
        }
        if utilisables.est_vide() {
            return c;
        }
        c.actif = true;
        c.composants = utilisables;
        // Les privilèges restent actifs le temps de l'exécution, puis sont rétablis.
        c._garde = Some(Arc::new(garde));
        c
    }
}

/// Bits `SECURITY_INFORMATION` des composants demandés.
#[cfg(windows)]
fn info_composants(c: Composants) -> u32 {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        SACL_SECURITY_INFORMATION,
    };
    let mut i = 0;
    if c.proprietaire {
        i |= OWNER_SECURITY_INFORMATION;
    }
    if c.groupe {
        i |= GROUP_SECURITY_INFORMATION;
    }
    if c.dacl {
        i |= DACL_SECURITY_INFORMATION;
    }
    if c.sacl {
        i |= SACL_SECURITY_INFORMATION;
    }
    i
}

/// Erreur Win32 « fonction non gérée » : système de fichiers sans ACL.
#[cfg(windows)]
fn est_non_gere(e: &std::io::Error) -> bool {
    use crate::win::{ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED};
    matches!(
        e.raw_os_error().map(|c| c as u32),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED)
    )
}

/// Copie la sécurité de `source` vers `cible` (les composants de `c`).
/// `Ok(())` sans effet si `c.actif` est faux ou si la copie a été désactivée.
///
/// Les ACE héritées ne sont pas copiées (le système les recalcule depuis le
/// dossier parent de `cible`) ; le drapeau « protégé » l'est. Un premier
/// « fonction non gérée » désactive la copie pour la suite de l'exécution avec un
/// seul avertissement ([`Capacites::prendre_avertissements_tardifs`]) ; tout
/// autre échec est une erreur (la destination reste inchangée).
pub fn appliquer(source: &Path, cible: &Path, c: &Capacites) -> Result<(), String> {
    if !c.actif || c.desactivee() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let lu = imp::lire_sddl(source, info_composants(c.composants));
        let sddl = match lu {
            Ok(s) => s,
            Err(e) if est_non_gere(&e) => {
                c.desactiver(format!(
                    "sécurité NTFS : lecture impossible sur {} ({e}), la copie de la sécurité \
                     est désactivée pour la suite",
                    source.display()
                ));
                return Ok(());
            }
            Err(e) => {
                return Err(format!(
                    "lecture de la sécurité de {} impossible : {e}",
                    source.display()
                ))
            }
        };
        let normalise = normaliser_sddl(&sddl, c.composants);
        match imp::appliquer_sddl(cible, &normalise, c.composants) {
            Ok(()) => Ok(()),
            Err(e) if est_non_gere(&e) => {
                c.desactiver(format!(
                    "sécurité NTFS : le système de fichiers de {} ne gère pas les ACL ({e}), \
                     la copie de la sécurité est désactivée pour la suite",
                    cible.display()
                ));
                Ok(())
            }
            Err(e) => Err(format!(
                "écriture de la sécurité de {} impossible : {e}",
                cible.display()
            )),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (source, cible);
        Err("copie de la sécurité NTFS : disponible seulement sous Windows".to_string())
    }
}

/// Empreinte de la sécurité de `chemin` (SDDL normalisé, voir
/// [`normaliser_sddl`]). Hors Windows : erreur `Unsupported`.
pub fn empreinte(chemin: &Path, c: Composants) -> std::io::Result<u64> {
    #[cfg(windows)]
    {
        let sddl = imp::lire_sddl(chemin, info_composants(c))?;
        Ok(empreinte_sddl(&sddl, c))
    }
    #[cfg(not(windows))]
    {
        let _ = (chemin, c);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "l'empreinte de sécurité n'existe que sous Windows",
        ))
    }
}

/// Lit le descripteur de `chemin` (propriétaire, groupe, DACL) en SDDL brut.
/// Sert à l'outil MCP `syncrust_lire_securite`.
pub fn lire_sddl(chemin: &Path) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        imp::lire_sddl(
            chemin,
            info_composants(Composants {
                proprietaire: true,
                groupe: true,
                dacl: true,
                sacl: false,
            }),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = chemin;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "la lecture de sécurité n'existe que sous Windows",
        ))
    }
}

/// SID (texte) de l'utilisateur du processus. `None` hors Windows.
pub fn sid_utilisateur_courant() -> Option<String> {
    #[cfg(windows)]
    {
        imp::sid_utilisateur_courant()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Deux SID (texte `S-1-…` ou abréviation SDDL de deux lettres) désignent-ils
/// le même principal ? Comparaison en SID binaires (`EqualSid`) sous Windows ;
/// faux hors Windows (aucune résolution d'abréviation de SID possible) et faux
/// si l'un des textes n'est pas un SID valide.
pub fn meme_sid(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        imp::meme_sid(a, b)
    }
    #[cfg(not(windows))]
    {
        a.eq_ignore_ascii_case(b)
    }
}

/// Applique à `chemin` les composants `c` du descripteur décrit par `sddl`
/// (texte SDDL : `O:…`, `G:…`, `D:…`, `S:…`). Le drapeau « protégé » de la DACL
/// est reporté. Le propriétaire et le groupe exigent le privilège de
/// restauration (voir [`composants_utilisables`]).
pub fn definir_sddl(chemin: &Path, sddl: &str, c: Composants) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        imp::appliquer_sddl(chemin, sddl, c)
    }
    #[cfg(not(windows))]
    {
        let _ = (chemin, sddl, c);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "la définition de sécurité n'existe que sous Windows",
        ))
    }
}

/// Remplace la DACL de `chemin` par `sddl_dacl` (texte `D:…`), sans toucher au
/// propriétaire ni au groupe. Sert à l'outil MCP `syncrust_definir_securite`.
pub fn definir_dacl(chemin: &Path, sddl_dacl: &str) -> std::io::Result<()> {
    definir_sddl(
        chemin,
        sddl_dacl,
        Composants {
            dacl: true,
            ..Composants::default()
        },
    )
}

/// Attribut Windows : lecture seule.
pub const ATTRIBUT_LECTURE_SEULE: u32 = 0x1;
/// Attribut Windows : archive.
pub const ATTRIBUT_ARCHIVE: u32 = 0x20;

/// Lit les attributs Windows de `chemin`, sans suivre un lien. Hors Windows :
/// seul le bit de lecture seule est rendu.
pub fn lire_attributs(chemin: &Path) -> std::io::Result<u32> {
    #[cfg(windows)]
    {
        imp::lire_attributs(chemin)
    }
    #[cfg(not(windows))]
    {
        let m = std::fs::symlink_metadata(chemin)?;
        Ok(if m.permissions().readonly() {
            ATTRIBUT_LECTURE_SEULE
        } else {
            0
        })
    }
}

/// Ajoute les attributs de `ajout` et retire ceux de `retrait` (masques
/// d'attributs Windows). Renvoie les nouveaux attributs. Hors Windows : seule la
/// lecture seule est gérée, tout autre attribut est une erreur.
pub fn modifier_attributs(chemin: &Path, ajout: u32, retrait: u32) -> std::io::Result<u32> {
    #[cfg(windows)]
    {
        let actuels = imp::lire_attributs(chemin)?;
        let nouveaux = (actuels | ajout) & !retrait;
        if nouveaux != actuels {
            imp::definir_attributs(chemin, nouveaux)?;
        }
        Ok(nouveaux)
    }
    #[cfg(not(windows))]
    {
        let autres = (ajout | retrait) & !ATTRIBUT_LECTURE_SEULE;
        if autres != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "cet attribut n'existe que sous Windows (seule la lecture seule est gérée ici)",
            ));
        }
        let m = std::fs::symlink_metadata(chemin)?;
        if m.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "les attributs d'un lien ne sont pas modifiés ici",
            ));
        }
        let mut perm = m.permissions();
        if ajout & ATTRIBUT_LECTURE_SEULE != 0 {
            perm.set_readonly(true);
        }
        if retrait & ATTRIBUT_LECTURE_SEULE != 0 {
            // Rend l'écriture au propriétaire seulement (`set_readonly(false)`
            // ouvrirait le fichier à tous sous Unix).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                perm.set_mode(perm.mode() | 0o200);
            }
            #[cfg(not(unix))]
            perm.set_readonly(false);
        }
        std::fs::set_permissions(chemin, perm)?;
        lire_attributs(chemin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    const TOUT: Composants = Composants {
        proprietaire: true,
        groupe: true,
        dacl: true,
        sacl: false,
    };

    const SDDL: &str = "O:BAG:SYD:PAI(A;;FA;;;SY)(A;OICIID;0x1200a9;;;BU)(D;;FW;;;S-1-5-32-545)(A;ID;FA;;;BA)S:AI(AU;SA;FA;;;WD)";

    #[test]
    fn normaliser_retire_les_ace_heritees_et_les_marques_d_heritage() {
        assert_eq!(
            normaliser_sddl(SDDL, TOUT),
            "O:BAG:SYD:P(A;;FA;;;SY)(D;;FW;;;S-1-5-32-545)"
        );
    }

    #[test]
    fn normaliser_garde_l_ordre_et_le_drapeau_protege() {
        let a = "D:P(A;;FR;;;BU)(A;;FA;;;SY)";
        let b = "D:P(A;;FA;;;SY)(A;;FR;;;BU)";
        let d = Composants {
            dacl: true,
            ..Composants::default()
        };
        assert_eq!(normaliser_sddl(a, d), a);
        assert_ne!(normaliser_sddl(a, d), normaliser_sddl(b, d));
        // Protégé et non protégé sont distincts.
        assert_ne!(
            normaliser_sddl("D:P(A;;FA;;;SY)", d),
            normaliser_sddl("D:(A;;FA;;;SY)", d)
        );
        // « AI » seul disparaît : l'empreinte ne dépend pas de l'héritage automatique.
        assert_eq!(
            normaliser_sddl("D:AI(A;;FA;;;SY)", d),
            normaliser_sddl("D:(A;;FA;;;SY)", d)
        );
    }

    #[test]
    fn normaliser_ne_garde_que_les_composants_demandes() {
        let seul_dacl = Composants {
            dacl: true,
            ..Composants::default()
        };
        assert_eq!(
            normaliser_sddl(SDDL, seul_dacl),
            "D:P(A;;FA;;;SY)(D;;FW;;;S-1-5-32-545)"
        );
        let sacl = Composants {
            sacl: true,
            ..Composants::default()
        };
        assert_eq!(normaliser_sddl(SDDL, sacl), "S:(AU;SA;FA;;;WD)");
        assert_eq!(normaliser_sddl(SDDL, Composants::default()), "");
    }

    #[test]
    fn normaliser_gere_les_ace_conditionnelles_et_les_dacl_vides() {
        let d = Composants {
            dacl: true,
            ..Composants::default()
        };
        let cond = "D:(XA;;FX;;;S-1-1-0;(@User.Title==\"PM\"))(A;ID;FA;;;SY)";
        assert_eq!(
            normaliser_sddl(cond, d),
            "D:(XA;;FX;;;S-1-1-0;(@User.Title==\"PM\"))"
        );
        assert_eq!(normaliser_sddl("D:AI(A;ID;FA;;;SY)", d), "D:");
        assert_eq!(
            normaliser_sddl("D:NO_ACCESS_CONTROL", d),
            "D:NO_ACCESS_CONTROL"
        );
        assert_eq!(normaliser_sddl("", TOUT), "");
    }

    #[test]
    fn empreinte_stable_et_sensible_aux_explicites() {
        let c = Composants {
            dacl: true,
            ..Composants::default()
        };
        // Une ACE héritée en plus ne change pas l'empreinte.
        assert_eq!(
            empreinte_sddl("D:(A;;FA;;;SY)(A;ID;FR;;;BU)", c),
            empreinte_sddl("D:AI(A;;FA;;;SY)", c)
        );
        // Une ACE explicite en plus la change.
        assert_ne!(
            empreinte_sddl("D:(A;;FA;;;SY)(A;;FR;;;BU)", c),
            empreinte_sddl("D:(A;;FA;;;SY)", c)
        );
        // Le propriétaire ne compte que s'il est demandé.
        let avec = Composants {
            proprietaire: true,
            dacl: true,
            ..Composants::default()
        };
        assert_eq!(
            empreinte_sddl("O:BAD:(A;;FA;;;SY)", c),
            empreinte_sddl("O:SYD:(A;;FA;;;SY)", c)
        );
        assert_ne!(
            empreinte_sddl("O:BAD:(A;;FA;;;SY)", avec),
            empreinte_sddl("O:SYD:(A;;FA;;;SY)", avec)
        );
    }

    #[test]
    fn aliaser_sid_reconnait_le_sid_courant_abrege() {
        let moi = "S-1-5-21-111-222-333-500";
        // Résolution simulée : « LA » est le SID d'RID 500 de cette machine.
        let egal = |a: &str, b: &str| {
            let resoudre = |x: &str| {
                if x == "LA" {
                    moi.to_string()
                } else {
                    x.to_string()
                }
            };
            resoudre(a) == resoudre(b)
        };
        assert_eq!(
            aliaser_sid_avec("LA", Some(moi), egal),
            "UTILISATEUR_COURANT"
        );
        assert_eq!(
            aliaser_sid_avec("*LA", Some(moi), egal),
            "UTILISATEUR_COURANT"
        );
        // Un autre utilisateur : l'abréviation reste une abréviation.
        let autre = "S-1-5-21-111-222-333-1001";
        assert_eq!(
            aliaser_sid_avec("LA", Some(autre), egal),
            "AUTRE_ABREVIATION"
        );
        // Sans SID courant, ou pour un SID complet : comparaison textuelle.
        assert_eq!(aliaser_sid_avec("LA", None, egal), "AUTRE_ABREVIATION");
        assert_eq!(
            aliaser_sid_avec("S-1-5-21-111-222-333-500", Some(moi), |_, _| false),
            "UTILISATEUR_COURANT"
        );
        // La comparaison injectée n'est consultée que pour une abréviation.
        assert_eq!(
            aliaser_sid_avec("S-1-5-21-9-9-9-500", Some(moi), |_, _| panic!("inutile")),
            "AUTRE_SID"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn meme_sid_hors_windows_compare_le_texte() {
        assert!(meme_sid("S-1-5-18", "s-1-5-18"));
        assert!(!meme_sid("LA", "S-1-5-21-1-2-3-500"));
    }

    /// Jeton factice : privilèges présents (inactifs au départ), états visibles.
    struct JetonDeTest(Arc<Mutex<Vec<(Privilege, bool)>>>);

    impl crate::privileges::Jeton for JetonDeTest {
        fn activer(&self, p: Privilege) -> Option<bool> {
            let mut e = self.0.lock().unwrap();
            let (_, actif) = e.iter_mut().find(|(q, _)| *q == p)?;
            Some(std::mem::replace(actif, true))
        }

        fn regler(&self, p: Privilege, actif: bool) {
            let mut e = self.0.lock().unwrap();
            if let Some((_, a)) = e.iter_mut().find(|(q, _)| *q == p) {
                *a = actif;
            }
        }
    }

    #[test]
    fn utilisables_avec_active_puis_retablit_les_privileges() {
        use crate::privileges::Registre;
        let etats = Arc::new(Mutex::new(vec![
            (Privilege::Restauration, false),
            (Privilege::Securite, false),
        ]));
        let registre = Arc::new(Registre::nouveau(Box::new(JetonDeTest(Arc::clone(&etats)))));
        let tout = Composants {
            proprietaire: true,
            groupe: true,
            dacl: true,
            sacl: true,
        };
        let actifs = |e: &Arc<Mutex<Vec<(Privilege, bool)>>>| {
            e.lock().unwrap().iter().filter(|(_, a)| *a).count()
        };
        {
            let mut garde = GardePrivileges::sur_registre(Arc::clone(&registre));
            let (c, retires) = utilisables_avec(tout, &mut garde);
            assert_eq!(c, tout);
            assert!(retires.is_empty());
            assert_eq!(actifs(&etats), 2);
        }
        // Rien ne reste actif une fois la garde détruite.
        assert_eq!(actifs(&etats), 0);
        // Privilège de sécurité absent : SACL retirée, le reste conservé.
        etats
            .lock()
            .unwrap()
            .retain(|(p, _)| *p != Privilege::Securite);
        let mut garde = GardePrivileges::sur_registre(registre);
        let (c, retires) = utilisables_avec(tout, &mut garde);
        assert!(!c.sacl && c.dacl && c.proprietaire);
        assert_eq!(retires, ["SACL"]);
    }

    #[test]
    fn analyser_sddl_structure() {
        let a = analyser_sddl(SDDL);
        assert_eq!(a.proprietaire.as_deref(), Some("BA"));
        assert_eq!(a.groupe.as_deref(), Some("SY"));
        assert!(a.dacl_protegee);
        assert_eq!(a.dacl.len(), 4);
        assert_eq!(a.dacl[0].sid, "SY");
        assert_eq!(a.dacl[0].droits, "FA");
        assert!(!a.dacl[0].heritee);
        assert!(a.dacl[1].heritee);
        assert_eq!(a.dacl[2].type_ace, "D");
        assert_eq!(a.dacl[2].sid, "S-1-5-32-545");
        assert_eq!(a.sacl.len(), 1);
    }

    #[test]
    fn aliaser_sid_ne_laisse_fuir_aucun_sid() {
        let moi = "S-1-5-21-111-222-333-1001";
        assert_eq!(aliaser_sid(moi, Some(moi)), "UTILISATEUR_COURANT");
        assert_eq!(aliaser_sid("*S-1-5-32-545", None), "UTILISATEURS");
        assert_eq!(aliaser_sid("BU", None), "UTILISATEURS");
        assert_eq!(aliaser_sid("S-1-5-18", Some(moi)), "SYSTEM");
        assert_eq!(aliaser_sid("S-1-1-0", None), "TOUT_LE_MONDE");
        let autre = aliaser_sid("S-1-5-21-111-222-333-513", Some(moi));
        assert_eq!(autre, "AUTRE_SID");
        assert!(!autre.contains("513"));
    }

    #[test]
    fn valider_sid_refuse_les_injections() {
        assert_eq!(valider_sid("*S-1-5-32-545").unwrap(), "S-1-5-32-545");
        assert_eq!(valider_sid("BA").unwrap(), "BA");
        for mauvais in [
            "",
            "S-1",
            "S-1-",
            "S-1-5-x",
            "BA)(A;;FA;;;WD",
            "ba",
            "S-1-5-32-545;",
            "D:P",
        ] {
            assert!(valider_sid(mauvais).is_err(), "{mauvais}");
        }
    }

    #[test]
    fn construire_dacl_ajoute_toujours_le_controle_total_courant() {
        let aces = [
            AceDemandee {
                autoriser: false,
                sid: "*S-1-5-32-545".into(),
                droits: "ecriture".into(),
                heritage: false,
            },
            AceDemandee {
                autoriser: true,
                sid: "BA".into(),
                droits: "lecture".into(),
                heritage: true,
            },
        ];
        let s = construire_dacl(&aces, true, "S-1-5-21-1-2-3-1001").unwrap();
        assert_eq!(
            s,
            "D:P(A;OICI;FA;;;S-1-5-21-1-2-3-1001)(D;;FW;;;S-1-5-32-545)(A;OICI;FR;;;BA)"
        );
        // Sans ACE demandée : seul le contrôle total courant.
        assert_eq!(
            construire_dacl(&[], false, "S-1-5-21-1-2-3-1001").unwrap(),
            "D:(A;OICI;FA;;;S-1-5-21-1-2-3-1001)"
        );
        assert!(construire_dacl(&[], false, "pas un sid").is_err());
        let mauvaise = AceDemandee {
            autoriser: true,
            sid: "BA".into(),
            droits: "FA)(A;;FA;;;WD".into(),
            heritage: false,
        };
        assert!(construire_dacl(&[mauvaise], false, "SY").is_err());
    }

    #[test]
    fn droits_nommes_et_jetons() {
        assert_eq!(droits_sddl("controle_total").unwrap(), "FA");
        assert_eq!(droits_sddl("modification").unwrap(), "0x1301bf");
        assert_eq!(droits_sddl("0x1200a9").unwrap(), "0x1200a9");
        assert_eq!(droits_sddl("FR").unwrap(), "FR");
        assert!(droits_sddl("0xZZ").is_err());
        assert!(droits_sddl("").is_err());
    }

    #[test]
    fn degrader_selon_les_privileges() {
        let tout = Composants {
            proprietaire: true,
            groupe: true,
            dacl: true,
            sacl: true,
        };
        assert_eq!(degrader(tout, true, true), (tout, vec![]));
        let (c, retires) = degrader(tout, false, true);
        assert_eq!(
            c,
            Composants {
                proprietaire: false,
                groupe: false,
                dacl: true,
                sacl: true
            }
        );
        assert_eq!(retires, vec!["propriétaire", "groupe"]);
        let (c, retires) = degrader(tout, true, false);
        assert!(!c.sacl && c.proprietaire && c.dacl);
        assert_eq!(retires, vec!["SACL"]);
        // La DACL n'exige jamais de privilège.
        let seule = Composants {
            dacl: true,
            ..Composants::default()
        };
        assert_eq!(degrader(seule, false, false), (seule, vec![]));
    }

    #[test]
    fn inactif_par_defaut_et_sans_effet() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        let c = preparer(&p, false);
        assert!(!c.actif && c.avertissements.is_empty());
        assert!(appliquer(Path::new("a"), Path::new("b"), &c).is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn securite_demandee_hors_windows_avertit_une_fois() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.securite.copier = true;
        let c = preparer(&p, true);
        assert!(!c.actif);
        assert_eq!(c.avertissements.len(), 1);
    }

    #[test]
    fn aucun_composant_avertit() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.securite.copier = true;
        p.securite.proprietaire = false;
        p.securite.groupe = false;
        p.securite.dacl = false;
        let c = preparer(&p, false);
        assert!(!c.actif);
        assert_eq!(c.avertissements.len(), 1);
    }

    #[test]
    fn desactivation_tardive_un_seul_avertissement() {
        let c = Capacites {
            actif: true,
            composants: TOUT,
            ..Capacites::default()
        };
        let copie = c.clone();
        assert!(!c.desactivee());
        c.desactiver("premier".into());
        copie.desactiver("second".into());
        assert!(c.desactivee() && copie.desactivee());
        assert_eq!(
            c.prendre_avertissements_tardifs(),
            vec!["premier".to_string()]
        );
        assert!(copie.prendre_avertissements_tardifs().is_empty());
        // Désactivée : appliquer ne fait plus rien et ne signale rien.
        assert!(appliquer(Path::new("a"), Path::new("b"), &c).is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn hors_windows_les_appels_systeme_sont_non_pris_en_charge() {
        assert_eq!(
            empreinte(Path::new("."), TOUT).unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
        assert!(lire_sddl(Path::new(".")).is_err());
        assert!(sid_utilisateur_courant().is_none());
        assert!(definir_dacl(Path::new("."), "D:").is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn attributs_hors_windows_gerent_la_lecture_seule() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(lire_attributs(&f).unwrap(), 0);
        assert_eq!(
            modifier_attributs(&f, ATTRIBUT_LECTURE_SEULE, 0).unwrap(),
            ATTRIBUT_LECTURE_SEULE
        );
        assert!(std::fs::metadata(&f).unwrap().permissions().readonly());
        assert_eq!(
            modifier_attributs(&f, 0, ATTRIBUT_LECTURE_SEULE).unwrap(),
            0
        );
        assert!(modifier_attributs(&f, 0x2, 0).is_err());
    }
}
