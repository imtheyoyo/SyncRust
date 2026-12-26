//! Exécution du plan sur le disque (ou simulation sans aucune écriture).

use crate::etat::{self, EtatEnCours};
use crate::interruption::{controler_action, Interruption};
use crate::journal::Journal;
use crate::liens;
use crate::plan::{Action, Plan};
use crate::profil::{Copie, EmplacementVersions, Mode, Profil};
use crate::scan::{joindre, secondes_unix};
use crate::securite;
use crate::session::Session;
use crate::verrous::{ContenuCopie, LecteurSource, Niveau, OrigineLecture};
use crate::versions;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
    /// Fichiers dont la vérification après copie a échoué malgré les nouvelles
    /// tentatives : seuls les échecs DÉFINITIFS sont comptés (un fichier, une
    /// fois, avec une erreur au rapport). Un échec intermédiaire suivi d'une
    /// réussite à une tentative ultérieure n'est pas compté : il reste visible
    /// au journal (« Vérification de x échouée (tentative 1/3) »). Même règle
    /// pour l'exécuteur disque et l'exécuteur générique (distant).
    pub verifications_echouees: usize,
    /// Fichier de journal écrit, le cas échéant : depuis la v0.5, le JSON
    /// Lines (format natif) ; voir aussi `journal_html` et `journal_texte`.
    pub journal: Option<std::path::PathBuf>,
    /// Rendu HTML du journal (v0.5), s'il a été produit.
    pub journal_html: Option<std::path::PathBuf>,
    /// Rendu texte v0.4 du journal (v0.5, `[journal] texte = true`).
    pub journal_texte: Option<std::path::PathBuf>,
    /// Origine de l'exécution (v0.5).
    pub declencheur: crate::session::Declenchement,
    /// Durée de l'exécution en millisecondes (v0.5).
    pub duree_ms: u64,
    /// Liens symboliques et jonctions recréés (ou à recréer, en simulation).
    pub liens_copies: usize,
    /// Liens physiques recréés à destination.
    pub liens_physiques_crees: usize,
    /// Sécurités NTFS copiées SEULES (action « sécurité » : contenu inchangé).
    pub securites_copiees: usize,
    /// Fichiers lus depuis un instantané VSS.
    pub lus_depuis_instantane: usize,
    /// Nouvelles tentatives de lecture (fichiers verrouillés), tous fichiers confondus.
    pub reessais: usize,
    /// Emplacement distant (v0.4) : transferts repris après une coupure (dans
    /// l'exécution ou depuis une exécution précédente).
    pub reprises: usize,
    /// Octets qui n'ont pas eu à être retransférés grâce aux reprises.
    pub octets_repris: u64,
    /// Reconnexions à un emplacement distant.
    pub reconnexions: usize,
    /// Fichiers écrits côté distant dont la date n'a pas pu être posée (table
    /// des dates utilisée à la place).
    pub dates_non_posees: usize,
    /// Clés d'hôte SFTP mémorisées au premier contact (exécution réelle).
    pub cles_hote_memorisees: usize,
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
    /// Copieur injecté (tests) ; `None` : copie par le [`LecteurSource`].
    copieur: Option<&'a Copieur<'a>>,
    session: &'a Session,
    lecteur: LecteurSource<'a>,
    /// État de base tenu à jour action par action (synchro).
    etat: RefCell<EtatEnCours>,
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
        let Ok(lecture) = fs::read_dir(joindre(self.racine_ecriture(cote), chemin)) else {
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
            let est_lien = element.file_type().is_ok_and(|t| t.is_symlink());
            if est_dossier {
                if !self.serait_vide(cote, &enfant) {
                    return false;
                }
            } else if !est_lien
                && self.doit_versionner(cote, false, &enfant)
                && self.profil.versions.emplacement == EmplacementVersions::ParDossier
            {
                return false;
            }
        }
        true
    }

    /// Racine où ÉCRIRE ou SUPPRIMER du côté `cote` : toujours le dossier du
    /// profil, jamais un instantané.
    fn racine_ecriture(&self, cote: Cote) -> &Path {
        match cote {
            Cote::Gauche => &self.profil.gauche,
            Cote::Droite => &self.profil.droite,
        }
    }

    /// Racine où LIRE le côté `cote` : celle de la session (dossier vivant, ou
    /// instantané VSS en mode `toujours`).
    fn racine_lecture(&self, cote: Cote) -> &Path {
        match cote {
            Cote::Gauche => &self.session.racine_lecture_gauche,
            Cote::Droite => &self.session.racine_lecture_droite,
        }
    }

    /// Copie `src` vers `dst` : par le copieur injecté (tests) ou par le
    /// lecteur de sources (verrous, instantané). La date renvoyée est celle du
    /// contenu réellement lu, lue AVANT la copie.
    fn copier_contenu(&self, src: &Path, dst: &Path) -> io::Result<ContenuCopie> {
        match self.copieur {
            Some(f) => {
                let mtime = fs::metadata(src)?.modified()?;
                let octets = f(src, dst)?;
                Ok(ContenuCopie {
                    octets,
                    mtime,
                    origine: OrigineLecture::Directe,
                    tentatives: 1,
                })
            }
            None => self.lecteur.copier(src, dst),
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
        let racine = self.racine_ecriture(cote);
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
/// En mode synchro, l'état de base est recalculé si tout s'est bien passé,
/// sinon mis à jour pour les seules actions réussies ([`EtatEnCours`]).
///
/// Gère la vérification après copie (`profil.copie`), les versions
/// (`profil.versions`) et l'abandon au-delà de `profil.garde.max_erreurs`.
pub fn executer(profil: &Profil, plan: &Plan, simulation: bool, journal: &mut Journal) -> Rapport {
    executer_session(profil, plan, simulation, journal, &Session::locale(profil))
}

/// Comme [`executer`], avec la [`Session`] de l'exécution : racines de lecture
/// (instantanés VSS), capacités de sécurité NTFS. Les lectures passent par
/// `session.racine_lecture_*`, les écritures et suppressions restent sur les
/// dossiers du profil.
pub fn executer_session(
    profil: &Profil,
    plan: &Plan,
    simulation: bool,
    journal: &mut Journal,
    session: &Session,
) -> Rapport {
    executer_interne(
        profil,
        plan,
        simulation,
        journal,
        session,
        None,
        &Interruption::aucune(),
    )
}

/// Comme [`executer_session`], avec contrôle de l'échéance et de
/// l'annulation avant chaque action (v0.5). Une action commencée se termine ;
/// en cas d'arrêt, les actions restantes ne sont pas exécutées, l'abandon est
/// au rapport (code 3) et l'état de base n'enregistre que les actions
/// réussies.
pub fn executer_session_interruptible(
    profil: &Profil,
    plan: &Plan,
    simulation: bool,
    journal: &mut Journal,
    session: &Session,
    interruption: &Interruption,
) -> Rapport {
    executer_interne(
        profil,
        plan,
        simulation,
        journal,
        session,
        None,
        interruption,
    )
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
    executer_interne(
        profil,
        plan,
        simulation,
        journal,
        &Session::locale(profil),
        Some(copieur),
        &Interruption::aucune(),
    )
}

/// Comme [`executer_avec_copieur`], avec une [`Interruption`] (tests de
/// l'échéance et de l'annulation : le copieur peut déclencher l'arrêt).
#[doc(hidden)]
pub fn executer_avec_copieur_interruptible(
    profil: &Profil,
    plan: &Plan,
    simulation: bool,
    journal: &mut Journal,
    copieur: &Copieur<'_>,
    interruption: &Interruption,
) -> Rapport {
    executer_interne(
        profil,
        plan,
        simulation,
        journal,
        &Session::locale(profil),
        Some(copieur),
        interruption,
    )
}

fn executer_interne(
    profil: &Profil,
    plan: &Plan,
    simulation: bool,
    journal: &mut Journal,
    session: &Session,
    copieur: Option<&Copieur<'_>>,
    interruption: &Interruption,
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
    let mut etat = EtatEnCours::charger(profil, simulation);
    etat.oublier_absents(plan);
    let ctx = Contexte {
        profil,
        simulation,
        copieur,
        session,
        lecteur: LecteurSource::nouveau(&profil.verrous, &session.instantanes),
        etat: RefCell::new(etat),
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
    let mut suppressions_commencees = false;
    for (rang, action) in plan.actions.iter().enumerate() {
        // Échéance et annulation : entre deux actions, jamais au milieu d'une
        // copie (temporaire puis renommage).
        if let Some(msg) = controler_action(interruption, journal, plan.actions.len() - rang) {
            r.abandon = Some(msg);
            break;
        }
        if !suppressions_commencees
            && matches!(
                action,
                Action::SupprimerGauche(_) | Action::SupprimerDroite(_)
            )
        {
            suppressions_commencees = true;
            if let Err(e) = ctx.etat.borrow_mut().avant_suppressions(profil, plan) {
                let msg =
                    format!("État de base non enregistrable ({e}) : aucune suppression propagée");
                journal.erreur(&msg);
                journal.info(&format!(
                    "{} action(s) non exécutée(s)",
                    plan.actions.len() - rang
                ));
                r.abandon = Some(msg);
                break;
            }
        }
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
            Action::CreerDossierGauche(c) => {
                creer_dossier(&ctx, Cote::Droite, Cote::Gauche, c, &mut r, journal)
            }
            Action::CreerDossierDroite(c) => {
                creer_dossier(&ctx, Cote::Gauche, Cote::Droite, c, &mut r, journal)
            }
            Action::SupprimerGauche(c) => supprimer(&ctx, Cote::Gauche, c, &mut r, journal),
            Action::SupprimerDroite(c) => supprimer(&ctx, Cote::Droite, c, &mut r, journal),
            Action::Conflit(c, raison) => {
                let msg = format!("{c} : {raison}");
                journal.avertissement(&format!("Conflit non résolu, {msg}"));
                r.conflits.push(msg);
            }
            Action::CopierLienGaucheVersDroite(c) => copier_lien(
                &ctx,
                Cote::Gauche,
                Cote::Droite,
                c,
                "gauche -> droite",
                &mut r,
                journal,
            ),
            Action::CopierLienDroiteVersGauche(c) => copier_lien(
                &ctx,
                Cote::Droite,
                Cote::Gauche,
                c,
                "droite -> gauche",
                &mut r,
                journal,
            ),
            Action::CopierSecuriteGaucheVersDroite(c) => {
                copier_securite(&ctx, Cote::Gauche, Cote::Droite, c, &mut r, journal)
            }
            Action::CopierSecuriteDroiteVersGauche(c) => {
                copier_securite(&ctx, Cote::Droite, Cote::Gauche, c, &mut r, journal)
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
    // Liens physiques : après toutes les copies (les fichiers existent à
    // destination). Le lot A écrit `liens::creer_liens_physiques`.
    if r.abandon.is_none() && !plan.groupes_liens_physiques.is_empty() {
        let res = liens::creer_liens_physiques(
            &plan.groupes_liens_physiques,
            &profil.droite,
            &profil.versions,
            simulation,
            journal,
        );
        r.liens_physiques_crees += res.crees;
        for m in res.erreurs {
            erreur(&mut r, journal, m);
        }
        for a in res.avertissements {
            journal.avertissement(&a);
            r.avertissements.push(a);
        }
    }
    // Avertissements apparus en cours d'exécution (copie de sécurité désactivée
    // au premier « fonction non gérée ») : jamais silencieux.
    for a in session.securite.prendre_avertissements_tardifs() {
        journal.avertissement(&a);
        r.avertissements.push(a);
    }
    if profil.mode == Mode::Synchro && !simulation {
        let tout_reussi = r.erreurs.is_empty() && r.abandon.is_none();
        r.erreurs.extend(etat::cloturer(
            profil,
            &ctx.etat.borrow(),
            tout_reussi,
            journal,
            || etat::enregistrer_apres_execution(profil, plan),
        ));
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
    if r.liens_copies
        + r.liens_physiques_crees
        + r.securites_copiees
        + r.lus_depuis_instantane
        + r.reessais
        > 0
    {
        journal.info(&format!(
            "Résumé v0.3 : {} lien(s) copié(s), {} lien(s) physique(s), {} sécurité(s) copiée(s), {} lu(s) depuis un instantané, {} nouvelle(s) tentative(s)",
            r.liens_copies,
            r.liens_physiques_crees,
            r.securites_copiees,
            r.lus_depuis_instantane,
            r.reessais
        ));
    }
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
pub(crate) fn verifier_chemin_sans_lien(racine: &Path, cible: &Path) -> Result<(), String> {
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

/// L'absence du chemin est-elle prouvée ? (Accès refusé : non.)
fn absent(chemin: &Path) -> bool {
    matches!(fs::symlink_metadata(chemin), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Écrit dans le journal les lignes produites par le lecteur de sources.
fn vider_messages_lecteur(ctx: &Contexte, journal: &mut Journal) {
    for m in ctx.lecteur.vider_messages() {
        match m.niveau {
            Niveau::Info => journal.info(&m.texte),
            Niveau::Avertissement => journal.avertissement(&m.texte),
        }
    }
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
    let src = joindre(ctx.racine_lecture(src_cote), chemin);
    let dst = joindre(ctx.racine_ecriture(dst_cote), chemin);
    journal.detail(&format!("Copie ({sens}) : {chemin}"));
    // Par le lecteur : un accès refusé sur les attributs suit la même règle que la
    // lecture (repli sur le privilège de sauvegarde si le profil l'autorise).
    let meta = match ctx.lecteur.metadonnees(&src) {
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
    let racine_versionnee = versionne.then(|| ctx.racine_ecriture(dst_cote));
    let resultat = copier_fichier(ctx, &src, &dst, chemin, &meta, racine_versionnee, journal);
    // Nouvelles tentatives, instantané créé, lecture de sauvegarde : lignes du lecteur.
    vider_messages_lecteur(ctx, journal);
    // Réessais des lectures échouées (ceux des réussies sont comptés plus bas).
    r.reessais += ctx.lecteur.prendre_reessais_echoues() as usize;
    match resultat {
        Ok(succes) => {
            r.copies += 1;
            r.octets += succes.octets;
            ctx.etat
                .borrow_mut()
                .fichier(chemin, succes.octets, secondes_unix(succes.mtime));
            if succes.origine == OrigineLecture::Instantane {
                r.lus_depuis_instantane += 1;
            }
            r.reessais += succes.tentatives.saturating_sub(1) as usize;
            if let Some(v) = succes.version {
                r.versions_creees += 1;
                journal.detail(&format!("Version conservée : {}", v.display()));
                purger_versions(ctx, dst_cote, chemin, r, journal);
            }
        }
        Err(echec) => {
            // Ancien contenu resté dans sa version (remise en place
            // impossible) : la destination ne doit pas passer pour supprimée.
            if absent(&dst) {
                ctx.etat.borrow_mut().retirer(chemin);
            }
            let EchecCopie::Verification(essais) = echec else {
                return erreur(
                    r,
                    journal,
                    format!("Copie de {chemin} impossible : {echec}"),
                );
            };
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
        ctx.racine_ecriture(cote),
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
    /// Date posée sur la destination (celle du contenu lu).
    mtime: SystemTime,
    /// D'où le contenu a été lu (instantané VSS, sauvegarde…).
    origine: OrigineLecture,
    /// Tentatives de lecture de la dernière copie (1 = du premier coup).
    tentatives: u32,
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

/// Hachage de la SOURCE, ouverte par le lecteur de sources (même chemin de
/// lecture que la copie : instantané, privilège de sauvegarde).
fn hacher_source(ctx: &Contexte, src: &Path) -> io::Result<blake3::Hash> {
    let mut lecture = ctx.lecteur.ouvrir(src)?;
    let mut h = blake3::Hasher::new();
    io::copy(&mut lecture.fichier, &mut h)?;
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
) -> Result<ContenuCopie, EchecCopie> {
    // Un reste de copie précédente en lecture seule empêcherait de recopier dessus.
    let _ = rendre_modifiable(tmp);
    if !copie.verifier {
        return Ok(ctx.copier_contenu(src, tmp)?);
    }
    let tentatives = copie.essais.saturating_add(1);
    for tentative in 1..=tentatives {
        if tentative > 1 && copie.pause_s > 0 {
            std::thread::sleep(Duration::from_secs(u64::from(copie.pause_s)));
        }
        let _ = rendre_modifiable(tmp);
        let contenu = ctx.copier_contenu(src, tmp)?;
        if hacher_source(ctx, src)? == hacher(tmp)? {
            if tentative > 1 {
                journal.avertissement(&format!(
                    "Vérification de {chemin} réussie à la tentative {tentative}"
                ));
            }
            return Ok(contenu);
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
        let contenu = copier_verifie(ctx, &ctx.profil.copie, src, &tmp, chemin, journal)?;
        // `fs::copy` reporte la lecture seule de la source sur le temporaire :
        // on la retire pour poser la date, puis on la rétablit après le renommage.
        let lecture_seule_retiree = rendre_modifiable(&tmp)?.is_some();
        // La date posée est celle du contenu RÉELLEMENT lu (instantané compris),
        // lue avant la copie : jamais la date « vivante » du fichier source.
        fs::OpenOptions::new()
            .write(true)
            .open(&tmp)?
            .set_modified(contenu.mtime)?;
        // Sécurité NTFS : appliquée au temporaire AVANT la mise en version et le
        // renommage. Un échec laisse la destination inchangée.
        if ctx.session.securite.actif {
            securite::appliquer(src, &tmp, &ctx.session.securite)
                .map_err(|m| EchecCopie::Autre(format!("sécurité NTFS non appliquée : {m}")))?;
        }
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
        Ok(SuccesCopie {
            octets: contenu.octets,
            mtime: contenu.mtime,
            origine: contenu.origine,
            tentatives: contenu.tentatives,
            version,
        })
    })();
    if resultat.is_err() {
        // Sous Windows, un fichier en lecture seule ne peut pas être supprimé.
        let _ = rendre_modifiable(&tmp);
        let _ = fs::remove_file(&tmp);
    }
    resultat
}

/// Crée le dossier `chemin` du côté `cote` ; `src_cote` est le côté dont il
/// provient (source de sa sécurité NTFS, appliquée à la création : l'ACL d'un
/// dossier existant se propage à ses enfants, ce qui serait coûteux).
fn creer_dossier(
    ctx: &Contexte,
    src_cote: Cote,
    cote: Cote,
    chemin: &str,
    r: &mut Rapport,
    journal: &mut Journal,
) {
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
    let dst = joindre(ctx.racine_ecriture(cote), chemin);
    match fs::create_dir_all(&dst) {
        Ok(()) => {
            r.dossiers_crees += 1;
            ctx.etat.borrow_mut().dossier(chemin);
            if ctx.session.securite.actif {
                let src = joindre(ctx.racine_lecture(src_cote), chemin);
                if let Err(m) = securite::appliquer(&src, &dst, &ctx.session.securite) {
                    erreur(
                        r,
                        journal,
                        format!("Sécurité NTFS du dossier {chemin} non appliquée : {m}"),
                    );
                }
            }
        }
        Err(e) => erreur(
            r,
            journal,
            format!("Création du dossier {chemin} impossible : {e}"),
        ),
    }
}

/// Recrée à `dst_cote` le lien `chemin` de `src_cote` (`copier_lien`). Seuls les
/// composants PARENTS sont contrôlés (le lien lui-même peut être remplacé) ; la
/// création, le remplacement et la correction de cible sont faits par
/// [`liens::copier_lien`] (lot A), qui n'agit jamais à travers un lien.
fn copier_lien(
    ctx: &Contexte,
    src_cote: Cote,
    dst_cote: Cote,
    chemin: &str,
    sens: &str,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    journal.detail(&format!("Lien ({sens}) : {chemin}"));
    let parent = chemin.rsplit_once('/').map_or("", |(p, _)| p);
    if let Err(m) = ctx.verifier_sans_lien(dst_cote, parent, false) {
        return erreur(r, journal, format!("Lien {chemin} refusé : {m}"));
    }
    if ctx.simulation {
        r.liens_copies += 1;
        return;
    }
    let src = joindre(ctx.racine_lecture(src_cote), chemin);
    let dst = joindre(ctx.racine_ecriture(dst_cote), chemin);
    // Les cibles absolues sont réécrites par rapport aux racines VIVANTES.
    let racines = (ctx.racine_ecriture(src_cote), ctx.racine_ecriture(dst_cote));
    match liens::copier_lien(&src, &dst, racines, ctx.profil.liens.corriger_cible) {
        Ok(_) => {
            r.liens_copies += 1;
            // Le lien vu de la gauche : la source, ou celui qui vient d'y être écrit.
            let gauche = if src_cote == Cote::Gauche { &src } else { &dst };
            if let Ok(Some(l)) = liens::lire_lien(gauche) {
                ctx.etat.borrow_mut().lien(chemin, &l);
            }
        }
        Err(m) => erreur(r, journal, format!("Lien {chemin} impossible : {m}")),
    }
}

/// Copie la seule sécurité NTFS de `chemin` (le contenu est identique).
fn copier_securite(
    ctx: &Contexte,
    src_cote: Cote,
    dst_cote: Cote,
    chemin: &str,
    r: &mut Rapport,
    journal: &mut Journal,
) {
    journal.detail(&format!(
        "Sécurité ({} -> {}) : {chemin}",
        src_cote.nom(),
        dst_cote.nom()
    ));
    if let Err(m) = ctx.verifier_sans_lien(dst_cote, chemin, false) {
        return erreur(r, journal, format!("Sécurité de {chemin} refusée : {m}"));
    }
    if ctx.simulation {
        r.securites_copiees += 1;
        return;
    }
    if !ctx.session.securite.actif {
        return erreur(
            r,
            journal,
            format!("Sécurité de {chemin} : la copie de sécurité n'est pas active"),
        );
    }
    let src = joindre(ctx.racine_lecture(src_cote), chemin);
    let dst = joindre(ctx.racine_ecriture(dst_cote), chemin);
    match securite::appliquer(&src, &dst, &ctx.session.securite) {
        Ok(()) => r.securites_copiees += 1,
        Err(m) => erreur(
            r,
            journal,
            format!("Sécurité de {chemin} non appliquée : {m}"),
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
    let cible = joindre(ctx.racine_ecriture(cote), chemin);
    let meta = fs::symlink_metadata(&cible);
    // Un lien (symbolique ou jonction) se supprime SEUL : jamais sa cible, jamais
    // de suppression récursive, jamais de version. Seuls les composants PARENTS
    // sont contrôlés (le lien lui-même est l'élément à supprimer).
    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
        let parent = chemin.rsplit_once('/').map_or("", |(p, _)| p);
        if let Err(m) = ctx.verifier_sans_lien(cote, parent, false) {
            return erreur(r, journal, format!("Suppression de {chemin} refusée : {m}"));
        }
        if ctx.simulation {
            r.suppressions += 1;
            return;
        }
        match liens::supprimer_lien(&cible) {
            Ok(()) => {
                r.suppressions += 1;
                ctx.etat.borrow_mut().retirer(chemin);
            }
            Err(e) => erreur(
                r,
                journal,
                format!("Suppression du lien {chemin} impossible : {e}"),
            ),
        }
        return;
    }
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
            ctx.racine_ecriture(cote),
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
                ctx.etat.borrow_mut().retirer(chemin);
                journal.detail(&format!("Version conservée : {}", v.display()));
                purger_versions(ctx, cote, chemin, r, journal);
            }
            Err(e) => {
                if absent(&cible) {
                    ctx.etat.borrow_mut().retirer(chemin);
                }
                erreur(
                    r,
                    journal,
                    format!("Suppression de {chemin} impossible : {e}"),
                )
            }
        }
        return;
    }
    let res = match meta {
        Ok(_) if est_dossier => fs::remove_dir(&cible),
        Ok(_) => supprimer_fichier(&cible),
        Err(e) => Err(e),
    };
    match res {
        Ok(()) => {
            r.suppressions += 1;
            ctx.etat.borrow_mut().retirer(chemin);
        }
        // Dossier orphelin dont le contenu est exclu ou ignoré : il est conservé,
        // sans erreur ni avertissement (sinon le code de retour ne serait jamais 0).
        Err(e) if est_dossier && e.kind() == io::ErrorKind::DirectoryNotEmpty => {
            journal.detail(&format!(
                "Dossier conservé (il contient des éléments exclus ou ignorés) : {chemin}"
            ));
        }
        Err(e) => {
            // Déjà absent (supprimé entre-temps) : supprimé des deux côtés.
            if absent(&cible) {
                ctx.etat.borrow_mut().retirer(chemin);
            }
            erreur(
                r,
                journal,
                format!("Suppression de {chemin} impossible : {e}"),
            )
        }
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
