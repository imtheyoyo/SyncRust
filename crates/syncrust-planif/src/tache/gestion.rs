//! Opérations sur les tâches d'un profil, communes à la CLI et au serveur MCP
//! (`PLAN_v0.5.md` §5.2, §7) : planifier, retrouver, déplanifier,
//! diagnostiquer un dossier, réparer. Elles passent par le trait
//! [`Planificateur`] : testées sous Linux avec [`super::PlanificateurMemoire`].
//!
//! Règles :
//! - une tâche sans `<Data>` SyncRust (étrangère) n'est **jamais** modifiée ni
//!   supprimée ;
//! - un profil qui cite des secrets ne peut pas être planifié si son coffre est
//!   protégé par un mot de passe maître (P8) : une tâche ne peut pas le saisir ;
//! - `une_fois` dans le passé est refusé ;
//! - la tâche d'un profil renommé est remplacée (même `id`, autre nom) ; celle
//!   d'un autre profil existant de même `id` (profil dupliqué) ne l'est
//!   jamais : refus, avec un nouvel identifiant proposé.

use super::lecture::{date_enregistrement, diagnostiquer, memes_chemins};
use super::xml::{
    avec_date_enregistrement, chemin_tache, chemin_tache_veille, generer_xml, generer_xml_veille,
    normaliser_dossier,
};
use super::{
    CibleAction, CompteTache, Diagnostic, DonneesSyncRust, EtatDiagnostic, GenreTache,
    Planificateur, TacheLue,
};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::path::{Path, PathBuf};
use syncrust_core::historique::EntreeHistorique;
use syncrust_core::{
    Chiffrement, CompteProfil, ConfigGlobale, Erreur, Profil, ProtectionSecrets, Result,
    TypePlanification,
};

fn refus(m: impl Into<String>) -> Erreur {
    Erreur::Planification(m.into())
}

/// Secrets du coffre cités par le profil (noms des usages, jamais les
/// valeurs) : identifiants réseau ou distants, mot de passe d'archive,
/// webhook (`url_coffre`, `jeton_coffre`), compte SMTP authentifié.
pub fn secrets_cites(p: &Profil, config: Option<&ConfigGlobale>) -> Vec<&'static str> {
    let mut v = Vec::new();
    if [&p.reseau.gauche, &p.reseau.droite]
        .into_iter()
        .flatten()
        .any(|c| !c.identifiant.trim().is_empty())
    {
        v.push("réseau");
    }
    if p.compression.chiffrement != Chiffrement::Aucun
        && !p.compression.mot_de_passe.trim().is_empty()
    {
        v.push("archive");
    }
    if [&p.distant.gauche, &p.distant.droite]
        .into_iter()
        .flatten()
        .any(|d| !d.identifiant.trim().is_empty() || !d.phrase_cle.trim().is_empty())
    {
        v.push("distant");
    }
    if p.notifications
        .webhook
        .iter()
        .any(|w| !w.url_coffre.trim().is_empty() || !w.jeton_coffre.trim().is_empty())
    {
        v.push("webhook");
    }
    if let Some(e) = p.notifications.email.as_ref().filter(|e| e.actif) {
        // Sans configuration, on suppose un compte authentifié (prudent).
        let authentifie = config
            .and_then(|c| c.smtp.get(&e.compte))
            .is_none_or(|c| !c.identifiant.trim().is_empty());
        if authentifie {
            v.push("SMTP");
        }
    }
    v
}

/// P8 : refus (message) si le profil cite des secrets alors que son coffre
/// est protégé par un mot de passe maître, qu'une exécution sans surveillance
/// ne peut pas saisir. `None` : planifiable.
pub fn refus_secrets(p: &Profil, config: Option<&ConfigGlobale>) -> Option<String> {
    if p.secrets.protection != ProtectionSecrets::MotDePasse {
        return None;
    }
    let cites = secrets_cites(p, config);
    (!cites.is_empty()).then(|| {
        format!(
            "le profil cite des secrets ({}) d'un coffre protégé par mot de passe maître : \
             une tâche planifiée ne peut pas le saisir (et la variable \
             SYNCRUST_MOT_DE_PASSE_MAITRE n'est jamais écrite dans une tâche). Passez le \
             coffre en mode fichier-clé ([secrets] protection = \"fichier_cle\")",
            cites.join(", ")
        )
    })
}

/// Compte de profil correspondant à un compte de tâche.
pub fn compte_profil(c: &CompteTache) -> CompteProfil {
    match c {
        CompteTache::Connecte => CompteProfil::Connecte,
        CompteTache::MotDePasse { .. } => CompteProfil::MotDePasse,
        CompteTache::SansMotDePasse => CompteProfil::SansMotDePasse,
    }
}

/// Tâches SyncRust du profil `id` dans `dossier` (jamais d'étrangère).
pub fn taches_du_profil(pl: &dyn Planificateur, dossier: &str, id: &str) -> Result<Vec<TacheLue>> {
    let dossier = normaliser_dossier(dossier)?;
    Ok(pl
        .lister(&dossier)?
        .into_iter()
        .filter(|t| {
            t.donnees
                .as_ref()
                .is_some_and(|d| d.id.as_deref() == Some(id))
        })
        .collect())
}

/// Profil d'une tâche, tel que retrouvé sur le disque.
#[derive(Debug, Clone)]
pub enum ProfilTache {
    Trouve(Box<Profil>),
    /// Fichier supprimé, son lecteur étant présent.
    Absent,
    /// Présent mais illisible, ou lecteur (partage) absent : on ne sait pas.
    Illisible(String),
}

/// Racine d'un chemin Windows (`E:\`, `\\serveur\partage\`), si c'en est un.
fn racine_windows(chemin: &str) -> Option<String> {
    if let Some(l) = crate::veille::filtres::lettre_du_chemin(chemin) {
        return Some(format!("{l}:\\"));
    }
    let reste = chemin
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| chemin.strip_prefix(r"\\"))?;
    let mut p = reste.split('\\').filter(|x| !x.is_empty());
    Some(format!(r"\\{}\{}\", p.next()?, p.next()?))
}

/// Lit le profil d'une tâche en distinguant « supprimé » de « illisible » : une
/// tâche dont le profil est sur une clé débranchée n'est pas orpheline.
pub fn lire_profil_tache(chemin: &str) -> ProfilTache {
    let p = Path::new(chemin);
    match std::fs::metadata(p) {
        Ok(m) if m.is_file() => match Profil::charger(p) {
            Ok(x) => ProfilTache::Trouve(Box::new(x)),
            Err(e) => ProfilTache::Illisible(format!("profil illisible : {e}")),
        },
        Ok(_) => ProfilTache::Absent,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match racine_windows(chemin) {
            Some(r) if !Path::new(&r).exists() => {
                ProfilTache::Illisible(format!("{r} absent (lecteur débranché, partage coupé ?)"))
            }
            _ => ProfilTache::Absent,
        },
        Err(e) => ProfilTache::Illisible(format!("profil inaccessible : {e}")),
    }
}

/// Profil désigné par le `<Data>` d'une tâche : au chemin enregistré, sinon
/// relocalisé avec l'exécutable actuel (voir [`chemin_relocalise`]), à
/// condition d'y retrouver le même identifiant.
pub fn charger_profil_tache(d: &DonneesSyncRust, exe_actuel: &Path) -> ProfilTache {
    let Some(ancien) = d.profil.as_deref() else {
        return ProfilTache::Absent;
    };
    let r = lire_profil_tache(ancien);
    if matches!(r, ProfilTache::Trouve(_)) {
        return r;
    }
    match chemin_relocalise(ancien, &d.exe, &exe_actuel.to_string_lossy())
        .map(|n| lire_profil_tache(&n))
    {
        Some(ProfilTache::Trouve(p)) if p.id == d.id => ProfilTache::Trouve(p),
        // L'exécutable de la tâche manque aussi : dossier déplacé ou renommé en
        // entier, plutôt que profil supprimé. Rien ne prouve qu'elle est orpheline.
        _ if matches!(r, ProfilTache::Absent) && !Path::new(&d.exe).exists() => {
            ProfilTache::Illisible(format!(
                "profil et exécutable ({}) absents : installation déplacée ou supprimée ?",
                d.exe
            ))
        }
        _ => r,
    }
}

/// Fichier d'un **autre** profil existant de même `id` que cite la tâche `t`
/// (profil dupliqué par copie de fichier). Un profil présent mais illisible
/// compte : rien ne prouve que sa tâche peut être remplacée.
fn autre_profil(t: &TacheLue, id: &str, chemin: &Path) -> Option<PathBuf> {
    let cite = t.donnees.as_ref()?.profil.as_deref()?;
    let c = Path::new(cite);
    if memes_chemins(cite, &chemin.to_string_lossy()) || !c.is_file() {
        return None;
    }
    // Même fichier sous un autre nom (lecteur réseau, jonction).
    if let (Ok(a), Ok(b)) = (c.canonicalize(), chemin.canonicalize()) {
        if a == b {
            return None;
        }
    }
    match Profil::charger(c) {
        Ok(p) if p.id.as_deref() != Some(id) => None,
        _ => Some(c.to_path_buf()),
    }
}

fn refus_doublon(autre: &Path, tache: &str) -> Erreur {
    let nouveau = syncrust_core::profil_v05::nouvel_id()
        .map(|i| format!(", par exemple : id = \"{i}\""))
        .unwrap_or_default();
    refus(format!(
        "ce profil a le même identifiant que {} (copie ?), auquel appartient la tâche {tache} : \
         rien n'a été changé. Donnez à la copie son propre identifiant{nouveau}",
        autre.display()
    ))
}

/// Demande de planification d'un profil.
pub struct Demande<'a> {
    /// Profil chargé (`id` et `[planification]` exigés).
    pub profil: &'a Profil,
    /// Chemin absolu du profil.
    pub chemin_profil: &'a Path,
    /// Configuration globale (comptes SMTP, P8).
    pub config: Option<&'a ConfigGlobale>,
    /// Dossier de la bibliothèque (`\SyncRust`, `\SyncRust\Tests`…).
    pub dossier: &'a str,
    pub cible: &'a CibleAction,
    /// SID de l'utilisateur (principal de la tâche).
    pub sid: &'a str,
    /// Compte d'enregistrement (peut différer de `[planification] compte`).
    pub compte: &'a CompteTache,
    /// Heure locale actuelle (refus d'un `une_fois` passé, date
    /// d'enregistrement).
    pub maintenant: NaiveDateTime,
}

/// Contrôles préalables à la planification (sans rien enregistrer) et XML
/// de la tâche.
pub fn preparer(d: &Demande<'_>) -> Result<(String, String)> {
    let p = d.profil;
    let pl = p
        .planification
        .as_ref()
        .ok_or_else(|| refus("le profil n'a pas de section [planification]"))?;
    p.verifier_coherence()?;
    if let Some(m) = refus_secrets(p, d.config) {
        return Err(refus(m));
    }
    if pl.type_ == TypePlanification::UneFois && pl.debut.is_some_and(|x| x <= d.maintenant) {
        return Err(refus(
            "planification : une_fois dans le passé (debut est déjà passé)",
        ));
    }
    if pl.fin.is_some_and(|f| f <= d.maintenant) {
        return Err(refus("planification : la date de fin est déjà passée"));
    }
    // Le compte demandé l'emporte sur celui du profil.
    let mut copie = p.clone();
    if let Some(x) = copie.planification.as_mut() {
        x.compte = compte_profil(d.compte);
    }
    let chemin = chemin_tache(d.dossier, p)?;
    let xml = generer_xml(&copie, d.chemin_profil, d.cible, d.sid)?;
    Ok((chemin, avec_date_enregistrement(&xml, d.maintenant)))
}

/// Enregistre (ou remplace) la tâche du profil ; supprime l'ancienne tâche du
/// même profil sous un autre nom (profil renommé). Refus si une tâche de même
/// `id` appartient à un autre profil existant.
pub fn planifier(pl: &dyn Planificateur, d: &Demande<'_>) -> Result<TacheLue> {
    let (chemin, xml) = preparer(d)?;
    let id = super::xml::id_du_profil(d.profil)?;
    let anciennes = taches_du_profil(pl, d.dossier, id)?;
    for a in &anciennes {
        if let Some(autre) = autre_profil(a, id, d.chemin_profil) {
            return Err(refus_doublon(&autre, &a.chemin));
        }
    }
    let t = pl.enregistrer(&chemin, &xml, d.compte)?;
    for a in anciennes {
        if !a.chemin.eq_ignore_ascii_case(&chemin) {
            pl.supprimer(&a.chemin)?;
        }
    }
    Ok(t)
}

/// Supprime les tâches SyncRust du profil `id` (fichier `chemin`) dans
/// `dossier`, puis le dossier s'il est vide. Rend les chemins supprimés. Refus
/// si une de ces tâches appartient à un autre profil existant de même `id`.
pub fn deplanifier(
    pl: &dyn Planificateur,
    dossier: &str,
    id: &str,
    chemin: &Path,
) -> Result<Vec<String>> {
    let dossier = normaliser_dossier(dossier)?;
    let mut v = Vec::new();
    let taches = taches_du_profil(pl, &dossier, id)?;
    for t in &taches {
        if let Some(autre) = autre_profil(t, id, chemin) {
            return Err(refus_doublon(&autre, &t.chemin));
        }
    }
    for t in taches {
        pl.supprimer(&t.chemin)?;
        v.push(t.chemin);
    }
    if dossier != "\\" {
        pl.supprimer_dossier_si_vide(&dossier)?;
    }
    Ok(v)
}

/// Tâche présente à l'emplacement de la tâche de la veille. Erreur si elle
/// est étrangère ou appartient à un autre utilisateur : jamais modifiée.
fn tache_veille(pl: &dyn Planificateur, chemin: &str, sid: &str) -> Result<Option<TacheLue>> {
    let dossier = match chemin.rfind('\\') {
        Some(i) if i > 0 => &chemin[..i],
        _ => "\\",
    };
    let Some(t) = pl
        .lister(dossier)?
        .into_iter()
        .find(|t| t.chemin.eq_ignore_ascii_case(chemin))
    else {
        return Ok(None);
    };
    if t.donnees.as_ref().map(|d| d.genre) != Some(GenreTache::Veille) {
        return Err(refus(format!(
            "la tâche {chemin} n'a pas été créée par SyncRust : elle n'est ni remplacée ni supprimée"
        )));
    }
    let utilisateur = super::lecture::analyser(&t.xml)?.utilisateur;
    if utilisateur.starts_with("S-1-") && !utilisateur.eq_ignore_ascii_case(sid) {
        return Err(refus(format!(
            "la tâche {chemin} appartient à un autre utilisateur de cet ordinateur : elle n'est ni \
             remplacée ni supprimée"
        )));
    }
    Ok(Some(t))
}

/// Crée (ou remplace) la tâche d'ouverture de session de la veille (§5.6).
pub fn installer_veille(
    pl: &dyn Planificateur,
    dossier: &str,
    cible: &CibleAction,
    sid: &str,
    maintenant: NaiveDateTime,
) -> Result<TacheLue> {
    let chemin = chemin_tache_veille(dossier)?;
    let xml = avec_date_enregistrement(&generer_xml_veille(cible, sid)?, maintenant);
    tache_veille(pl, &chemin, sid)?;
    pl.enregistrer(&chemin, &xml, &CompteTache::Connecte)
}

/// Supprime la tâche de la veille, puis le dossier s'il est vide. Rend le
/// chemin supprimé, ou `None` si la tâche n'existe pas.
pub fn desinstaller_veille(
    pl: &dyn Planificateur,
    dossier: &str,
    sid: &str,
) -> Result<Option<String>> {
    let chemin = chemin_tache_veille(dossier)?;
    let Some(t) = tache_veille(pl, &chemin, sid)? else {
        return Ok(None);
    };
    pl.supprimer(&t.chemin)?;
    let dossier = normaliser_dossier(dossier)?;
    if dossier != "\\" {
        pl.supprimer_dossier_si_vide(&dossier)?;
    }
    Ok(Some(t.chemin))
}

/// Tâche relue avec son diagnostic et ses exécutions manquées.
#[derive(Debug, Clone)]
pub struct TacheDiagnostiquee {
    pub tache: TacheLue,
    pub diagnostic: Diagnostic,
    /// Date d'enregistrement relue dans le XML.
    pub enregistree: Option<NaiveDateTime>,
}

/// Comme [`diagnostiquer`], pour un profil retrouvé ou non (`illisible`).
pub fn diagnostiquer_profil(
    t: &TacheLue,
    profil: Option<&ProfilTache>,
    cible: &CibleAction,
) -> Result<Diagnostic> {
    match profil {
        Some(ProfilTache::Illisible(m)) => Ok(Diagnostic {
            etat: EtatDiagnostic::Illisible,
            champs: vec![],
            message: format!("{m} ; tâche laissée telle quelle"),
        }),
        Some(ProfilTache::Trouve(p)) => diagnostiquer(t, Some(p), cible),
        Some(ProfilTache::Absent) | None => diagnostiquer(t, None, cible),
    }
}

/// Liste et diagnostique les tâches de `dossier`. `charger` lit le profil
/// désigné par le `<Data>` d'une tâche (voir [`charger_profil_tache`]). Il n'est pas appelé pour une tâche étrangère.
pub fn diagnostiquer_dossier(
    pl: &dyn Planificateur,
    dossier: &str,
    cible: &CibleAction,
    charger: &dyn Fn(&DonneesSyncRust) -> ProfilTache,
) -> Result<Vec<TacheDiagnostiquee>> {
    let dossier = normaliser_dossier(dossier)?;
    let mut v = Vec::new();
    for t in pl.lister(&dossier)? {
        let profil = t
            .donnees
            .as_ref()
            .filter(|d| d.genre == GenreTache::Profil)
            .map(charger);
        let diagnostic = diagnostiquer_profil(&t, profil.as_ref(), cible)?;
        let enregistree = date_enregistrement(&t.xml);
        v.push(TacheDiagnostiquee {
            tache: t,
            diagnostic,
            enregistree,
        });
    }
    Ok(v)
}

/// Nouveau chemin probable d'un profil déplacé avec l'exécutable (clé USB
/// qui change de lettre, dossier portable déplacé) : si l'ancien profil était
/// sous le dossier de l'ancien exécutable, même chemin relatif sous le dossier
/// de l'exécutable actuel ; sinon, même chemin sur le lecteur de l'exécutable
/// actuel. `None` si rien ne change.
pub fn chemin_relocalise(
    ancien_profil: &str,
    ancien_exe: &str,
    exe_actuel: &str,
) -> Option<String> {
    let dossier = |c: &str| c.rfind('\\').map(|i| c[..i].to_string());
    let (ancien_dossier, dossier_actuel) = (dossier(ancien_exe)?, dossier(exe_actuel)?);
    let bas = ancien_profil.to_lowercase();
    let prefixe = format!("{}\\", ancien_dossier.to_lowercase());
    let nouveau = if bas.starts_with(&prefixe) && ancien_profil.is_char_boundary(prefixe.len()) {
        format!("{dossier_actuel}\\{}", &ancien_profil[prefixe.len()..])
    } else {
        let lecteur = |c: &str| {
            let b = c.as_bytes();
            (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()).then(|| c[..2].to_string())
        };
        let (l_ancien, l_actuel) = (lecteur(ancien_profil)?, lecteur(exe_actuel)?);
        format!("{l_actuel}{}", &ancien_profil[l_ancien.len()..])
    };
    (!super::lecture::memes_chemins(&nouveau, ancien_profil)).then_some(nouveau)
}

/// Exécutions manquées de la tâche d'un profil : depuis sa date
/// d'enregistrement (heure locale), d'après l'historique du profil. Sans date
/// d'enregistrement connue : depuis le premier début de l'historique, sinon
/// aucune.
pub fn manquees_du_profil(
    p: &Profil,
    enregistree: Option<NaiveDateTime>,
    historique: &[EntreeHistorique],
    maintenant: DateTime<Local>,
) -> Result<Vec<DateTime<Local>>> {
    let Some(pl) = p.planification.as_ref() else {
        return Ok(Vec::new());
    };
    let depuis = match enregistree.and_then(|e| Local.from_local_datetime(&e).earliest()) {
        Some(d) => d,
        None => match historique.iter().map(|e| e.debut).min() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        },
    };
    crate::manquees::manquees(pl, historique, depuis, maintenant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocalisation() {
        assert_eq!(
            chemin_relocalise(
                r"E:\SR\profils\p.toml",
                r"E:\SR\syncrustw.exe",
                r"F:\SR\syncrustw.exe"
            )
            .as_deref(),
            Some(r"F:\SR\profils\p.toml")
        );
        assert_eq!(
            chemin_relocalise(
                r"E:\SR\p.toml",
                r"E:\SR\syncrustw.exe",
                r"G:\Autre\SR\syncrustw.exe"
            )
            .as_deref(),
            Some(r"G:\Autre\SR\p.toml")
        );
        // Profil hors du dossier de l'exécutable : même chemin sur le lecteur actuel.
        assert_eq!(
            chemin_relocalise(
                r"E:\Profils\p.toml",
                r"E:\SR\syncrustw.exe",
                r"F:\SR\syncrustw.exe"
            )
            .as_deref(),
            Some(r"F:\Profils\p.toml")
        );
        assert_eq!(
            chemin_relocalise(
                r"E:\SR\p.toml",
                r"E:\SR\syncrustw.exe",
                r"E:\SR\syncrustw.exe"
            ),
            None
        );
        assert_eq!(
            chemin_relocalise(r"\\h\p\p.toml", r"E:\SR\x.exe", r"F:\SR\x.exe"),
            None
        );
    }
}
