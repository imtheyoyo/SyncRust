//! Emplacement : destination qui n'est pas un dossier ordinaire (archive ZIP en
//! v0.3, FTP/SFTP en v0.4).
//!
//! Le trait est SYNCHRONE (pas d'asynchrone dans le cœur). Un profil dont les
//! deux côtés sont locaux ne passe PAS par ce trait : `executer.rs` garde ses
//! copies sûres, et le trait ne sert qu'à la destination quand la compression
//! est activée. Dès qu'un côté est distant (v0.4), les DEUX côtés sont vus à
//! travers ce trait (le côté local par `distant::local::EmplacementLocal`).
//!
//! Les méthodes v0.4 ([`Emplacement::lister_dossier`],
//! [`Emplacement::ouvrir_lecture`], [`Emplacement::renommer`]…) ont une
//! implémentation par défaut « non pris en charge » : les archives ZIP n'ont
//! rien à faire. Les chemins sont relatifs à la racine de l'emplacement,
//! séparés par `/` ; le chemin vide désigne la racine elle-même.
//!
//! [`executer_vers_emplacement`] exécute un plan vers un emplacement : seules les
//! actions « gauche vers droite » (copies, créations de dossier) et les
//! suppressions à droite sont possibles, la source n'étant jamais modifiée
//! (`Profil::verifier_coherence` refuse les autres combinaisons).

use crate::erreur::Result;
use crate::executer::Rapport;
use crate::filtre::Filtre;
use crate::interruption::{controler_action, Interruption};
use crate::journal::Journal;
use crate::plan::{Action, Plan};
use crate::profil::{ModeCompression, Profil};
use crate::scan::{joindre, ResultatScan};
use crate::verrous::{LecteurSource, OrigineLecture};
use crate::versions;
use std::path::PathBuf;
use std::time::SystemTime;

/// Métadonnées de la source d'un fichier à écrire. `mtime` est la date du
/// contenu RÉELLEMENT lu (instantané compris), jamais une date « vivante ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetaSource {
    pub taille: u64,
    pub mtime: SystemTime,
}

/// Résultat d'une écriture dans un emplacement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ecriture {
    /// Octets écrits (selon l'emplacement : octets non compressés lus).
    pub octets: u64,
    /// Version de l'ancien contenu conservée (`$SRV$`), le cas échéant.
    pub version: Option<PathBuf>,
    /// Position à partir de laquelle le transfert a été repris (0 : aucune
    /// reprise). Compté dans `Rapport::reprises` et `Rapport::octets_repris`.
    pub repris_depuis: u64,
    /// Reconnexions faites pendant l'écriture.
    pub reconnexions: u32,
    /// La date de la source a été posée sur le fichier écrit (et relue, pour
    /// un emplacement distant). Faux : la table des dates prend le relais.
    pub date_posee: bool,
}

/// Flux source d'une écriture : un `Read` qu'on peut repositionner, pour
/// reprendre un transfert coupé à la position confirmée par le serveur.
pub trait Source: std::io::Read {
    /// Place la lecture à `position` (octets depuis le début).
    fn repositionner(&mut self, position: u64) -> std::io::Result<()>;
}

impl Source for std::fs::File {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        use std::io::Seek;
        self.seek(std::io::SeekFrom::Start(position)).map(|_| ())
    }
}

impl<T: AsRef<[u8]>> Source for std::io::Cursor<T> {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        self.set_position(position);
        Ok(())
    }
}

/// Options d'une écriture décidées par l'exécuteur.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsEcriture {
    /// Chemin relatif où déplacer l'ancien contenu (version `$SRV$`), le cas
    /// échéant. L'ancien contenu n'y est déplacé qu'APRÈS un temporaire
    /// complet, juste avant le renommage final.
    pub version: Option<String>,
    /// Reprise d'un temporaire laissé par une exécution précédente autorisée
    /// (registre de reprise). Faux : un temporaire existant est recommencé.
    pub reprise_autorisee: bool,
}

/// Ce que sait faire un emplacement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capacites {
    /// [`Emplacement::lister_dossier`] et [`Emplacement::ouvrir_lecture`]
    /// sont disponibles (l'emplacement peut être une source).
    pub lecture: bool,
    /// Les dates posées sont conservées à la seconde près.
    pub dates_exactes: bool,
    /// Un renommage peut remplacer atomiquement un fichier existant.
    pub renommage_ecrasant: bool,
    /// Reprise d'un transfert coupé.
    pub reprise: bool,
    /// Les versions sont gérées par l'emplacement lui-même (ZIP), pas par
    /// l'exécuteur.
    pub versions_internes: bool,
}

/// Nature d'un élément listé par [`Emplacement::lister_dossier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatureElement {
    Fichier,
    Dossier,
    /// Lien symbolique : jamais suivi, toujours ignoré par le scan distant.
    Lien,
    /// Autre (périphérique, tube…) : ignoré.
    Autre,
}

/// Élément d'un dossier d'un emplacement (nom simple, sans `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementDistant {
    pub nom: String,
    pub nature: NatureElement,
    /// Taille en octets (0 pour un dossier).
    pub taille: u64,
    /// Date de modification (secondes Unix, UTC), si connue.
    pub mtime: Option<i64>,
    /// Date peu fiable (liste FTP `LIST` à la minute ou au jour).
    pub date_approx: bool,
    /// Date connue au jour près seulement (ligne `LIST` au format année, sans
    /// heure) : `mtime` est le début de ce jour.
    pub date_au_jour: bool,
}

/// Erreur d'un emplacement. `fatale` : l'emplacement est hors d'usage (connexion
/// perdue après tous les essais) ; l'exécuteur arrête alors l'exécution
/// (code 3, état de base non enregistré). Le message ne contient aucun secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErreurEmplacement {
    pub fatale: bool,
    pub message: String,
}

impl ErreurEmplacement {
    /// Erreur sur un élément : l'exécution continue.
    pub fn simple(message: impl Into<String>) -> Self {
        ErreurEmplacement {
            fatale: false,
            message: message.into(),
        }
    }

    /// Emplacement hors d'usage : l'exécution s'arrête.
    pub fn fatale(message: impl Into<String>) -> Self {
        ErreurEmplacement {
            fatale: true,
            message: message.into(),
        }
    }

    /// Opération non prise en charge par cet emplacement.
    pub fn non_pris_en_charge(operation: &str) -> Self {
        ErreurEmplacement::simple(format!(
            "{operation} : non pris en charge par cet emplacement"
        ))
    }
}

impl std::fmt::Display for ErreurEmplacement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ErreurEmplacement {}

impl From<ErreurEmplacement> for String {
    fn from(e: ErreurEmplacement) -> String {
        e.message
    }
}

impl From<String> for ErreurEmplacement {
    fn from(message: String) -> Self {
        ErreurEmplacement::simple(message)
    }
}

/// Destination abstraite. Les chemins sont relatifs, séparés par `/`.
pub trait Emplacement {
    /// Description lisible, pour le journal (sans secret).
    fn description(&self) -> String;
    /// Éléments présents, avec le filtre du profil. Un emplacement inexistant
    /// donne un résultat vide. Un emplacement distant l'implémente par
    /// [`crate::distant::scan::parcourir_arborescence`].
    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan>;
    /// Crée un dossier et ses parents (`mkdir -p`) ; le chemin vide crée la
    /// racine de l'emplacement. Un dossier existant n'est pas une erreur.
    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement>;
    /// Écrit (ou remplace) un fichier avec le flux `source`. Le fichier final
    /// n'est jamais tronqué : en cas d'échec, l'ancien contenu reste en place
    /// (ou dans la version, ou dans `<nom>.ancien.syncrust.tmp`).
    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement>;
    /// Supprime un élément ; renvoie la version conservée le cas échéant.
    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement>;
    /// Termine l'exécution (ex. remplacement atomique d'une archive).
    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String>;
    /// Abandonne l'exécution : l'état précédent de l'emplacement reste intact.
    fn abandonner(&mut self);
    /// Nature d'un élément présent d'après le dernier [`Emplacement::lister`] :
    /// `Some(true)` dossier, `Some(false)` fichier, `None` s'il est absent ou
    /// inconnu. Sert à l'exécuteur à distinguer, en simulation comme en
    /// réel, un remplacement d'une création et un dossier d'un fichier (une
    /// action de suppression ne le dit pas). Défaut : `None`.
    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        let _ = chemin;
        None
    }

    // ---------- v0.4 : implémentations par défaut « non pris en charge » ----------

    /// Capacités de l'emplacement. Défaut : celles d'une archive ZIP (versions
    /// internes, rien d'autre).
    fn capacites(&self) -> Capacites {
        Capacites {
            versions_internes: true,
            ..Capacites::default()
        }
    }

    /// Contenu d'un dossier (`""` : la racine), sans filtre, sans `.` ni `..`.
    /// Un dossier absent donne une erreur non fatale.
    fn lister_dossier(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Vec<ElementDistant>, ErreurEmplacement> {
        let _ = chemin;
        Err(ErreurEmplacement::non_pris_en_charge("liste d'un dossier"))
    }

    /// Élément `chemin` lu seul (une requête : `stat`, `SIZE` + `MDTM`…),
    /// `None` s'il est absent. Sert à relire la date d'un fichier écrit sans
    /// relire tout son dossier. Défaut : liste du dossier parent
    /// ([`element_par_liste`]).
    fn lire_element(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Option<ElementDistant>, ErreurEmplacement> {
        element_par_liste(self, chemin)
    }

    /// Nom simple venu de l'autre côté qui ne peut pas être écrit ici sous le
    /// même nom (traduction des noms : `100%.txt`). `Some((raison,
    /// nom_liste))` : `nom_liste` est le nom sous lequel cet emplacement liste
    /// l'élément qui porte ce nom brut sur le serveur (`100%25.txt`). Le
    /// moteur écarte les deux des deux côtés avant le plan (sinon l'élément
    /// local serait refusé à la copie tandis que son équivalent serveur
    /// serait supprimé en miroir). Défaut : `None`.
    fn nom_intransposable(&self, nom: &str) -> Option<(String, String)> {
        let _ = nom;
        None
    }

    /// La racine de l'emplacement est-elle absente ? `Ok(true)` seulement si
    /// l'absence est prouvée par le serveur (FTP 550, SFTP `NoSuchFile`) ; une
    /// autre réponse est une erreur, jamais une absence. Le moteur refuse ainsi
    /// un côté lu absent (la gauche, et la droite en synchro avec un état de
    /// base) au lieu de le prendre pour un dossier vide, comme pour une gauche
    /// locale en v0.3. Défaut : `Ok(false)`.
    fn racine_absente(&mut self) -> std::result::Result<bool, ErreurEmplacement> {
        Ok(false)
    }

    /// Ouvre un fichier en lecture à partir de `position`.
    fn ouvrir_lecture(
        &mut self,
        chemin: &str,
        position: u64,
    ) -> std::result::Result<Box<dyn Source + '_>, ErreurEmplacement> {
        let _ = (chemin, position);
        Err(ErreurEmplacement::non_pris_en_charge(
            "lecture d'un fichier",
        ))
    }

    /// Renomme `de` en `vers`. N'écrase JAMAIS : si `vers` existe, c'est une
    /// erreur (même si le protocole saurait écraser).
    fn renommer(&mut self, de: &str, vers: &str) -> std::result::Result<(), ErreurEmplacement> {
        let _ = (de, vers);
        Err(ErreurEmplacement::non_pris_en_charge("renommage"))
    }

    /// Pose la date de modification. `Ok(false)` : l'emplacement ne sait pas
    /// poser de date (la table des dates prend le relais).
    fn poser_date(
        &mut self,
        chemin: &str,
        mtime: SystemTime,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        let _ = (chemin, mtime);
        Ok(false)
    }

    /// Taille d'un fichier, `None` s'il est absent.
    fn taille(&mut self, chemin: &str) -> std::result::Result<Option<u64>, ErreurEmplacement> {
        let _ = chemin;
        Err(ErreurEmplacement::non_pris_en_charge("taille d'un fichier"))
    }

    /// Restaure chaque `X.ancien.syncrust.tmp` cité (chemins relatifs des
    /// mises de côté, `ResultatScan::mises_de_cote`) vers `X` quand `X` est
    /// absent, et supprime la mise de côté quand `X` existe (reste d'une
    /// exécution interrompue). Exécution réelle seulement ; renvoie les
    /// avertissements à reporter au rapport (déjà écrits au journal).
    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        let _ = (chemins, j);
        Vec::new()
    }

    /// Vide les avertissements apparus APRÈS le scan (mise de côté qui n'a pas
    /// pu être supprimée…) qui doivent figurer au rapport et donc compter pour
    /// le code de retour. L'exécuteur générique les appelle en fin d'exécution
    /// et les écrit au journal : l'emplacement ne les écrit pas lui-même. Ceux
    /// du scan sont dans `ResultatScan::avertissements`. Les détails déjà
    /// résumés par un compteur du rapport (dates non posées) restent au journal
    /// seul, via `finaliser` : pas de doublon. Défaut : aucun.
    fn prendre_avertissements(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// Élément `chemin` d'après la liste de son dossier parent (nom exact).
pub fn element_par_liste<E: Emplacement + ?Sized>(
    e: &mut E,
    chemin: &str,
) -> std::result::Result<Option<ElementDistant>, ErreurEmplacement> {
    let chemin = chemin.trim_matches('/');
    if chemin.is_empty() {
        return Ok(None);
    }
    let (dossier, nom) = chemin.rsplit_once('/').unwrap_or(("", chemin));
    Ok(e.lister_dossier(dossier)?
        .into_iter()
        .find(|x| x.nom == nom))
}

/// Exécute `plan` vers `dest` (lecture des sources par `lecteur`). Appelle
/// `dest.finaliser` en cas de succès, `dest.abandonner` en cas d'abandon
/// (`max_erreurs`) ou en simulation (le moteur n'y touche pas). Respecte la
/// simulation : aucun appel d'écriture, aucun fichier ouvert en lecture.
///
/// Une erreur sur un élément n'interrompt pas l'exécution (sauf au-delà de
/// `max_erreurs`) : l'élément garde son ancienne version à destination.
pub fn executer_vers_emplacement(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
) -> Rapport {
    executer_vers_emplacement_interruptible(
        p,
        plan,
        simulation,
        j,
        lecteur,
        dest,
        &Interruption::aucune(),
    )
}

/// Comme [`executer_vers_emplacement`], avec contrôle de l'échéance et de
/// l'annulation avant chaque action (v0.5) : en cas d'arrêt, les actions
/// restantes ne sont pas exécutées et `dest.abandonner` est appelé (une
/// archive en cours n'est pas mise en place).
pub fn executer_vers_emplacement_interruptible(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
    interruption: &Interruption,
) -> Rapport {
    let mut r = Rapport {
        simulation,
        ..Rapport::default()
    };
    for avert in &plan.avertissements {
        j.avertissement(avert);
    }
    let racine_lecture = lecteur.racine_lecture(&p.gauche);
    for (rang, action) in plan.actions.iter().enumerate() {
        if let Some(msg) = controler_action(interruption, j, plan.actions.len() - rang) {
            r.abandon = Some(msg);
            break;
        }
        match action {
            Action::CopierGaucheVersDroite(c) => {
                copier(p, &racine_lecture, c, simulation, lecteur, dest, &mut r, j)
            }
            Action::CreerDossierDroite(c) => creer_dossier(c, simulation, dest, &mut r, j),
            Action::SupprimerDroite(c) => supprimer(p, c, simulation, dest, &mut r, j),
            Action::Conflit(c, raison) => {
                let msg = format!("{c} : {raison}");
                j.avertissement(&format!("Conflit non résolu, {msg}"));
                r.conflits.push(msg);
            }
            autre => erreur(
                &mut r,
                j,
                format!(
                    "action non prise en charge vers {} : {autre:?}",
                    dest.description()
                ),
            ),
        }
        if let Some(max) = p.garde.max_erreurs {
            if r.erreurs.len() > max as usize {
                let msg = format!("Trop d'erreurs ({max}) : exécution interrompue");
                j.erreur(&msg);
                j.info(&format!(
                    "{} action(s) non exécutée(s)",
                    plan.actions.len() - rang - 1
                ));
                r.abandon = Some(msg);
                break;
            }
        }
    }
    if r.abandon.is_some() || simulation {
        dest.abandonner();
    } else if let Err(e) = dest.finaliser(j) {
        erreur(
            &mut r,
            j,
            format!("Finalisation de {} : {e}", dest.description()),
        );
    }
    j.info(&format!(
        "Résumé : {} copie(s), {} suppression(s), {} dossier(s) créé(s), {} octet(s), {} version(s), {} conflit(s), {} erreur(s)",
        r.copies,
        r.suppressions,
        r.dossiers_crees,
        r.octets,
        r.versions_creees,
        r.conflits.len(),
        r.erreurs.len()
    ));
    if r.lus_depuis_instantane > 0 {
        j.info(&format!(
            "Résumé v0.3 : {} lu(s) depuis un instantané",
            r.lus_depuis_instantane
        ));
    }
    r
}

fn erreur(r: &mut Rapport, j: &mut Journal, msg: String) {
    j.erreur(&msg);
    r.erreurs.push(msg);
}

/// Chemin relatif sous lequel la version d'un fichier est rangée : en mode
/// `par_fichier`, c'est celui de l'archive du fichier (`x.txt` donne `x.txt.zip`).
fn chemin_de_version(p: &Profil, chemin: &str) -> String {
    if p.compression.mode == ModeCompression::ParFichier {
        crate::compression::par_fichier::chemin_archive(chemin)
    } else {
        chemin.to_string()
    }
}

/// Une version de l'ancien contenu serait-elle conservée ? (`par_fichier` avec
/// `versions.droite` seulement : le mode `unique` n'a pas de versions.)
fn versionnerait(p: &Profil, chemin: &str, remplacement: bool) -> bool {
    p.compression.mode == ModeCompression::ParFichier
        && versions::doit_versionner(&p.versions, p.versions.droite, remplacement, chemin)
}

fn purger(p: &Profil, chemin: &str, r: &mut Rapport, j: &mut Journal) {
    if let Err(e) = versions::purger(
        &p.droite,
        &chemin_de_version(p, chemin),
        &p.versions,
        versions::maintenant_local(),
    ) {
        let msg = format!("Purge des versions de {chemin} (droite) impossible : {e}");
        j.avertissement(&msg);
        r.avertissements.push(msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn copier(
    p: &Profil,
    racine_lecture: &std::path::Path,
    chemin: &str,
    simulation: bool,
    lecteur: &LecteurSource,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    let src = joindre(racine_lecture, chemin);
    j.detail(&format!("Copie (gauche -> droite) : {chemin}"));
    let remplace = dest.est_dossier(chemin) == Some(false);
    if simulation {
        match std::fs::metadata(&src) {
            Ok(m) => {
                r.copies += 1;
                r.octets += m.len();
                if remplace && versionnerait(p, chemin, true) {
                    r.versions_creees += 1;
                }
            }
            Err(e) => erreur(r, j, format!("Copie de {chemin} impossible : {e}")),
        }
        return;
    }
    let ouverture = lecteur.ouvrir(&src);
    // Réessais, instantané, privilège de sauvegarde : messages vers le journal.
    for m in lecteur.vider_messages() {
        match m.niveau {
            crate::verrous::Niveau::Info => j.info(&m.texte),
            crate::verrous::Niveau::Avertissement => j.avertissement(&m.texte),
        }
    }
    let mut lecture = match ouverture {
        Ok(l) => l,
        Err(e) => return erreur(r, j, format!("Copie de {chemin} impossible : {e}")),
    };
    // La date posée est celle du contenu RÉELLEMENT lu (instantané compris).
    let meta = MetaSource {
        taille: lecture.taille,
        mtime: lecture.mtime,
    };
    match dest.ecrire_fichier(
        chemin,
        &mut lecture.fichier,
        &meta,
        &OptionsEcriture::default(),
    ) {
        Ok(e) => {
            r.copies += 1;
            r.octets += e.octets;
            if lecture.origine == OrigineLecture::Instantane {
                r.lus_depuis_instantane += 1;
            }
            if e.octets != meta.taille {
                let msg = format!(
                    "{chemin} : fichier modifié pendant la lecture ({} octets annoncés, {} lus)",
                    meta.taille, e.octets
                );
                j.avertissement(&msg);
                r.avertissements.push(msg);
            }
            if let Some(v) = e.version {
                r.versions_creees += 1;
                j.detail(&format!("Version conservée : {}", v.display()));
                purger(p, chemin, r, j);
            }
        }
        Err(m) => erreur(
            r,
            j,
            format!("Copie de {chemin} impossible : {m} (l'ancienne version est conservée)"),
        ),
    }
}

fn creer_dossier(
    chemin: &str,
    simulation: bool,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    j.detail(&format!("Création du dossier (droite) : {chemin}"));
    if simulation {
        r.dossiers_crees += 1;
        return;
    }
    match dest.creer_dossier(chemin) {
        Ok(()) => r.dossiers_crees += 1,
        Err(m) => erreur(
            r,
            j,
            format!("Création du dossier {chemin} impossible : {m}"),
        ),
    }
}

fn supprimer(
    p: &Profil,
    chemin: &str,
    simulation: bool,
    dest: &mut dyn Emplacement,
    r: &mut Rapport,
    j: &mut Journal,
) {
    j.detail(&format!("Suppression (droite) : {chemin}"));
    let est_dossier = dest.est_dossier(chemin) == Some(true);
    if simulation {
        r.suppressions += 1;
        if !est_dossier && versionnerait(p, chemin, false) {
            r.versions_creees += 1;
        }
        return;
    }
    match dest.supprimer(chemin, est_dossier) {
        Ok(version) => {
            r.suppressions += 1;
            if let Some(v) = version {
                r.versions_creees += 1;
                j.detail(&format!("Version conservée : {}", v.display()));
                purger(p, chemin, r, j);
            }
        }
        Err(m) => erreur(r, j, format!("Suppression de {chemin} impossible : {m}")),
    }
}
