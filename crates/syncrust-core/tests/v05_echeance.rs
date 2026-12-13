//! Lot B v0.5 : durée maximale (échéance) et annulation, contrôlées entre deux
//! dossiers du scan et entre deux actions (disque, archive, emplacements).
//!
//! Critères : abandon code 3 avec « durée maximale dépassée » ou « exécution
//! annulée », aucun fichier à moitié copié, aucun `*.syncrust.tmp` restant,
//! état de base non enregistré, actions restantes comptées au journal ; une
//! synchro interrompue puis relancée ne propage aucune suppression.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use syncrust_core::distant::memoire::EmplacementMemoire;
use syncrust_core::executer::executer_avec_copieur_interruptible;
use syncrust_core::interruption::{Interruption, MESSAGE_ANNULEE, MESSAGE_DUREE};
use syncrust_core::journal::lire_texte;
use syncrust_core::scan::{scanner_avec, OptionsScan};
use syncrust_core::{
    code_retour, lancer_avec_options, planifier, scanner, Ecriture, ElementDistant, Emplacement,
    Erreur, ErreurEmplacement, Etat, Filtre, Journal, MetaSource, Mode, OptionsEcriture,
    OptionsLancement, Profil, Programme, ResultatScan, Source,
};
use syncrust_core::{CibleDistante, ContexteDistant, FabriqueDistant, OptionsDistant, Ouverture};

const T: i64 = 1_700_000_000;

/// Drapeau d'annulation partagé.
fn drapeau() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// Tous les fichiers sous `racine` (chemins relatifs avec `/`).
fn fichiers(racine: &Path) -> Vec<String> {
    fn visiter(base: &Path, d: &Path, sortie: &mut Vec<String>) {
        let Ok(lecture) = fs::read_dir(d) else {
            return;
        };
        for e in lecture.flatten() {
            let p = e.path();
            if p.is_dir() {
                visiter(base, &p, sortie);
            } else {
                let rel = p.strip_prefix(base).unwrap().to_string_lossy();
                sortie.push(rel.replace('\\', "/"));
            }
        }
    }
    let mut v = Vec::new();
    visiter(racine, racine, &mut v);
    v.sort();
    v
}

fn aucun_temporaire(racine: &Path) {
    let t: Vec<String> = fichiers(racine)
        .into_iter()
        .filter(|f| f.to_lowercase().ends_with(".syncrust.tmp"))
        .collect();
    assert!(t.is_empty(), "temporaires restants : {t:?}");
}

struct Banc {
    tmp: tempfile::TempDir,
    g: PathBuf,
    d: PathBuf,
}

impl Banc {
    fn nouveau(n: usize) -> Banc {
        let tmp = tempfile::tempdir().unwrap();
        let g = tmp.path().join("g");
        let d = tmp.path().join("d");
        fs::create_dir_all(g.join("sous")).unwrap();
        fs::create_dir_all(&d).unwrap();
        for i in 0..n {
            fs::write(
                g.join(format!("f{i}.txt")),
                format!("contenu {i}").repeat(100),
            )
            .unwrap();
        }
        fs::write(g.join("sous/s.txt"), "s").unwrap();
        Banc { tmp, g, d }
    }

    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("p", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p
    }

    fn journaux(&self) -> PathBuf {
        self.tmp.path().join("journaux")
    }

    fn options(&self) -> OptionsLancement {
        OptionsLancement {
            dossier_donnees: Some(self.tmp.path().join("data")),
            ..OptionsLancement::default()
        }
    }
}

// ------------------------------------------------------------------ scan

#[test]
fn le_scan_disque_s_arrete_entre_deux_dossiers() {
    let b = Banc::nouveau(2);
    let p = b.profil(Mode::Sauvegarde);
    let f = Filtre::depuis_profil(&p).unwrap();
    let o = OptionsScan::depuis_profil(&p, &f, false, None);
    // Sans interruption active : scan complet.
    assert!(scanner_avec(&b.g, &o).unwrap().entrees.len() >= 3);
    let a = drapeau();
    a.store(true, Ordering::SeqCst);
    let i = Interruption::nouvelle(None, Some(a));
    {
        let _portee = i.activer();
        match scanner_avec(&b.g, &o) {
            Err(Erreur::Interrompue(m)) => assert_eq!(m, MESSAGE_ANNULEE),
            autre => panic!("attendu : interruption, obtenu {autre:?}"),
        }
    }
    // Portée terminée : de nouveau complet.
    assert!(scanner_avec(&b.g, &o).is_ok());
    // Échéance passée.
    let i = Interruption::nouvelle(Some(Instant::now() - Duration::from_millis(1)), None);
    let _portee = i.activer();
    match scanner_avec(&b.g, &o) {
        Err(Erreur::Interrompue(m)) => assert_eq!(m, MESSAGE_DUREE),
        autre => panic!("attendu : interruption, obtenu {autre:?}"),
    }
}

// ------------------------------------------------------------ exécuteur

/// Plan d'un profil disque.
fn plan_de(p: &Profil) -> syncrust_core::Plan {
    let f = Filtre::depuis_profil(p).unwrap();
    let g = scanner(&p.gauche, &f, &p.attributs).unwrap();
    let d = scanner(&p.droite, &f, &p.attributs).unwrap();
    let base = Etat::charger(p).unwrap();
    planifier(p, &g, &d, base.as_ref())
}

#[test]
fn executeur_disque_annulation_apres_la_deuxieme_copie() {
    let b = Banc::nouveau(5);
    let p = b.profil(Mode::Sauvegarde);
    let plan = plan_de(&p);
    let total = plan.actions.len();
    let a = drapeau();
    let n = AtomicUsize::new(0);
    let copieur = |src: &Path, dst: &Path| {
        let octets = fs::copy(src, dst)?;
        // L'annulation arrive PENDANT la deuxième copie : elle se termine.
        if n.fetch_add(1, Ordering::SeqCst) == 1 {
            a.store(true, Ordering::SeqCst);
        }
        Ok(octets)
    };
    let mut j = Journal::new();
    let i = Interruption::nouvelle(None, Some(a.clone()));
    let r = executer_avec_copieur_interruptible(&p, &plan, false, &mut j, &copieur, &i);
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE));
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.copies, 2, "{r:?}");
    // Actions restantes : celles qui suivent la deuxième copie.
    let restantes = total
        - plan
            .actions
            .iter()
            .scan(0usize, |copies, a| {
                if *copies >= 2 {
                    return None;
                }
                if matches!(a, syncrust_core::Action::CopierGaucheVersDroite(_)) {
                    *copies += 1;
                }
                Some(())
            })
            .count();
    assert!(
        j.lignes()
            .iter()
            .any(|l| l.contains(&format!("{restantes} action(s) non exécutée(s)"))),
        "{:?}",
        j.lignes()
    );
    // Les fichiers copiés sont complets ; les autres absents ; aucun temporaire.
    for f in fichiers(&b.d) {
        assert_eq!(
            fs::read(b.d.join(&f)).unwrap(),
            fs::read(b.g.join(&f)).unwrap(),
            "{f}"
        );
    }
    assert_eq!(fichiers(&b.d).len(), 2);
    aucun_temporaire(&b.d);
}

#[test]
fn executeur_disque_echeance_depassee_pendant_une_copie() {
    let b = Banc::nouveau(4);
    let p = b.profil(Mode::Sauvegarde);
    let plan = plan_de(&p);
    let echeance = Instant::now() + Duration::from_millis(200);
    let copieur = |src: &Path, dst: &Path| {
        // Copie longue : l'échéance passe pendant la première copie.
        std::thread::sleep(Duration::from_millis(300));
        fs::copy(src, dst)
    };
    let mut j = Journal::new();
    let i = Interruption::nouvelle(Some(echeance), None);
    let r = executer_avec_copieur_interruptible(&p, &plan, false, &mut j, &copieur, &i);
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_DUREE));
    assert_eq!(r.copies, 1);
    assert!(j.lignes().iter().any(|l| l.contains(MESSAGE_DUREE)));
    aucun_temporaire(&b.d);
}

#[test]
fn executeur_disque_synchro_interrompue_n_enregistre_pas_l_etat() {
    let b = Banc::nouveau(3);
    let p = b.profil(Mode::Synchro);
    let plan = plan_de(&p);
    let a = drapeau();
    let copieur = |src: &Path, dst: &Path| {
        let o = fs::copy(src, dst)?;
        a.store(true, Ordering::SeqCst);
        Ok(o)
    };
    let i = Interruption::nouvelle(None, Some(a.clone()));
    let r =
        executer_avec_copieur_interruptible(&p, &plan, false, &mut Journal::new(), &copieur, &i);
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE));
    assert!(Etat::charger(&p).unwrap().is_none(), "état enregistré");
}

#[test]
fn executeur_sans_interruption_inchange() {
    let b = Banc::nouveau(3);
    let p = b.profil(Mode::Sauvegarde);
    let plan = plan_de(&p);
    let copieur = |src: &Path, dst: &Path| fs::copy(src, dst);
    // Échéance lointaine et drapeau baissé : comme sans rien.
    let i = Interruption::nouvelle(
        Some(Instant::now() + Duration::from_secs(3600)),
        Some(drapeau()),
    );
    let r =
        executer_avec_copieur_interruptible(&p, &plan, false, &mut Journal::new(), &copieur, &i);
    assert!(r.abandon.is_none());
    assert_eq!(r.copies, 4);
    assert_eq!(code_retour(&r), 0);
}

// ---------------------------------------------------------------- moteur

/// Programme « avant » qui dure environ une seconde.
fn programme_lent() -> Programme {
    let (commande, arguments): (&str, Vec<String>) = if cfg!(windows) {
        ("ping", vec!["-n".into(), "2".into(), "127.0.0.1".into()])
    } else {
        ("sleep", vec!["1".into()])
    };
    Programme {
        commande: commande.into(),
        arguments,
        attendre: true,
        ..Programme::default()
    }
}

#[test]
fn moteur_echeance_depassee_avant_le_scan_disque() {
    let b = Banc::nouveau(3);
    let mut p = b.profil(Mode::Synchro);
    // L'échéance passe pendant le programme « avant » : le contrôle d'avant
    // le scan est passé, le scan s'arrête à son premier dossier.
    p.programme_avant = Some(programme_lent());
    let o = OptionsLancement {
        echeance: Some(Instant::now() + Duration::from_millis(300)),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux(), &o).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_DUREE), "{r:?}");
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.copies, 0);
    assert!(fichiers(&b.d).is_empty());
    assert!(Etat::charger(&p).unwrap().is_none());
    let texte = lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(texte.contains(MESSAGE_DUREE), "{texte}");
}

#[test]
fn moteur_annulation_avant_tout_ne_lance_rien() {
    let b = Banc::nouveau(2);
    let p = b.profil(Mode::Sauvegarde);
    let a = drapeau();
    a.store(true, Ordering::SeqCst);
    let o = OptionsLancement {
        annulation: Some(a),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux(), &o).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE));
    assert!(fichiers(&b.d).is_empty());
}

#[test]
fn moteur_sans_echeance_ni_annulation_inchange() {
    let b = Banc::nouveau(3);
    let p = b.profil(Mode::Miroir);
    let o = OptionsLancement {
        echeance: Some(Instant::now() + Duration::from_secs(3600)),
        annulation: Some(drapeau()),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux(), &o).unwrap();
    assert!(r.abandon.is_none());
    assert_eq!(code_retour(&r), 0);
    assert_eq!(fichiers(&b.d), fichiers(&b.g));
}

// ------------------------------------------- moteur, emplacements (distant)

/// Emplacement en mémoire qui lève le drapeau d'annulation après un nombre
/// d'opérations (listes de dossiers, lectures, écritures). L'opération en
/// cours se termine normalement.
#[derive(Clone)]
struct Espion {
    interne: EmplacementMemoire,
    drapeau: Arc<AtomicBool>,
    apres_listes: Option<usize>,
    apres_lectures: Option<usize>,
    apres_ecritures: Option<usize>,
    listes: Arc<AtomicUsize>,
    lectures: Arc<AtomicUsize>,
    ecritures: Arc<AtomicUsize>,
}

impl Espion {
    fn nouveau(interne: &EmplacementMemoire, drapeau: &Arc<AtomicBool>) -> Espion {
        Espion {
            interne: interne.clone(),
            drapeau: drapeau.clone(),
            apres_listes: None,
            apres_lectures: None,
            apres_ecritures: None,
            listes: Arc::default(),
            lectures: Arc::default(),
            ecritures: Arc::default(),
        }
    }

    fn compter(&self, compteur: &AtomicUsize, seuil: Option<usize>) {
        let n = compteur.fetch_add(1, Ordering::SeqCst) + 1;
        if seuil.is_some_and(|s| n >= s) {
            self.drapeau.store(true, Ordering::SeqCst);
        }
    }
}

impl Emplacement for Espion {
    fn description(&self) -> String {
        self.interne.description()
    }
    fn lister(&mut self, filtre: &Filtre) -> syncrust_core::Result<ResultatScan> {
        // Même parcours que l'emplacement en mémoire, par `lister_dossier`
        // de l'espion (donc compté).
        syncrust_core::distant::scan::parcourir_arborescence(self, filtre)
    }
    fn creer_dossier(&mut self, chemin: &str) -> Result<(), ErreurEmplacement> {
        self.interne.creer_dossier(chemin)
    }
    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> Result<Ecriture, ErreurEmplacement> {
        let r = self.interne.ecrire_fichier(chemin, source, meta, options);
        self.compter(&self.ecritures, self.apres_ecritures);
        r
    }
    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> Result<Option<PathBuf>, ErreurEmplacement> {
        self.interne.supprimer(chemin, est_dossier)
    }
    fn finaliser(&mut self, journal: &mut Journal) -> Result<(), String> {
        self.interne.finaliser(journal)
    }
    fn abandonner(&mut self) {
        self.interne.abandonner()
    }
    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        self.interne.est_dossier(chemin)
    }
    fn capacites(&self) -> syncrust_core::Capacites {
        self.interne.capacites()
    }
    fn lister_dossier(&mut self, chemin: &str) -> Result<Vec<ElementDistant>, ErreurEmplacement> {
        let r = self.interne.lister_dossier(chemin);
        self.compter(&self.listes, self.apres_listes);
        r
    }
    fn lire_element(&mut self, chemin: &str) -> Result<Option<ElementDistant>, ErreurEmplacement> {
        self.interne.lire_element(chemin)
    }
    fn nom_intransposable(&self, nom: &str) -> Option<(String, String)> {
        self.interne.nom_intransposable(nom)
    }
    fn racine_absente(&mut self) -> Result<bool, ErreurEmplacement> {
        self.interne.racine_absente()
    }
    fn ouvrir_lecture(
        &mut self,
        chemin: &str,
        position: u64,
    ) -> Result<Box<dyn Source + '_>, ErreurEmplacement> {
        self.compter(&self.lectures, self.apres_lectures);
        self.interne.ouvrir_lecture(chemin, position)
    }
    fn renommer(&mut self, de: &str, vers: &str) -> Result<(), ErreurEmplacement> {
        self.interne.renommer(de, vers)
    }
    fn poser_date(
        &mut self,
        chemin: &str,
        mtime: std::time::SystemTime,
    ) -> Result<bool, ErreurEmplacement> {
        self.interne.poser_date(chemin, mtime)
    }
    fn taille(&mut self, chemin: &str) -> Result<Option<u64>, ErreurEmplacement> {
        self.interne.taille(chemin)
    }
    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        self.interne.restaurer_mises_de_cote(chemins, j)
    }
    fn prendre_avertissements(&mut self) -> Vec<String> {
        self.interne.prendre_avertissements()
    }
}

/// Fabrique qui sert un seul [`Espion`] (toute URL).
struct FabriqueEspion(Espion);

impl FabriqueDistant for FabriqueEspion {
    fn ouvrir(
        &self,
        _cible: &CibleDistante,
        _options: &OptionsDistant,
        _ctx: &ContexteDistant,
        _journal: &mut Journal,
    ) -> syncrust_core::Result<Ouverture> {
        Ok(Ouverture {
            emplacement: Box::new(self.0.clone()),
            avertissements: Vec::new(),
            cle_hote_memorisee: false,
        })
    }
}

const URL: &str = "ftp://memoire.exemple/racine";

fn options_espion(b: &Banc, e: Espion, a: &Arc<AtomicBool>) -> OptionsLancement {
    OptionsLancement {
        distant: Some(Arc::new(FabriqueEspion(e))),
        annulation: Some(a.clone()),
        ..b.options()
    }
}

#[test]
fn moteur_distant_annulation_pendant_le_scan_distant() {
    let b = Banc::nouveau(0);
    let m = EmplacementMemoire::nouveau("g");
    m.ajouter_fichier("a/x.txt", b"x", T);
    m.ajouter_fichier("b/y.txt", b"y", T);
    let a = drapeau();
    let mut e = Espion::nouveau(&m, &a);
    // Drapeau levé à la première liste (la racine) : arrêt avant la suivante.
    e.apres_listes = Some(1);
    let mut p = Profil::nouveau("p", URL, &b.d, Mode::Sauvegarde);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE), "{r:?}");
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.copies, 0);
    assert!(fichiers(&b.d).is_empty());
}

#[test]
fn moteur_distant_annulation_entre_deux_copies_vers_le_disque() {
    let b = Banc::nouveau(0);
    let m = EmplacementMemoire::nouveau("g");
    for i in 0..5 {
        m.ajouter_fichier(&format!("f{i}.bin"), &vec![i as u8; 200_000], T);
    }
    let a = drapeau();
    let mut e = Espion::nouveau(&m, &a);
    // Drapeau levé à l'ouverture de la deuxième source : cette copie se
    // termine (temporaire puis renommage), les suivantes ne sont pas faites.
    e.apres_lectures = Some(2);
    let mut p = Profil::nouveau("p", URL, &b.d, Mode::Sauvegarde);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE), "{r:?}");
    assert_eq!(r.copies, 2, "{r:?}");
    let presents = fichiers(&b.d);
    assert_eq!(presents.len(), 2, "{presents:?}");
    for f in presents {
        assert_eq!(fs::read(b.d.join(&f)).unwrap(), m.contenu(&f).unwrap());
    }
    aucun_temporaire(&b.d);
    let texte = lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(texte.contains("3 action(s) non exécutée(s)"), "{texte}");
}

#[test]
fn moteur_distant_echeance_entre_deux_ecritures_distantes() {
    let b = Banc::nouveau(4);
    let m = EmplacementMemoire::nouveau("d");
    let a = drapeau();
    let mut e = Espion::nouveau(&m, &a);
    e.apres_ecritures = Some(1);
    let mut p = Profil::nouveau("p", &b.g, URL, Mode::Sauvegarde);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE), "{r:?}");
    assert_eq!(r.copies, 1);
    let tmp: Vec<String> = m
        .chemins()
        .into_iter()
        .filter(|c| c.to_lowercase().ends_with(".syncrust.tmp"))
        .collect();
    assert!(tmp.is_empty(), "{tmp:?}");
    let copies: Vec<String> = m
        .chemins()
        .into_iter()
        .filter(|c| c.ends_with(".txt"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    for c in copies {
        assert_eq!(m.contenu(&c).unwrap(), fs::read(b.g.join(&c)).unwrap());
    }
}

#[test]
fn synchro_interrompue_puis_relancee_ne_propage_aucune_suppression() {
    let b = Banc::nouveau(2);
    let m = EmplacementMemoire::nouveau("d");
    let mut p = Profil::nouveau("p", &b.g, URL, Mode::Synchro);
    p.dossier_etat = Some(b.tmp.path().join("etat"));

    // 1. Première synchro complète : état de base enregistré.
    let a = drapeau();
    let e = Espion::nouveau(&m, &a);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let etat_avant = Etat::charger(&p).unwrap().expect("état de base");

    // 2. Trois nouveaux fichiers à gauche ; exécution interrompue après la
    //    première écriture distante.
    for n in ["n1.txt", "n2.txt", "n3.txt"] {
        fs::write(b.g.join(n), n).unwrap();
    }
    let a = drapeau();
    let mut e = Espion::nouveau(&m, &a);
    e.apres_ecritures = Some(1);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE));
    assert_eq!(r.copies, 1);
    // État de base inchangé (pas enregistré par l'exécution interrompue).
    assert_eq!(Etat::charger(&p).unwrap().unwrap(), etat_avant);

    // 3. Relance complète : les deux fichiers manquants à droite sont copiés,
    //    rien n'est supprimé d'aucun côté.
    let a = drapeau();
    let e = Espion::nouveau(&m, &a);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.suppressions, 0);
    for n in ["n1.txt", "n2.txt", "n3.txt"] {
        assert!(b.g.join(n).is_file(), "{n} supprimé à gauche");
        assert_eq!(m.contenu(n).as_deref(), Some(n.as_bytes()), "{n} à droite");
    }
}

#[test]
fn archive_zip_annulee_garde_l_ancienne_archive() {
    // Destination ZIP : l'archive en cours n'est pas mise en place.
    let b = Banc::nouveau(3);
    let mut p = b.profil(Mode::Sauvegarde);
    p.compression.mode = syncrust_core::ModeCompression::Unique;
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let archives = fichiers(&b.d);
    assert_eq!(archives.len(), 1, "{archives:?}");
    let archive = b.d.join(&archives[0]);
    let avant = fs::read(&archive).unwrap();
    fs::write(b.g.join("nouveau.txt"), "n").unwrap();
    // Échéance passée pendant le programme « avant ».
    p.programme_avant = Some(programme_lent());
    let o = OptionsLancement {
        echeance: Some(Instant::now() + Duration::from_millis(300)),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux(), &o).unwrap();
    assert_eq!(r.abandon.as_deref(), Some(MESSAGE_DUREE), "{r:?}");
    assert_eq!(fs::read(&archive).unwrap(), avant);
    assert_eq!(fichiers(&b.d), archives);
    let restes: Vec<String> = fichiers(b.tmp.path())
        .into_iter()
        .filter(|f| f.to_lowercase().contains(".syncrust.tmp"))
        .collect();
    assert!(restes.is_empty(), "{restes:?}");
}
