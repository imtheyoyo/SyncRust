//! Journal d'exécution.
//!
//! Depuis la v0.5 (`docs/PLAN_v0.5.md` §4), le journal est une suite
//! d'[`Evenement`]s écrite **au fil de l'eau** en JSON Lines (schéma v1, voir
//! [`schema`]) dans `<base>_AAAAMMJJ-HHMMSS.jsonl`. Le texte v0.4 et la page
//! HTML en sont des rendus ([`texte`], [`html`]). L'API v0.4 est conservée :
//! [`Journal::info`], [`Journal::avertissement`], [`Journal::erreur`],
//! [`Journal::detail`], [`Journal::lignes`] et [`Journal::contenu`] (texte v0.4,
//! octet pour octet). [`Journal::new`] reste un journal en mémoire (plan,
//! tests, sous-étapes).

pub mod html;
pub mod lecture;
pub mod rotation;
pub mod schema;
pub mod texte;

pub use lecture::{dossier_journaux_profil, lire_journal, lire_texte, lister_journaux, JournalLu};
pub use schema::{Entete, Evenement, EvenementNotification, Fin, Ligne, Niveau, Resultat};

use crate::erreur::Erreur;
use crate::profil_v05::OptionsJournal;
use schema::{horodater, LigneJsonl, VERSION_SCHEMA};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeZone};

/// Nombre maximal de noms essayés par [`Journal::ecrire_fichier_unique`].
const ESSAIS_NOM_UNIQUE: u32 = 1000;

/// Intervalle maximal entre deux vidages du tampon du JSONL (les
/// avertissements, erreurs, en-tête, fin et notifications sont écrits tout de
/// suite).
const VIDAGE_MAX: Duration = Duration::from_secs(1);

/// Horloge du journal (remplaçable dans les tests).
pub type Horloge = fn() -> DateTime<Local>;

/// Fichiers produits par un journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FichiersJournal {
    /// JSON Lines (format natif, toujours écrit).
    pub jsonl: PathBuf,
    /// Rendu HTML, si demandé (`[journal] html`, vrai par défaut) et disponible.
    pub html: Option<PathBuf>,
    /// Rendu texte v0.4, si demandé (`[journal] texte`).
    pub texte: Option<PathBuf>,
}

/// JSONL ouvert d'un journal.
#[derive(Debug)]
struct Fichier {
    dossier: PathBuf,
    /// Nom de base commun aux `.jsonl`, `.html` et `.log` (sans extension).
    nom: String,
    ecrivain: Option<BufWriter<fs::File>>,
    dernier_vidage: Instant,
}

/// Journal d'une exécution : événements en mémoire et, s'il a été ouvert par
/// [`Journal::ouvrir`], écrits au fil de l'eau dans un JSONL.
#[derive(Debug)]
pub struct Journal {
    evenements: Vec<Evenement>,
    /// Texte v0.4 des lignes, tenu à jour à chaque ajout.
    lignes: Vec<String>,
    verbeux: bool,
    horloge: Horloge,
    fichier: Option<Fichier>,
    options: OptionsJournal,
    /// Première erreur d'écriture du JSONL (l'écriture s'arrête alors).
    erreur_ecriture: Option<String>,
}

impl Default for Journal {
    fn default() -> Self {
        Journal {
            evenements: Vec::new(),
            lignes: Vec::new(),
            verbeux: false,
            horloge: Local::now,
            fichier: None,
            options: OptionsJournal::default(),
            erreur_ecriture: None,
        }
    }
}

/// Date locale au format `AAAA-MM-JJ HH:MM:SS`.
pub fn formater(date: &DateTime<Local>) -> String {
    date.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Date locale au format compact `AAAAMMJJ-HHMMSS`.
pub fn formater_compact(date: &DateTime<Local>) -> String {
    date.format("%Y%m%d-%H%M%S").to_string()
}

/// Instant correspondant à des secondes Unix, en heure locale.
fn local_depuis(secondes: i64) -> DateTime<Local> {
    Local
        .timestamp_opt(secondes, 0)
        .single()
        .unwrap_or_else(Local::now)
}

/// Horodatage lisible `AAAA-MM-JJ HH:MM:SS`, en heure locale.
pub fn horodatage(secondes: i64) -> String {
    formater(&local_depuis(secondes))
}

/// Horodatage compact pour noms de fichier `AAAAMMJJ-HHMMSS`, en heure locale.
pub fn horodatage_compact(secondes: i64) -> String {
    formater_compact(&local_depuis(secondes))
}

/// Horodatage compact de l'instant présent (heure locale).
pub fn horodatage_compact_maintenant() -> String {
    formater_compact(&Local::now())
}

impl Journal {
    /// Journal en mémoire (aucun fichier). Alias de [`Journal::en_memoire`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Journal en mémoire (plan, tests, sous-étapes).
    pub fn en_memoire() -> Self {
        Self::default()
    }

    /// Ouvre le JSONL de l'exécution dans `dossier` (créé au besoin) sous un
    /// nom UNIQUE : `<base>_<horodatage>.jsonl`, puis `_2`, `_3`… (au plus
    /// 1000 essais). Le nom est réservé par une création exclusive et n'est
    /// retenu que si aucun `.html` ni `.log` du même nom n'existe : les trois
    /// rendus partagent toujours le même nom de base. L'en-tête est écrit
    /// aussitôt (horodaté).
    pub fn ouvrir(
        dossier: &Path,
        base: &str,
        horodatage: &str,
        entete: Entete,
        o: &OptionsJournal,
    ) -> io::Result<Journal> {
        Self::ouvrir_avec_horloge(dossier, base, horodatage, entete, o, Local::now)
    }

    /// Comme [`Journal::ouvrir`], avec une horloge donnée (tests).
    pub fn ouvrir_avec_horloge(
        dossier: &Path,
        base: &str,
        horodatage: &str,
        mut entete: Entete,
        o: &OptionsJournal,
        horloge: Horloge,
    ) -> io::Result<Journal> {
        fs::create_dir_all(dossier)?;
        let mut retenu = None;
        for n in 1..=ESSAIS_NOM_UNIQUE {
            let nom = if n == 1 {
                format!("{base}_{horodatage}")
            } else {
                format!("{base}_{horodatage}_{n}")
            };
            if ["html", "log"]
                .iter()
                .any(|ext| dossier.join(format!("{nom}.{ext}")).exists())
            {
                continue;
            }
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dossier.join(format!("{nom}.jsonl")))
            {
                Ok(f) => {
                    retenu = Some((nom, f));
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        let Some((nom, f)) = retenu else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("aucun nom de journal libre après {ESSAIS_NOM_UNIQUE} essais"),
            ));
        };
        let mut j = Journal {
            horloge,
            fichier: Some(Fichier {
                dossier: dossier.to_path_buf(),
                nom,
                ecrivain: Some(BufWriter::new(f)),
                dernier_vidage: Instant::now(),
            }),
            options: o.clone(),
            ..Journal::default()
        };
        entete.t = horodater(&(j.horloge)());
        j.pousser(Evenement::Debut(entete), true);
        if let Some(e) = &j.erreur_ecriture {
            return Err(io::Error::other(e.clone()));
        }
        Ok(j)
    }

    /// Active ou non les lignes détaillées (une par fichier).
    pub fn avec_verbeux(mut self, verbeux: bool) -> Self {
        self.verbeux = verbeux;
        self
    }

    /// Remplace l'horloge (tests : horodatages figés).
    pub fn avec_horloge(mut self, horloge: Horloge) -> Self {
        self.horloge = horloge;
        self
    }

    pub fn est_verbeux(&self) -> bool {
        self.verbeux
    }

    /// Ajoute un événement en mémoire et l'écrit dans le JSONL ; `vider` force
    /// le vidage du tampon.
    fn pousser(&mut self, e: Evenement, vider: bool) {
        if let Some(f) = self.fichier.as_mut() {
            if let Some(w) = f.ecrivain.as_mut() {
                let resultat = serde_json::to_string(&LigneJsonl {
                    v: VERSION_SCHEMA,
                    e: &e,
                })
                .map_err(io::Error::other)
                .and_then(|l| writeln!(w, "{l}"))
                .and_then(|()| {
                    if vider || f.dernier_vidage.elapsed() >= VIDAGE_MAX {
                        f.dernier_vidage = Instant::now();
                        w.flush()
                    } else {
                        Ok(())
                    }
                });
                if let Err(err) = resultat {
                    f.ecrivain = None;
                    self.erreur_ecriture.get_or_insert_with(|| {
                        format!("écriture du journal {}.jsonl impossible : {err}", f.nom)
                    });
                }
            }
        }
        self.evenements.push(e);
    }

    fn ajouter(&mut self, niveau: Niveau, message: &str) {
        let t = horodater(&(self.horloge)());
        self.lignes.push(texte::ligne(&t, niveau, message));
        let vider = matches!(niveau, Niveau::Avertissement | Niveau::Erreur);
        self.pousser(
            Evenement::Ligne(Ligne {
                t,
                niveau,
                msg: message.to_string(),
            }),
            vider,
        );
    }

    /// Ligne d'information.
    pub fn info(&mut self, message: &str) {
        self.ajouter(Niveau::Info, message);
    }

    /// Ligne d'avertissement.
    pub fn avertissement(&mut self, message: &str) {
        self.ajouter(Niveau::Avertissement, message);
    }

    /// Ligne d'erreur.
    pub fn erreur(&mut self, message: &str) {
        self.ajouter(Niveau::Erreur, message);
    }

    /// Ligne détaillée, écrite seulement en mode verbeux.
    pub fn detail(&mut self, message: &str) {
        if self.verbeux {
            self.ajouter(Niveau::Detail, message);
        }
    }

    /// Lignes au format texte v0.4.
    pub fn lignes(&self) -> &[String] {
        &self.lignes
    }

    /// Événements de l'exécution (en-tête compris, s'il a été ouvert).
    pub fn evenements(&self) -> &[Evenement] {
        &self.evenements
    }

    /// Contenu complet au format texte v0.4, une ligne par entrée.
    pub fn contenu(&self) -> String {
        let mut s = self.lignes.join("\n");
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }

    /// Chemin du JSONL, si le journal a été ouvert dans un fichier.
    pub fn chemin_jsonl(&self) -> Option<PathBuf> {
        self.fichier
            .as_ref()
            .map(|f| f.dossier.join(format!("{}.jsonl", f.nom)))
    }

    /// Nom de base (sans extension) commun aux fichiers de ce journal.
    pub fn nom_base(&self) -> Option<&str> {
        self.fichier.as_ref().map(|f| f.nom.as_str())
    }

    /// Première erreur d'écriture du JSONL, le cas échéant.
    pub fn erreur_ecriture(&self) -> Option<&str> {
        self.erreur_ecriture.as_deref()
    }

    /// Options du journal (`[journal]` du profil).
    pub fn options(&self) -> &OptionsJournal {
        &self.options
    }

    /// Vrai si l'événement `fin` a été écrit.
    pub fn est_termine(&self) -> bool {
        self.evenements
            .iter()
            .any(|e| matches!(e, Evenement::Fin(_)))
    }

    /// Écrit l'événement `fin` (horodaté) et vide le tampon.
    pub fn terminer(&mut self, mut fin: Fin) -> io::Result<()> {
        fin.t = horodater(&(self.horloge)());
        self.pousser(Evenement::Fin(fin), true);
        self.resultat_ecriture()
    }

    /// Ajoute un événement `notification` (après `fin`) et sa ligne texte.
    pub fn ajouter_notification(
        &mut self,
        n: &crate::notification::ResultatNotification,
    ) -> io::Result<()> {
        let t = horodater(&(self.horloge)());
        self.lignes.push(texte::ligne_notification(
            &t, &n.canal, n.reussi, &n.message,
        ));
        self.pousser(
            Evenement::Notification(EvenementNotification {
                t,
                canal: n.canal.clone(),
                reussi: n.reussi,
                msg: n.message.clone(),
            }),
            true,
        );
        self.resultat_ecriture()
    }

    fn resultat_ecriture(&self) -> io::Result<()> {
        match &self.erreur_ecriture {
            Some(e) => Err(io::Error::other(e.clone())),
            None => Ok(()),
        }
    }

    /// Produit les rendus à côté du JSONL, avec le même nom de base : HTML si
    /// `[journal] html` (tant que le rendu HTML n'est pas disponible, lot A,
    /// aucun fichier), texte v0.4 si `[journal] texte`. Erreur si le journal
    /// est en mémoire. Peut être rappelé (après les notifications) : les
    /// rendus sont réécrits ; leurs noms ont été réservés par
    /// [`Journal::ouvrir`] (aucun `.html` ni `.log` de ce nom n'existait).
    pub fn rendre(&self) -> io::Result<FichiersJournal> {
        let f = self.fichier.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "journal en mémoire : aucun fichier",
            )
        })?;
        let mut fichiers = FichiersJournal {
            jsonl: f.dossier.join(format!("{}.jsonl", f.nom)),
            html: None,
            texte: None,
        };
        if self.options.html {
            match html::rendre(&self.evenements) {
                Ok(page) => {
                    let chemin = f.dossier.join(format!("{}.html", f.nom));
                    fs::write(&chemin, page.as_bytes())?;
                    fichiers.html = Some(chemin);
                }
                Err(Erreur::NonImplemente(_)) => {}
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
        if self.options.texte {
            let chemin = f.dossier.join(format!("{}.log", f.nom));
            fs::write(&chemin, self.contenu().as_bytes())?;
            fichiers.texte = Some(chemin);
        }
        Ok(fichiers)
    }

    /// Écrit le journal sous un nom UNIQUE dans `dossier` :
    /// `<base>_AAAAMMJJ-HHMMSS.log`, puis `<base>_AAAAMMJJ-HHMMSS_2.log`,
    /// `_3`… (au plus 1000 essais) si le nom est déjà pris. Le nom est réservé
    /// par une création exclusive : deux exécutions dans la même seconde ne
    /// s'écrasent jamais. Renvoie le chemin écrit.
    pub fn ecrire_fichier_unique(&self, dossier: &Path, base: &str) -> io::Result<PathBuf> {
        self.ecrire_fichier_unique_horodate(dossier, base, &horodatage_compact_maintenant())
    }

    /// Comme [`Journal::ecrire_fichier_unique`], avec l'horodatage compact
    /// fourni (par exemple celui du début de l'exécution).
    pub fn ecrire_fichier_unique_horodate(
        &self,
        dossier: &Path,
        base: &str,
        horodatage: &str,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(dossier)?;
        for n in 1..=ESSAIS_NOM_UNIQUE {
            let nom = if n == 1 {
                format!("{base}_{horodatage}.log")
            } else {
                format!("{base}_{horodatage}_{n}.log")
            };
            let chemin = dossier.join(nom);
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&chemin)
            {
                Ok(mut f) => {
                    f.write_all(self.contenu().as_bytes())?;
                    return Ok(chemin);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("aucun nom de journal libre après {ESSAIS_NOM_UNIQUE} essais"),
        ))
    }

    /// Écrit le journal dans un fichier (le dossier parent est créé au besoin).
    pub fn ecrire_fichier(&self, chemin: &Path) -> io::Result<()> {
        if let Some(parent) = chemin.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(chemin, self.contenu())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_en_heure_locale() {
        let date = Local.with_ymd_and_hms(2000, 2, 29, 1, 1, 1).unwrap();
        assert_eq!(formater(&date), "2000-02-29 01:01:01");
        assert_eq!(formater_compact(&date), "20000229-010101");
        let date = Local.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        assert_eq!(formater_compact(&date), "20260101-000000");
    }

    #[test]
    fn horodatage_depuis_secondes_est_local() {
        let attendu = Local.timestamp_opt(1_767_225_600, 0).unwrap();
        assert_eq!(horodatage(1_767_225_600), formater(&attendu));
        assert_eq!(
            horodatage_compact(1_767_225_600),
            formater_compact(&attendu)
        );
    }

    #[test]
    fn lignes_horodatees() {
        let mut j = Journal::new();
        j.info("x");
        let l = &j.lignes()[0];
        assert!(l.starts_with('[') && l.as_bytes()[11] == b' ' && l.contains("] x"));
    }

    #[test]
    fn detail_seulement_en_verbeux() {
        let mut j = Journal::new();
        j.info("début");
        j.detail("copie a");
        assert_eq!(j.lignes().len(), 1);
        let mut v = Journal::new().avec_verbeux(true);
        v.detail("copie a");
        v.erreur("oups");
        assert_eq!(v.lignes().len(), 2);
        assert!(v.lignes()[1].contains("ERREUR : oups"));
    }

    #[test]
    fn noms_de_journal_uniques_dans_la_meme_seconde() {
        let d = tempfile::tempdir().unwrap();
        let mut j = Journal::new();
        j.info("un");
        let a = j
            .ecrire_fichier_unique_horodate(d.path(), "p", "20260101-000000")
            .unwrap();
        let b = j
            .ecrire_fichier_unique_horodate(d.path(), "p", "20260101-000000")
            .unwrap();
        let c = j
            .ecrire_fichier_unique_horodate(d.path(), "p", "20260101-000000")
            .unwrap();
        assert_eq!(a.file_name().unwrap(), "p_20260101-000000.log");
        assert_eq!(b.file_name().unwrap(), "p_20260101-000000_2.log");
        assert_eq!(c.file_name().unwrap(), "p_20260101-000000_3.log");
        assert!(std::fs::read_to_string(&b).unwrap().contains("un"));
        // Un journal existant n'est jamais écrasé.
        std::fs::write(&a, "ancien").unwrap();
        let _ = j
            .ecrire_fichier_unique_horodate(d.path(), "p", "20260101-000000")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "ancien");
    }

    #[test]
    fn nom_unique_avec_l_heure_courante() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::new();
        let a = j
            .ecrire_fichier_unique(d.path().join("sous").as_path(), "x")
            .unwrap();
        let b = j
            .ecrire_fichier_unique(&d.path().join("sous"), "x")
            .unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn ecriture_fichier() {
        let d = tempfile::tempdir().unwrap();
        let mut j = Journal::new();
        j.info("bonjour");
        let f = d.path().join("sous").join("j.log");
        j.ecrire_fichier(&f).unwrap();
        assert!(std::fs::read_to_string(f).unwrap().contains("bonjour"));
    }

    fn horloge_figee() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 14, 21, 30, 5).unwrap()
    }

    fn entete() -> Entete {
        Entete::nouveau(
            "Photos",
            None,
            "miroir",
            false,
            crate::session::Declenchement::Manuel,
        )
    }

    #[test]
    fn texte_identique_au_format_v04_octet_pour_octet() {
        let d = tempfile::tempdir().unwrap();
        let o = OptionsJournal {
            texte: true,
            ..OptionsJournal::default()
        };
        let mut j = Journal::ouvrir_avec_horloge(
            d.path(),
            "Photos",
            "20261214-213005",
            entete(),
            &o,
            horloge_figee,
        )
        .unwrap()
        .avec_verbeux(true);
        j.info("Début");
        j.info("Profil : Photos");
        j.avertissement("a « b »");
        j.erreur("c\\d");
        j.detail("Copie G->D Sous\\a.txt");
        j.info("Fin");
        // Format v0.4 écrit à la main (horloge figée).
        let attendu = "[2026-12-14 21:30:05] Début\n\
                       [2026-12-14 21:30:05] Profil : Photos\n\
                       [2026-12-14 21:30:05] AVERTISSEMENT : a « b »\n\
                       [2026-12-14 21:30:05] ERREUR : c\\d\n\
                       [2026-12-14 21:30:05]   Copie G->D Sous\\a.txt\n\
                       [2026-12-14 21:30:05] Fin\n";
        assert_eq!(j.contenu(), attendu);
        assert_eq!(texte::rendre(j.evenements()), attendu);
        j.terminer(Fin::nouveau(1, 12, serde_json::json!({"copies":0})))
            .unwrap();
        let f = j.rendre().unwrap();
        assert_eq!(f.jsonl.file_name().unwrap(), "Photos_20261214-213005.jsonl");
        assert_eq!(std::fs::read_to_string(f.texte.unwrap()).unwrap(), attendu);
        assert_eq!(lire_texte(&f.jsonl).unwrap(), attendu);
        // HTML : produit par défaut, à côté du JSONL.
        assert_eq!(
            f.html.unwrap().file_name().unwrap(),
            "Photos_20261214-213005.html"
        );
        // JSONL valide, `v = 1` sur chaque ligne, en-tête puis lignes puis fin.
        let jsonl = std::fs::read_to_string(&f.jsonl).unwrap();
        let lignes: Vec<serde_json::Value> = jsonl
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lignes.len(), 8);
        assert!(lignes.iter().all(|l| l["v"] == 1));
        assert_eq!(lignes[0]["type"], "debut");
        assert_eq!(lignes[0]["profil"], "Photos");
        assert_eq!(lignes[0]["declencheur"]["type"], "manuel");
        assert_eq!(lignes[3]["niveau"], "avertissement");
        assert_eq!(lignes[7]["type"], "fin");
        assert_eq!(lignes[7]["resultat"], "avertissements");
        assert!(j.est_termine());
    }

    #[test]
    fn noms_uniques_partages_par_les_rendus() {
        let d = tempfile::tempdir().unwrap();
        let o = OptionsJournal::default();
        let a = Journal::ouvrir(d.path(), "p", "20260101-000000", entete(), &o).unwrap();
        let b = Journal::ouvrir(d.path(), "p", "20260101-000000", entete(), &o).unwrap();
        assert_eq!(a.nom_base(), Some("p_20260101-000000"));
        assert_eq!(b.nom_base(), Some("p_20260101-000000_2"));
        // Un ancien .log du même nom : le nom suivant est pris.
        std::fs::write(d.path().join("p_20260101-000000_3.log"), "ancien").unwrap();
        let c = Journal::ouvrir(d.path(), "p", "20260101-000000", entete(), &o).unwrap();
        assert_eq!(c.nom_base(), Some("p_20260101-000000_4"));
        assert_eq!(
            std::fs::read_to_string(d.path().join("p_20260101-000000_3.log")).unwrap(),
            "ancien"
        );
        // Journal en mémoire : pas de rendu.
        assert!(Journal::en_memoire().rendre().is_err());
        assert!(Journal::new().chemin_jsonl().is_none());
    }

    #[test]
    fn notification_apres_la_fin() {
        let d = tempfile::tempdir().unwrap();
        let mut j = Journal::ouvrir_avec_horloge(
            d.path(),
            "p",
            "x",
            entete(),
            &OptionsJournal::default(),
            horloge_figee,
        )
        .unwrap();
        j.terminer(Fin::nouveau(0, 1, serde_json::Value::Null))
            .unwrap();
        j.ajouter_notification(&crate::notification::ResultatNotification {
            canal: "webhook".into(),
            reussi: false,
            message: "délai dépassé".into(),
        })
        .unwrap();
        assert_eq!(
            j.contenu(),
            "[2026-12-14 21:30:05] AVERTISSEMENT : Notification (webhook) échouée : délai dépassé\n"
        );
        let jsonl = std::fs::read_to_string(j.chemin_jsonl().unwrap()).unwrap();
        let derniere: serde_json::Value =
            serde_json::from_str(jsonl.lines().last().unwrap()).unwrap();
        assert_eq!(derniere["type"], "notification");
        assert_eq!(derniere["reussi"], false);
    }

    /// Sous-processus : ouvre un journal, écrit, puis s'arrête sans `fin` ni
    /// destructeurs (`process::exit`).
    #[test]
    fn journal_present_et_incomplet_si_le_processus_s_arrete() {
        if let Ok(dossier) = std::env::var("SYNCRUST_TEST_JOURNAL_INTERROMPU") {
            let mut j = Journal::ouvrir(
                Path::new(&dossier),
                "p",
                "20260101-000000",
                entete(),
                &OptionsJournal::default(),
            )
            .unwrap();
            j.info("Début");
            j.avertissement("en cours");
            std::process::exit(0);
        }
        let d = tempfile::tempdir().unwrap();
        let statut = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "journal::tests::journal_present_et_incomplet_si_le_processus_s_arrete",
                "--nocapture",
            ])
            .env("SYNCRUST_TEST_JOURNAL_INTERROMPU", d.path())
            .status()
            .unwrap();
        assert!(statut.success());
        let chemin = d.path().join("p_20260101-000000.jsonl");
        let contenu = std::fs::read_to_string(&chemin).unwrap();
        let (evenements, incomplet) = lecture::evenements_jsonl(&contenu);
        assert!(incomplet, "{contenu}");
        assert_eq!(evenements.len(), 3, "{contenu}");
        assert!(lire_texte(&chemin)
            .unwrap()
            .contains("AVERTISSEMENT : en cours"));
    }
}
