//! Exécution du plan sur le disque (ou simulation sans aucune écriture).

use crate::etat;
use crate::journal::Journal;
use crate::plan::{Action, Plan};
use crate::profil::{Copie, EmplacementVersions, Mode, Profil};
use crate::scan::joindre;
use crate::versions;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Bilan d'une exécution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rapport {
    pub copies: usize,
    pub suppressions: usize,
    pub dossiers_crees: usize,
    /// Octets copiés (ou à copier en simulation).
    pub octets: u64,
    pub erreurs: Vec<String>,
    /// Conflits non résolus, au format « chemin : raison ».
    pub conflits: Vec<String>,
    /// Anomalies non bloquantes (hors information de plan).
    pub avertissements: Vec<String>,
    /// Message du garde-fou (ou de `max_erreurs`, ou du programme « avant »)
    /// si l'exécution a été abandonnée.
    pub abandon: Option<String>,
    pub simulation: bool,
    /// Versions créées dans `$SRV$` (fichiers remplacés ou supprimés conservés).
    /// En simulation : nombre de versions qui seraient créées.
    pub versions_creees: usize,
    /// Fichiers dont la vérification après copie a échoué malgré les nouvelles tentatives.
    pub verifications_echouees: usize,
    /// Fichier de journal écrit, le cas échéant.
    pub journal: Option<std::path::PathBuf>,
}

/// Code de retour : 0 succès, 1 avertissements/conflits, 2 erreurs, 3 abandon du garde-fou.
pub fn code_retour(rapport: &Rapport) -> i32 {
    if rapport.abandon.is_some() {
        3
    } else if !rapport.erreurs.is_empty() {
        2
    } else if !rapport.conflits.is_empty() || !rapport.avertissements.is_empty() {
        1
    } else {
        0
    }
}

/// Fonction de copie injectable (source, destination) : renvoie les octets copiés.
/// Sert aux tests pour simuler une corruption ; l'exécution normale utilise `fs::copy`.
pub type Copieur<'a> = dyn Fn(&Path, &Path) -> io::Result<u64> + 'a;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cote {
    Gauche,
    Droite,
}

impl Cote {
    fn nom(self) -> &'static str {
        match self {
            Cote::Gauche => "gauche",
            Cote::Droite => "droite",
        }
    }
}

struct Contexte<'a> {
    profil: &'a Profil,
    simulation: bool,
    copieur: &'a Copieur<'a>,
    /// Suppressions prévues par le plan, par côté (chemins relatifs) : sert à
    /// prédire, en simulation, quels dossiers seront réellement supprimés.
    prevues_gauche: BTreeSet<&'a str>,
    prevues_droite: BTreeSet<&'a str>,
}

impl Contexte<'_> {
    /// Simulation : le dossier sera-t-il vide (donc supprimé) une fois toutes
    /// les suppressions du plan faites ? Reproduit l'exécution réelle : un
    /// élément non prévu, ou un `$SRV$` (existant, ou créé par la mise en version
    /// d'un fichier supprimé), fait conserver le dossier.
    fn serait_vide(&self, cote: Cote, chemin: &str) -> bool {
        let prevues = match cote {
            Cote::Gauche => &self.prevues_gauche,
            Cote::Droite => &self.prevues_droite,
        };
        let Ok(lecture) = fs::read_dir(joindre(self.racine(cote), chemin)) else {
            return false;
        };
        for element in lecture {
            let Ok(element) = element else {
                return false;
            };
            let nom = element.file_name().to_string_lossy().into_owned();
            let enfant = format!("{chemin}/{nom}");
            if !prevues.contains(enfant.as_str()) {
                return false;
            }
            let est_dossier = element.file_type().is_ok_and(|t| t.is_dir());
            if est_dossier {
                if !self.serait_vide(cote, &enfant) {
                    return false;
                }
            } else if self.doit_versionner(cote, false, &enfant)
                && self.profil.versions.emplacement == EmplacementVersions::ParDossier
            {
                return false;
            }
        }
        true
    }

    fn racine(&self, cote: Cote) -> &Path {
        match cote {
            Cote::Gauche => &self.profil.gauche,
            Cote::Droite => &self.profil.droite,
        }
    }

    /// Refuse toute écriture ou suppression à travers un lien symbolique ou un
    /// point de réanalyse sous la racine du côté `cote` (le chemin de l'élément
    /// et, si une version est prévue, celui de son dossier de versions).
    fn verifier_sans_lien(
        &self,
        cote: Cote,
        chemin: &str,
        avec_versions: bool,
    ) -> Result<(), String> {
        let racine = self.racine(cote);
        verifier_chemin_sans_lien(racine, &joindre(racine, chemin))?;
        if avec_versions {
            let dossier = versions::dossier_versions(racine, chemin, &self.profil.versions);
            verifier_chemin_sans_lien(racine, &dossier)?;
        }
        Ok(())
    }

    /// Une version doit-elle être conservée pour ce fichier de ce côté ?
    fn doit_versionner(&self, cote: Cote, remplacement: bool, chemin: &str) -> bool {
        let actif = match cote {
            Cote::Gauche => self.profil.versions.gauche,
            Cote::Droite => self.profil.versions.droite,
        };
        versions::doit_versionner(&self.profil.versions, actif, remplacement, chemin)
    }
}

/// Exécute le plan. En simulation, rien n'est écrit sur le disque.
/// En mode synchro, l'état de base est mis à jour si tout s'est bien passé.
///
/// Gère la vérification après copie (`profil.copie`), les versions
/// (`profil.versions`) et l'abandon au-delà de `profil.garde.max_erreurs`.
pub fn executer(profil: &Profil, plan: &Plan, simulation: bool, journal: &mut Journal) -> Rapport {
    executer_avec_copieur(profil, plan, simulation, journal, &|src, dst| {
        fs::copy(src, dst)
    })
}

/// Comme [`executer`], avec une fonction de copie fournie (tests de corruption).
#[doc(hidden)]
pub fn executer_avec_copieur(
    profil: &Profil,
    plan: &Plan,
    simulation: bool,
    journal: &mut Journal,
    copieur: &Copieur<'_>,
) -> Rapport {
    let prevues = |gauche: bool| -> BTreeSet<&str> {
        plan.actions
            .iter()
            .filter_map(|a| match a {
                Action::SupprimerGauche(c) if gauche => Some(c.as_str()),
                Action::SupprimerDroite(c) if !gauche => Some(c.as_str()),
                _ => None,
            })
            .collect()
    };
    let ctx = Contexte {
        profil,
        simulation,
        copieur,
        prevues_gauche: prevues(true),
        prevues_droite: prevues(false),
    };
    let mut r = Rapport {
        simulation,
        ..Rapport::default()
    };
    for avert in &plan.avertissements {
        journal.avertissement(avert);
    }
    for (rang, action) in plan.actions.iter().enumerate() {
        match action {
            Action::CopierGaucheVersDroite(c) => copier(
                &ctx,
                Cote::Gauche,
                Cote::Droite,
                c,
                "gauche -> droite",
                &mut r,
                journal,
            ),
            Action::CopierDroiteVersGauche(c) => copier(
                &ctx,
                Cote::Droite,
                Cote::Gauche,
                c,
                "droite -> gauche",
                &mut r,
                journal,
            ),
            Action::CreerDossierGauche(c) => creer_dossier(&ctx, Cote::Gauche, c, &mut r, journal),
            Action::CreerDossierDroite(c) => creer_dossier(&ctx, Cote::Droite, c, &mut r, journal),
            Action::SupprimerGauche(c) => supprimer(&ctx, Cote::Gauche, c, &mut r, journal),
            Action::SupprimerDroite(c) => supprimer(&ctx, Cote::Droite, c, &mut r, journal),
            Action::Conflit(c, raison) => {
                let msg = format!("{c} : {raison}");
                journal.avertissement(&format!("Conflit non résolu, {msg}"));
                r.conflits.push(msg);
            }
        }
        if let Some(max) = profil.garde.max_erreurs {
            if r.erreurs.len() > max as usize {
                let msg = format!("Trop d'erreurs ({max}) : exécution interrompue");
                journal.erreur(&msg);
                journal.info(&format!(
                    "{} action(s) non exécutée(s)",
                    plan.actions.len() - rang - 1
                ));
                r.abandon = Some(msg);
                break;
            }
        }
    }
    if profil.mode == Mode::Synchro && !simulation && r.erreurs.is_empty() && r.abandon.is_none() {
        if let Err(e) = etat::enregistrer_apres_execution(profil, plan) {
            let msg = format!("Mise à jour de l'état de base impossible : {e}");
            journal.erreur(&msg);
            r.erreurs.push(msg);
        }
    }
    journal.info(&format!(
        "Résumé : {} copie(s), {} suppression(s), {} dossier(s) créé(s), {} octet(s), {} version(s), {} conflit(s), {} erreur(s)",
        r.copies,
        r.suppressions,
        r.dossiers_crees,
        r.octets,
        r.versions_creees,
        r.conflits.len(),
        r.erreurs.len()
    ));
    r
}

fn erreur(r: &mut Rapport, journal: &mut Journal, msg: String) {
    journal.erreur(&msg);
    r.erreurs.push(msg);
}

/// Vrai si l'élément est un lien symbolique, ou (Windows, composant
/// intermédiaire) un point de réanalyse : jonction, etc. Le dernier composant
/// n'est refusé que s'il est un lien symbolique, pour ne pas rejeter les
/// fichiers « à la demande » d'un service de synchronisation en ligne.
fn est_lien(meta: &fs::Metadata, dernier: bool) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if !dernier && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = dernier;
    false
}

/// Vérifie qu'aucun composant de `cible` situé SOUS `racine` n'est un lien.
/// Les composants inexistants (à créer) sont acceptés ; la racine elle-même
/// peut être un lien.
fn verifier_chemin_sans_lien(racine: &Path, cible: &Path) -> Result<(), String> {
    let Ok(relatif) = cible.strip_prefix(racine) else {
        return Ok(());
    };
    let composants: Vec<_> = relatif.components().collect();
    let mut courant = racine.to_path_buf();
    for (i, c) in composants.iter().enumerate() {
        courant.push(c.as_os_str());
        match fs::symlink_metadata(&courant) {
            Ok(m) if est_lien(&m, i + 1 == composants.len()) => {
                return Err(format!("chemin traversant un lien : {}", courant.display()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(format!(
                    "chemin non vérifiable ({e}) : {}",
                    courant.display()
                ));
            }
        }
    }
    Ok(())
}

/// Retire la lecture seule d'un élément. Renvoie ses anciennes permissions
/// s'il a été modifié (pour les rétablir), `None` s'il n'y avait rien à faire.
fn rendre_modifiable(chemin: &Path) -> io::Result<Option<fs::Permissions>> {
    let ancien = fs::metadata(chemin)?.permissions();
    let mut nouveau = ancien.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if ancien.mode() & 0o200 != 0 {
            return Ok(None);
        }
        nouveau.set_mode(ancien.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        if !ancien.readonly() {
            return Ok(None);
        }
        #[allow(clippy::permissions_set_readonly_false)]
        nouveau.set_readonly(false);
    }
    fs::set_permissions(chemin, nouveau)?;
    Ok(Some(ancien))
}

/// Le chemin est-il un fichier ordinaire (lien symbolique exclu) ?
fn est_fichier(chemin: &Path) -> bool {
    fs::symlink_metadata(chemin).is_ok_and(|m| m.is_file())
}

fn copier(
    ctx: &Contexte,
    src_cote: Cote,
    dst_cote: Cote,
    chemin: &str,
    sens: &str,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    let src = joindre(ctx.racine(src_cote), chemin);
    let dst = joindre(ctx.racine(dst_cote), chemin);
    journal.detail(&format!("Copie ({sens}) : {chemin}"));
    let meta = match fs::metadata(&src) {
        Ok(m) => m,
        Err(e) => return erreur(r, journal, format!("Copie de {chemin} impossible : {e}")),
    };
    let remplace = est_fichier(&dst);
    let versionne = remplace && ctx.doit_versionner(dst_cote, true, chemin);
    if let Err(m) = ctx.verifier_sans_lien(dst_cote, chemin, versionne) {
        return erreur(r, journal, format!("Copie de {chemin} refusée : {m}"));
    }
    if ctx.simulation {
        r.copies += 1;
        r.octets += meta.len();
        if versionne {
            r.versions_creees += 1;
        }
        return;
    }
    let racine_versionnee = versionne.then(|| ctx.racine(dst_cote));
    match copier_fichier(ctx, &src, &dst, chemin, &meta, racine_versionnee, journal) {
        Ok(succes) => {
            r.copies += 1;
            r.octets += succes.octets;
            if let Some(v) = succes.version {
                r.versions_creees += 1;
                journal.detail(&format!("Version conservée : {}", v.display()));
                purger_versions(ctx, dst_cote, chemin, r, journal);
            }
        }
        Err(EchecCopie::Verification(essais)) => {
            r.verifications_echouees += 1;
            erreur(
                r,
                journal,
                format!(
                    "Copie de {chemin} : vérification échouée après {essais} tentative(s), \
                     la destination d'origine est conservée"
                ),
            );
        }
        Err(e) => erreur(r, journal, format!("Copie de {chemin} impossible : {e}")),
    }
}

/// Purge les anciennes versions d'un fichier (échec : simple avertissement).
fn purger_versions(
    ctx: &Contexte,
    cote: Cote,
    chemin: &str,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    if let Err(e) = versions::purger(
        ctx.racine(cote),
        chemin,
        &ctx.profil.versions,
        versions::maintenant_local(),
    ) {
        let msg = format!(
            "Purge des versions de {chemin} ({}) impossible : {e}",
            cote.nom()
        );
        journal.avertissement(&msg);
        r.avertissements.push(msg);
    }
}

/// Raisons d'échec d'une copie.
#[derive(Debug)]
enum EchecCopie {
    Io(io::Error),
    /// Vérification toujours en échec après ce nombre de tentatives.
    Verification(u32),
    /// Erreur lors de la mise en version du fichier remplacé (déjà détaillée).
    Autre(String),
}

impl std::fmt::Display for EchecCopie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EchecCopie::Io(e) => write!(f, "{e}"),
            EchecCopie::Verification(n) => {
                write!(f, "vérification échouée après {n} tentative(s)")
            }
            EchecCopie::Autre(m) => write!(f, "{m}"),
        }
    }
}

impl From<io::Error> for EchecCopie {
    fn from(e: io::Error) -> Self {
        EchecCopie::Io(e)
    }
}

struct SuccesCopie {
    octets: u64,
    /// Version créée à partir du fichier remplacé, le cas échéant.
    version: Option<PathBuf>,
}

/// Hachage blake3 d'un fichier, lu en flux.
fn hacher(chemin: &Path) -> io::Result<blake3::Hash> {
    let mut fichier = fs::File::open(chemin)?;
    let mut h = blake3::Hasher::new();
    io::copy(&mut fichier, &mut h)?;
    Ok(h.finalize())
}

/// Copie `src` vers `tmp` ; avec `copie.verifier`, compare les hachages et
/// recommence (jusqu'à `essais` fois, `pause_s` secondes entre deux copies).
fn copier_verifie(
    ctx: &Contexte,
    copie: &Copie,
    src: &Path,
    tmp: &Path,
    chemin: &str,
    journal: &mut Journal,
) -> Result<u64, EchecCopie> {
    // Un reste de copie précédente en lecture seule empêcherait de recopier dessus.
    let _ = rendre_modifiable(tmp);
    if !copie.verifier {
        return Ok((ctx.copieur)(src, tmp)?);
    }
    let tentatives = copie.essais.saturating_add(1);
    for tentative in 1..=tentatives {
        if tentative > 1 && copie.pause_s > 0 {
            std::thread::sleep(Duration::from_secs(u64::from(copie.pause_s)));
        }
        let _ = rendre_modifiable(tmp);
        let octets = (ctx.copieur)(src, tmp)?;
        if hacher(src)? == hacher(tmp)? {
            if tentative > 1 {
                journal.avertissement(&format!(
                    "Vérification de {chemin} réussie à la tentative {tentative}"
                ));
            }
            return Ok(octets);
        }
        journal.avertissement(&format!(
            "Vérification de {chemin} échouée (tentative {tentative}/{tentatives})"
        ));
    }
    Err(EchecCopie::Verification(tentatives))
}

/// Copie vers un fichier temporaire voisin, vérifie, restaure la date, met
/// l'éventuel fichier remplacé en version (`racine_versionnee` = racine du côté
/// de destination si une version est demandée), puis renomme.
///
/// Garantie : à tout instant, le contenu d'origine de la destination existe
/// soit à sa place, soit dans `$SRV$` ; si le renommage final échoue après la
/// mise en version, la version est remise à sa place.
fn copier_fichier(
    ctx: &Contexte,
    src: &Path,
    dst: &Path,
    chemin: &str,
    meta: &fs::Metadata,
    racine_versionnee: Option<&Path>,
    journal: &mut Journal,
) -> Result<SuccesCopie, EchecCopie> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut nom = dst.file_name().unwrap_or_default().to_os_string();
    nom.push(".syncrust.tmp");
    let tmp = dst.with_file_name(nom);
    // Un temporaire qui serait un lien ne doit jamais être suivi (la copie et
    // le changement de permissions écriraient ailleurs) : il est supprimé sans
    // être suivi ; un dossier à cet emplacement bloque l'action.
    if let Ok(m) = fs::symlink_metadata(&tmp) {
        if est_lien(&m, false) {
            fs::remove_file(&tmp)
                .or_else(|_| fs::remove_dir(&tmp))
                .map_err(|e| {
                    EchecCopie::Autre(format!(
                        "temporaire {} est un lien impossible à supprimer : {e}",
                        tmp.display()
                    ))
                })?;
        } else if m.is_dir() {
            return Err(EchecCopie::Autre(format!(
                "temporaire {} est un dossier",
                tmp.display()
            )));
        }
    }
    let resultat = (|| {
        let octets = copier_verifie(ctx, &ctx.profil.copie, src, &tmp, chemin, journal)?;
        // `fs::copy` reporte la lecture seule de la source sur le temporaire :
        // on la retire pour poser la date, puis on la rétablit après le renommage.
        let lecture_seule_retiree = rendre_modifiable(&tmp)?.is_some();
        fs::OpenOptions::new()
            .write(true)
            .open(&tmp)?
            .set_modified(meta.modified()?)?;
        let version = match racine_versionnee {
            Some(racine) => {
                let (v, detail) = versions::creer_version_avec_detail(
                    racine,
                    chemin,
                    &ctx.profil.versions,
                    versions::maintenant_local(),
                )
                .map_err(|e| EchecCopie::Autre(format!("mise en version impossible : {e}")))?;
                if let Some(d) = detail {
                    journal.detail(&d);
                }
                Some(v)
            }
            None => None,
        };
        // Une destination existante en lecture seule (remplacement autorisé)
        // ne peut pas être écrasée par le renommage sous Windows.
        let permissions_destination = match fs::symlink_metadata(dst) {
            Ok(m) if m.is_file() => rendre_modifiable(dst).ok().flatten(),
            _ => None,
        };
        if let Err(e) = fs::rename(&tmp, dst) {
            if let Some(p) = permissions_destination {
                let _ = fs::set_permissions(dst, p);
            }
            if let Some(v) = &version {
                if let Err(e2) = fs::rename(v, dst) {
                    return Err(EchecCopie::Autre(format!(
                        "{e} ; remise en place impossible, l'ancien contenu reste dans {} ({e2})",
                        v.display()
                    )));
                }
            }
            return Err(e.into());
        }
        if lecture_seule_retiree {
            if let Err(e) = fs::set_permissions(dst, meta.permissions()) {
                journal.detail(&format!("Lecture seule non rétablie sur {chemin} : {e}"));
            }
        }
        Ok(SuccesCopie { octets, version })
    })();
    if resultat.is_err() {
        // Sous Windows, un fichier en lecture seule ne peut pas être supprimé.
        let _ = rendre_modifiable(&tmp);
        let _ = fs::remove_file(&tmp);
    }
    resultat
}

fn creer_dossier(ctx: &Contexte, cote: Cote, chemin: &str, r: &mut Rapport, journal: &mut Journal) {
    journal.detail(&format!("Création du dossier ({}) : {chemin}", cote.nom()));
    if let Err(m) = ctx.verifier_sans_lien(cote, chemin, false) {
        return erreur(
            r,
            journal,
            format!("Création du dossier {chemin} refusée : {m}"),
        );
    }
    if ctx.simulation {
        r.dossiers_crees += 1;
        return;
    }
    match fs::create_dir_all(joindre(ctx.racine(cote), chemin)) {
        Ok(()) => r.dossiers_crees += 1,
        Err(e) => erreur(
            r,
            journal,
            format!("Création du dossier {chemin} impossible : {e}"),
        ),
    }
}

/// Supprime un fichier ; un refus d'accès sur un fichier en lecture seule
/// (autorisé par le profil) est retenté après avoir retiré la lecture seule.
fn supprimer_fichier(cible: &Path) -> io::Result<()> {
    match fs::remove_file(cible) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => match rendre_modifiable(cible) {
            Ok(Some(ancien)) => fs::remove_file(cible).inspect_err(|_| {
                let _ = fs::set_permissions(cible, ancien);
            }),
            _ => Err(e),
        },
        autre => autre,
    }
}

/// Un dossier ne contenant plus que des dossiers de versions `$SRV$` (directement
/// ou dans des sous-dossiers qui n'en contiennent que) ? Un dossier vide : non.
fn ne_contient_que_versions(dossier: &Path) -> bool {
    let Ok(lecture) = fs::read_dir(dossier) else {
        return false;
    };
    let mut trouve = false;
    for element in lecture {
        let Ok(element) = element else {
            return false;
        };
        let est_versions = versions::est_dossier_versions(&element.file_name().to_string_lossy());
        let est_dossier = element.file_type().is_ok_and(|t| t.is_dir());
        if est_dossier && (est_versions || ne_contient_que_versions(&element.path())) {
            trouve = true;
        } else {
            return false;
        }
    }
    trouve
}

fn supprimer(ctx: &Contexte, cote: Cote, chemin: &str, r: &mut Rapport, journal: &mut Journal) {
    journal.detail(&format!("Suppression ({}) : {chemin}", cote.nom()));
    let cible = joindre(ctx.racine(cote), chemin);
    let meta = fs::symlink_metadata(&cible);
    let est_dossier = meta.as_ref().is_ok_and(|m| m.is_dir());
    if est_dossier && ne_contient_que_versions(&cible) {
        journal.detail(&format!(
            "Dossier conservé (il ne contient plus que {}) : {chemin}",
            versions::NOM_DOSSIER_VERSIONS
        ));
        return;
    }
    let versionne = !est_dossier
        && meta.as_ref().is_ok_and(|m| m.is_file())
        && ctx.doit_versionner(cote, false, chemin);
    if let Err(m) = ctx.verifier_sans_lien(cote, chemin, versionne) {
        return erreur(r, journal, format!("Suppression de {chemin} refusée : {m}"));
    }
    if ctx.simulation {
        // Comme en réel : un dossier qui ne sera pas vide est conservé, pas compté.
        if est_dossier && !ctx.serait_vide(cote, chemin) {
            journal.detail(&format!(
                "Dossier conservé (il contient des éléments exclus ou ignorés) : {chemin}"
            ));
            return;
        }
        r.suppressions += 1;
        if versionne {
            r.versions_creees += 1;
        }
        return;
    }
    if versionne {
        match versions::creer_version_avec_detail(
            ctx.racine(cote),
            chemin,
            &ctx.profil.versions,
            versions::maintenant_local(),
        ) {
            Ok((v, detail)) => {
                if let Some(d) = detail {
                    journal.detail(&d);
                }
                r.suppressions += 1;
                r.versions_creees += 1;
                journal.detail(&format!("Version conservée : {}", v.display()));
                purger_versions(ctx, cote, chemin, r, journal);
            }
            Err(e) => erreur(
                r,
                journal,
                format!("Suppression de {chemin} impossible : {e}"),
            ),
        }
        return;
    }
    let res = match meta {
        Ok(_) if est_dossier => fs::remove_dir(&cible),
        Ok(_) => supprimer_fichier(&cible),
        Err(e) => Err(e),
    };
    match res {
        Ok(()) => r.suppressions += 1,
        // Dossier orphelin dont le contenu est exclu ou ignoré : il est conservé,
        // sans erreur ni avertissement (sinon le code de retour ne serait jamais 0).
        Err(e) if est_dossier && e.kind() == io::ErrorKind::DirectoryNotEmpty => {
            journal.detail(&format!(
                "Dossier conservé (il contient des éléments exclus ou ignorés) : {chemin}"
            ));
        }
        Err(e) => erreur(
            r,
            journal,
            format!("Suppression de {chemin} impossible : {e}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_de_retour() {
        let mut r = Rapport::default();
        assert_eq!(code_retour(&r), 0);
        r.conflits.push("a : x".into());
        assert_eq!(code_retour(&r), 1);
        r.erreurs.push("e".into());
        assert_eq!(code_retour(&r), 2);
        r.abandon = Some("stop".into());
        assert_eq!(code_retour(&r), 3);
    }
}
