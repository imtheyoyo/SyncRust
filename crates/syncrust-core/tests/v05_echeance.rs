//! Lot B v0.5 : durée maximale (échéance) et annulation, contrôlées entre deux
//! dossiers du scan et entre deux actions (disque, archive, emplacements).
//!
//! Critères : abandon code 3 avec « durée maximale dépassée » ou « exécution
//! annulée », aucun fichier à moitié copié, aucun `*.syncrust.tmp` restant,
//! état de base mis à jour pour les seules actions réussies, actions restantes
//! comptées au journal ; une synchro interrompue (quelle qu'en soit la cause)
//! puis relancée ne propage aucune suppression à tort.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use syncrust_core::distant::memoire::{EmplacementMemoire, PannesMemoire};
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
fn executeur_disque_synchro_interrompue_n_enregistre_que_les_copies_faites() {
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
    let copies = fichiers(&b.d);
    assert_eq!(copies.len(), 1);
    assert_eq!(fichiers_de_l_etat(&p), copies);
}

/// Fichiers (sans les dossiers) de l'état de base du profil.
fn fichiers_de_l_etat(p: &Profil) -> Vec<String> {
    let e = Etat::charger(p).unwrap().expect("état de base");
    e.fichiers_vus
        .iter()
        .filter(|(_, v)| !v.est_dossier)
        .map(|(k, _)| k.clone())
        .collect()
}

// ------------------------- synchro arrêtée : état de base partiel (disque)

/// Contenu et date fixes : le fichier « restauré depuis la corbeille ».
fn ecrire(chemin: &Path, contenu: &str, mtime: i64) {
    fs::create_dir_all(chemin.parent().unwrap()).unwrap();
    fs::write(chemin, contenu).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(chemin)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
        .unwrap();
}

/// Banc de synchro (sans fichier au départ) avec les fichiers donnés, déjà
/// synchronisés (état de base enregistré).
fn banc_synchronise(noms: &[&str]) -> (Banc, Profil) {
    let b = Banc::nouveau(0);
    fs::remove_file(b.g.join("sous/s.txt")).unwrap();
    fs::remove_dir(b.g.join("sous")).unwrap();
    for n in noms {
        ecrire(&b.g.join(n), n, T);
    }
    let p = b.profil(Mode::Synchro);
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(fichiers_de_l_etat(&p).len(), noms.len());
    (b, p)
}

/// Exécute le plan du profil, avec le copieur par défaut.
fn executer_plan(p: &Profil, plan: &syncrust_core::Plan) -> syncrust_core::Rapport {
    syncrust_core::executer::executer(p, plan, false, &mut Journal::new())
}

/// Scénario commun : `a`, `b`, `c` supprimés à gauche ; la synchro supprime
/// `c` à droite, échoue sur `b` (disparu entre-temps) et s'arrête là
/// (`max_erreurs`) avant `a`.
fn suppressions_arretees(regler: impl Fn(&mut Profil)) -> (Banc, Profil) {
    let (b, mut p) = banc_synchronise(&["a.txt", "b.txt", "c.txt", "garde.txt"]);
    regler(&mut p);
    for n in ["a.txt", "b.txt", "c.txt"] {
        fs::remove_file(b.g.join(n)).unwrap();
    }
    p.garde.max_erreurs = Some(0);
    let plan = plan_de(&p);
    assert_eq!(plan.nb_suppressions(), 3, "{plan:?}");
    fs::remove_file(b.d.join("b.txt")).unwrap();
    let r = executer_plan(&p, &plan);
    assert!(r.abandon.is_some(), "{r:?}");
    assert_eq!(r.suppressions, 1, "{r:?}");
    assert!(!b.d.join("c.txt").exists());
    assert!(b.d.join("a.txt").exists());
    (b, p)
}

#[test]
fn synchro_disque_arretee_un_fichier_restaure_n_est_pas_efface() {
    let (b, p) = suppressions_arretees(|_| ());
    // Seules les suppressions faites sont retirées ; `a`, non traité, reste.
    assert_eq!(fichiers_de_l_etat(&p), ["a.txt", "garde.txt"]);
    // L'utilisateur restaure `b` et `c` depuis la corbeille (même date et taille).
    ecrire(&b.g.join("b.txt"), "b.txt", T);
    ecrire(&b.g.join("c.txt"), "c.txt", T);
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // `a` (toujours supprimé à gauche) est propagé ; `b` et `c` reviennent.
    assert_eq!(fichiers(&b.g), ["b.txt", "c.txt", "garde.txt"]);
    assert_eq!(fichiers(&b.d), ["b.txt", "c.txt", "garde.txt"]);
    assert_eq!(fichiers_de_l_etat(&p), ["b.txt", "c.txt", "garde.txt"]);
}

#[test]
fn synchro_disque_arretee_avec_versions_et_autoinc() {
    let (b, p) = suppressions_arretees(|p| {
        p.versions.droite = true;
        p.autoinc.actif = true;
    });
    assert_eq!(fichiers_de_l_etat(&p), ["a.txt", "garde.txt"]);
    ecrire(&b.g.join("c.txt"), "c.txt", T);
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(fichiers(&b.g), ["c.txt", "garde.txt"]);
    assert_eq!(fichiers_de_l_etat(&p), ["c.txt", "garde.txt"]);
    // L'ancienne version de `c` est toujours dans `$SRV$`.
    let versions: Vec<String> = fichiers(&b.d)
        .into_iter()
        .filter(|f| f.contains("$SRV$"))
        .collect();
    assert_eq!(versions.len(), 2, "{versions:?}");
}

#[test]
fn synchro_disque_en_erreur_sans_arret_met_aussi_l_etat_a_jour() {
    // Une erreur isolée (sans `max_erreurs`) laissait elle aussi l'ancien état.
    let (b, p) = banc_synchronise(&["a.txt", "b.txt", "garde.txt"]);
    fs::remove_file(b.g.join("a.txt")).unwrap();
    fs::remove_file(b.g.join("b.txt")).unwrap();
    let plan = plan_de(&p);
    fs::remove_file(b.d.join("b.txt")).unwrap();
    let r = executer_plan(&p, &plan);
    assert_eq!((r.erreurs.len(), r.suppressions), (1, 1), "{r:?}");
    assert!(r.abandon.is_none());
    ecrire(&b.g.join("a.txt"), "a.txt", T);
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!((code_retour(&r), r.suppressions), (0, 0), "{r:?}");
    assert!(b.g.join("a.txt").exists() && b.d.join("a.txt").exists());
}

#[test]
fn synchro_disque_arretee_copies_et_conflits() {
    let (b, mut p) = banc_synchronise(&["conflit.txt", "m1.txt", "m2.txt"]);
    let avant = Etat::charger(&p).unwrap().unwrap();
    // Conflit (modifié des deux côtés), deux modifications à gauche ; la
    // deuxième copie échoue et arrête l'exécution.
    ecrire(&b.g.join("conflit.txt"), "gauche", T + 100);
    ecrire(&b.d.join("conflit.txt"), "a droite", T + 200);
    ecrire(&b.g.join("m1.txt"), "m1 modifie", T + 100);
    ecrire(&b.g.join("m2.txt"), "m2 modifie", T + 100);
    p.garde.max_erreurs = Some(0);
    let plan = plan_de(&p);
    let copieur = |src: &Path, dst: &Path| {
        if src.ends_with("m2.txt") {
            return Err(std::io::Error::other("panne"));
        }
        fs::copy(src, dst)
    };
    let r = executer_avec_copieur_interruptible(
        &p,
        &plan,
        false,
        &mut Journal::new(),
        &copieur,
        &Interruption::aucune(),
    );
    assert!(r.abandon.is_some(), "{r:?}");
    assert_eq!((r.copies, r.conflits.len()), (1, 1), "{r:?}");
    let apres = Etat::charger(&p).unwrap().unwrap();
    // Conflit et copie manquée : ancienne entrée. Copie faite : nouvelle.
    for k in ["conflit.txt", "m2.txt"] {
        assert_eq!(apres.fichiers_vus[k], avant.fichiers_vus[k], "{k}");
    }
    assert_eq!(apres.fichiers_vus["m1.txt"].taille, 10);
    assert_eq!(apres.fichiers_vus["m1.txt"].mtime, T + 100);
    // L'utilisateur remet l'ANCIEN m1 à gauche : c'est lui qui est propagé
    // (avec l'ancien état, la droite l'aurait écrasé).
    ecrire(&b.g.join("m1.txt"), "m1.txt", T);
    let r = lancer_avec_options(&p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!((r.suppressions, r.conflits.len()), (0, 1), "{r:?}");
    assert_eq!(fs::read_to_string(b.g.join("m1.txt")).unwrap(), "m1.txt");
    assert_eq!(fs::read_to_string(b.d.join("m1.txt")).unwrap(), "m1.txt");
    assert_eq!(
        fs::read_to_string(b.d.join("m2.txt")).unwrap(),
        "m2 modifie"
    );
    assert_eq!(
        fs::read_to_string(b.g.join("conflit.txt")).unwrap(),
        "gauche"
    );
    assert_eq!(
        fs::read_to_string(b.d.join("conflit.txt")).unwrap(),
        "a droite"
    );
}

#[test]
fn processus_tue_pendant_les_suppressions_l_etat_est_deja_protege() {
    // L'état provisoire, écrit avant la première suppression, ne contient
    // plus les éléments à supprimer (le processus peut être tué ensuite).
    let (b, p) = banc_synchronise(&["a.txt", "garde.txt"]);
    fs::remove_file(b.g.join("a.txt")).unwrap();
    let plan = plan_de(&p);
    let mut e = syncrust_core::etat::EtatEnCours::charger(&p, false);
    e.avant_suppressions(&p, &plan).unwrap();
    assert_eq!(fichiers_de_l_etat(&p), ["garde.txt"]);
    // Sans mort du processus, une suppression non faite est rétablie.
    assert!(e.enregistrer(&p).unwrap());
    assert_eq!(fichiers_de_l_etat(&p), ["a.txt", "garde.txt"]);
    // En simulation : inactif.
    let mut s = syncrust_core::etat::EtatEnCours::charger(&p, true);
    s.avant_suppressions(&p, &plan).unwrap();
    s.retirer("a.txt");
    assert!(!s.enregistrer(&p).unwrap());
    assert_eq!(fichiers_de_l_etat(&p), ["a.txt", "garde.txt"]);
}

#[test]
fn etat_non_enregistrable_aucune_suppression() {
    let (b, p) = banc_synchronise(&["a.txt", "garde.txt"]);
    fs::remove_file(b.g.join("a.txt")).unwrap();
    let plan = plan_de(&p);
    // Un dossier à la place du temporaire de l'état : écriture impossible.
    let etat = syncrust_core::etat::chemin_etat(&p).unwrap();
    fs::create_dir_all(etat.with_extension("json.tmp")).unwrap();
    let r = executer_plan(&p, &plan);
    assert_eq!(code_retour(&r), 3, "{r:?}");
    assert_eq!(r.suppressions, 0);
    assert!(b.d.join("a.txt").exists());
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
    /// Suppressions, ou mises en version (renommages).
    apres_suppressions: Option<usize>,
    suppressions: Arc<AtomicUsize>,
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
            apres_suppressions: None,
            suppressions: Arc::default(),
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
        let r = self.interne.supprimer(chemin, est_dossier);
        self.compter(&self.suppressions, self.apres_suppressions);
        r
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
        let r = self.interne.renommer(de, vers);
        if vers.contains("$SRV$") {
            self.compter(&self.suppressions, self.apres_suppressions);
        }
        r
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
    // État de base : l'ancien, plus la seule copie faite.
    let apres = Etat::charger(&p).unwrap().unwrap().fichiers_vus;
    let ajoutes: Vec<&String> = apres
        .keys()
        .filter(|k| !etat_avant.fichiers_vus.contains_key(*k))
        .collect();
    assert_eq!(apres.len(), etat_avant.fichiers_vus.len() + 1);
    assert_eq!(ajoutes.len(), 1, "{ajoutes:?}");
    assert!(m.contenu(ajoutes[0]).is_some(), "copie inscrite non faite");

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

/// Synchro disque -> mémoire de `a`, `b`, `c` et `garde`, puis `a`, `b`, `c`
/// supprimés à gauche. Renvoie le banc, l'emplacement droit et le profil.
fn distant_a_supprimer(versions: bool) -> (Banc, EmplacementMemoire, Profil) {
    let b = Banc::nouveau(0);
    for n in ["a.txt", "b.txt", "c.txt", "garde.txt"] {
        ecrire(&b.g.join(n), n, T);
    }
    let m = EmplacementMemoire::nouveau("d");
    let mut p = Profil::nouveau("p", &b.g, URL, Mode::Synchro);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    p.versions.droite = versions;
    let a = drapeau();
    let e = Espion::nouveau(&m, &a);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    for n in ["a.txt", "b.txt", "c.txt"] {
        fs::remove_file(b.g.join(n)).unwrap();
    }
    (b, m, p)
}

/// Restaure `c` (supprimé à droite par l'exécution arrêtée) et relance.
fn relancer_apres_restauration(b: &Banc, m: &EmplacementMemoire, p: &Profil) {
    assert!(m.contenu("c.txt").is_none(), "{:?}", m.chemins());
    ecrire(&b.g.join("c.txt"), "c.txt", T);
    let a = drapeau();
    let e = Espion::nouveau(m, &a);
    let r = lancer_avec_options(p, false, &b.journaux(), &options_espion(b, e, &a)).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert!(b.g.join("c.txt").exists(), "fichier restauré effacé");
    assert_eq!(m.contenu("c.txt").as_deref(), Some(b"c.txt".as_slice()));
}

#[test]
fn synchro_distante_annulee_pendant_les_suppressions() {
    for versions in [false, true] {
        let (b, m, p) = distant_a_supprimer(versions);
        let a = drapeau();
        let mut e = Espion::nouveau(&m, &a);
        e.apres_suppressions = Some(1);
        let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
        assert_eq!(r.abandon.as_deref(), Some(MESSAGE_ANNULEE), "{r:?}");
        assert_eq!(r.suppressions, 1);
        let etat = fichiers_de_l_etat(&p);
        assert!(!etat.contains(&"c.txt".to_string()), "{etat:?}");
        assert!(etat.contains(&"a.txt".to_string()), "{etat:?}");
        relancer_apres_restauration(&b, &m, &p);
        // Les suppressions restantes ont été propagées.
        assert!(m.contenu("a.txt").is_none() && m.contenu("b.txt").is_none());
        assert!(!b.g.join("a.txt").exists());
    }
}

#[test]
fn synchro_distante_connexion_perdue_pendant_les_suppressions() {
    let (b, m, p) = distant_a_supprimer(false);
    {
        let mut e = m.etat();
        // Connexion perdue juste après la prochaine écriture réussie : `c`
        // est supprimé, `b` échoue sans réponse.
        e.pannes.perdre_connexion_apres = Some(1);
    }
    let a = drapeau();
    let e = Espion::nouveau(&m, &a);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert!(r.abandon.is_some(), "{r:?}");
    let etat = fichiers_de_l_etat(&p);
    assert!(!etat.contains(&"c.txt".to_string()), "{etat:?}");
    assert!(etat.contains(&"a.txt".to_string()), "{etat:?}");
    {
        let mut e = m.etat();
        e.pannes = Default::default();
    }
    relancer_apres_restauration(&b, &m, &p);
}

#[test]
fn synchro_distante_suppression_refusee_l_entree_reste() {
    let (b, m, p) = distant_a_supprimer(false);
    m.etat().pannes.chemins_refuses = vec!["b.txt".into()];
    let a = drapeau();
    let e = Espion::nouveau(&m, &a);
    let r = lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap();
    assert_eq!((code_retour(&r), r.suppressions), (2, 2), "{r:?}");
    let etat = fichiers_de_l_etat(&p);
    assert!(etat.contains(&"b.txt".to_string()), "{etat:?}");
    m.etat().pannes = Default::default();
    relancer_apres_restauration(&b, &m, &p);
    // La suppression refusée est propagée au passage suivant.
    assert!(m.contenu("b.txt").is_none());
    assert!(!b.g.join("b.txt").exists());
}

#[test]
fn synchro_distante_transfert_coupe_n_est_pas_inscrit() {
    // Remplacement coupé (temporaire partiel, inscrit au registre de reprise) :
    // l'état garde l'ancienne entrée, le passage suivant reprend la copie.
    let b = Banc::nouveau(0);
    let gros = "x".repeat(2 * 1024 * 1024);
    ecrire(&b.g.join("gros.bin"), "ancien", T);
    let m = EmplacementMemoire::nouveau("d");
    let mut p = Profil::nouveau("p", &b.g, URL, Mode::Synchro);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    p.distant.droite = Some(OptionsDistant {
        reprise_seuil_mo: 1,
        ..OptionsDistant::default()
    });
    let a = drapeau();
    let lancer = || {
        let e = Espion::nouveau(&m, &a);
        lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap()
    };
    assert_eq!(code_retour(&lancer()), 0);
    let avant = Etat::charger(&p).unwrap().unwrap();
    ecrire(&b.g.join("gros.bin"), &gros, T + 100);
    {
        let mut e = m.etat();
        e.essais = 0;
        e.pannes.couper_apres_octets = Some(1_500_000);
    }
    let r = lancer();
    assert_eq!((r.erreurs.len(), r.copies), (1, 0), "{r:?}");
    assert_eq!(Etat::charger(&p).unwrap().unwrap(), avant);
    m.etat().pannes = Default::default();
    let r = lancer();
    assert_eq!((code_retour(&r), r.reprises), (0, 1), "{r:?}");
    assert_eq!(m.contenu("gros.bin").unwrap(), gros.as_bytes());
    assert_eq!(
        Etat::charger(&p).unwrap().unwrap().fichiers_vus["gros.bin"].mtime,
        T + 100
    );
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

// ----------------- état partiel : éléments absents des deux côtés oubliés

/// Synchro disque de `noms`, avec une copie qui échoue à chaque passage
/// (`panne.txt` ne peut pas être écrit : un dossier est à la place de son
/// temporaire).
fn banc_en_panne(noms: &[&str]) -> (Banc, Profil) {
    let (b, p) = banc_synchronise(noms);
    ecrire(&b.g.join("panne.txt"), "panne", T);
    ecrire(&b.d.join("panne.txt.syncrust.tmp/x.txt"), "x", T);
    (b, p)
}

fn passage_en_erreur(b: &Banc, p: &Profil) {
    let r = lancer_avec_options(p, false, &b.journaux(), &b.options()).unwrap();
    assert_eq!(r.erreurs.len(), 1, "{r:?}");
}

#[test]
fn erreur_permanente_un_fichier_supprime_partout_puis_restaure_reste() {
    let (b, p) = banc_en_panne(&["a.txt", "garde.txt"]);
    fs::remove_file(b.g.join("a.txt")).unwrap();
    fs::remove_file(b.d.join("a.txt")).unwrap();
    passage_en_erreur(&b, &p);
    let etat = fichiers_de_l_etat(&p);
    assert!(!etat.contains(&"a.txt".to_string()), "{etat:?}");
    assert!(etat.contains(&"garde.txt".to_string()), "{etat:?}");
    ecrire(&b.g.join("a.txt"), "a.txt", T);
    passage_en_erreur(&b, &p);
    assert!(b.g.join("a.txt").exists(), "fichier restauré effacé");
    assert!(b.d.join("a.txt").exists());
}

#[test]
fn erreur_permanente_un_fichier_exclu_puis_reinclus_reste() {
    let (b, mut p) = banc_en_panne(&["a.bak", "garde.txt"]);
    p.exclusions = vec!["*.bak".into()];
    passage_en_erreur(&b, &p);
    // Supprimé d'un côté pendant qu'il était exclu, puis ré-inclus.
    fs::remove_file(b.d.join("a.bak")).unwrap();
    p.exclusions.clear();
    passage_en_erreur(&b, &p);
    assert!(b.g.join("a.bak").exists(), "fichier ré-inclus effacé");
    assert!(b.d.join("a.bak").exists());
}

#[test]
fn absent_des_deux_cotes_simulation_et_scan_en_echec_ne_changent_pas_l_etat() {
    let (b, p) = banc_en_panne(&["a.txt", "garde.txt"]);
    fs::remove_file(b.g.join("a.txt")).unwrap();
    fs::remove_file(b.d.join("a.txt")).unwrap();
    lancer_avec_options(&p, true, &b.journaux(), &b.options()).unwrap();
    let a = drapeau();
    a.store(true, Ordering::SeqCst);
    let o = OptionsLancement {
        annulation: Some(a),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux(), &o).unwrap();
    assert!(r.abandon.is_some());
    assert_eq!(fichiers_de_l_etat(&p), ["a.txt", "garde.txt"]);
}

#[test]
fn distant_erreur_permanente_un_fichier_supprime_partout_puis_restaure_reste() {
    let (b, m, p) = distant_a_supprimer(false);
    let a = drapeau();
    let lancer = || {
        let e = Espion::nouveau(&m, &a);
        lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap()
    };
    for n in ["a.txt", "b.txt", "c.txt"] {
        m.etat().noeuds.remove(n);
    }
    ecrire(&b.g.join("panne.txt"), "panne", T);
    m.etat().pannes.chemins_refuses = vec!["panne.txt".into()];
    let r = lancer();
    assert_eq!(r.erreurs.len(), 1, "{r:?}");
    let etat = fichiers_de_l_etat(&p);
    assert!(!etat.contains(&"a.txt".to_string()), "{etat:?}");
    assert!(etat.contains(&"garde.txt".to_string()), "{etat:?}");
    ecrire(&b.g.join("a.txt"), "a.txt", T);
    lancer();
    assert!(b.g.join("a.txt").exists(), "fichier restauré effacé");
    assert!(m.contenu("a.txt").is_some());
}

#[test]
fn distant_coupure_entre_la_mise_en_version_et_le_renommage() {
    // Copie vérifiée : l'ancien contenu est dans `$SRV$`, puis la connexion est
    // perdue avant la mise en place. La destination, absente, ne doit pas passer
    // pour supprimée.
    let b = Banc::nouveau(0);
    ecrire(&b.g.join("a.txt"), "ancien", T);
    let m = EmplacementMemoire::nouveau("d");
    let mut p = Profil::nouveau("p", &b.g, URL, Mode::Synchro);
    p.dossier_etat = Some(b.tmp.path().join("etat"));
    p.versions.droite = true;
    p.copie.verifier = true;
    let a = drapeau();
    let lancer = || {
        let e = Espion::nouveau(&m, &a);
        lancer_avec_options(&p, false, &b.journaux(), &options_espion(&b, e, &a)).unwrap()
    };
    assert_eq!(code_retour(&lancer()), 0);
    ecrire(&b.g.join("a.txt"), "nouveau contenu", T + 100);
    let mut coupee = false;
    for n in 1..10 {
        m.configurer(PannesMemoire {
            perdre_connexion_apres: Some(n),
            ..PannesMemoire::default()
        });
        lancer();
        m.etat().pannes = Default::default();
        if m.contenu("a.txt").is_none() {
            coupee = true;
            break;
        }
        assert_eq!(m.contenu("a.txt").unwrap(), b"ancien", "écriture {n}");
        assert!(
            fichiers_de_l_etat(&p).contains(&"a.txt".to_string()),
            "coupure {n} avant la mise de côté : l'entrée reste"
        );
    }
    assert!(coupee);
    assert!(!fichiers_de_l_etat(&p).contains(&"a.txt".to_string()));
    // L'utilisateur revient à l'ancien contenu : il est recopié, pas effacé.
    ecrire(&b.g.join("a.txt"), "ancien", T);
    lancer();
    assert!(b.g.join("a.txt").exists(), "fichier restauré effacé");
    assert_eq!(m.contenu("a.txt").unwrap(), b"ancien");
}
