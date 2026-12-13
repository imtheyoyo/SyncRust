//! Corrections de la relecture v0.2 : scénarios de bout en bout.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::{code_retour, lancer, Mode, Profil, Rapport};
use tempfile::TempDir;

const T0: i64 = 1_700_000_000;

struct Banc {
    tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    journaux: PathBuf,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    let d = tmp.path().join("droite");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    Banc {
        journaux: tmp.path().join("journaux"),
        g,
        d,
        tmp,
    }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("essai", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p
    }
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer(p, simulation, &self.journaux).unwrap()
    }
}

fn fixer_mtime(p: &Path, secs: i64) {
    let t = UNIX_EPOCH + Duration::from_secs(secs as u64);
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fixer_mtime(&p, mtime);
}

fn lire(racine: &Path, rel: &str) -> String {
    fs::read_to_string(racine.join(rel)).unwrap()
}

fn lecture_seule(chemin: &Path, valeur: bool) {
    let mut perm = fs::metadata(chemin).unwrap().permissions();
    perm.set_readonly(valeur);
    fs::set_permissions(chemin, perm).unwrap();
}

fn est_lecture_seule(chemin: &Path) -> bool {
    fs::metadata(chemin).unwrap().permissions().readonly()
}

fn journal(r: &Rapport) -> String {
    syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap()
}

// ---------------------------------------------------------------- B3

#[test]
fn b3_miroir_ne_supprime_pas_un_fichier_en_lecture_seule() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "protege.txt", "p", T0);
    ecrire(&b.d, "libre.txt", "l", T0);
    ecrire(&b.d, "rep/p2.txt", "p2", T0);
    lecture_seule(&b.d.join("protege.txt"), true);
    lecture_seule(&b.d.join("rep/p2.txt"), true);
    let mut p = b.profil(Mode::Miroir);
    p.attributs.ne_pas_supprimer_lecture_seule = true;
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(b.d.join("protege.txt").exists());
    assert!(b.d.join("rep/p2.txt").exists(), "le dossier est conservé");
    assert!(!b.d.join("libre.txt").exists());
    let j = journal(&r);
    assert!(j.contains("protege.txt : suppression évitée"), "{j}");
    assert!(j.contains("p2.txt : suppression évitée"), "{j}");
    assert_eq!(code_retour(&r), 0, "information de plan : pas d'erreur");
}

#[test]
fn b3_sauvegarde_ne_remplace_pas_un_fichier_en_lecture_seule() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.g, "b.txt", "nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 5000);
    ecrire(&b.d, "b.txt", "ancien", T0 - 5000);
    lecture_seule(&b.d.join("a.txt"), true);
    let mut p = b.profil(Mode::Sauvegarde);
    p.attributs.ne_pas_ecraser_lecture_seule = true;
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(lire(&b.d, "a.txt"), "ancien");
    assert_eq!(lire(&b.d, "b.txt"), "nouveau");
    assert!(journal(&r).contains("a.txt : remplacement évité"));
}

// ---------------------------------------------------------------- I2

#[test]
fn i2_simulation_et_plan_n_effacent_jamais_l_etat() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "b.txt", "b", T0);
    let p = b.profil(Mode::Synchro);
    b.lancer(&p, false);
    let chemin_etat = syncrust_core::etat::chemin_etat(&p).unwrap();
    let avant = fs::read(&chemin_etat).unwrap();

    // Autre couple de dossiers, même profil/état.
    let autre = b.tmp.path().join("autre_droite");
    fs::create_dir_all(&autre).unwrap();
    let mut p2 = p.clone();
    p2.droite = autre;

    // Simulation.
    let r = b.lancer(&p2, true);
    assert!(r.simulation);
    assert_eq!(fs::read(&chemin_etat).unwrap(), avant);

    // Chemin « plan » : charger l'état, scanner, planifier.
    let base = syncrust_core::Etat::charger(&p2).unwrap();
    assert!(base.is_none());
    let (g, d) = syncrust_core::scanner_profil(&p2).unwrap();
    let plan = syncrust_core::planifier(&p2, &g, &d, base.as_ref());
    assert_eq!(plan.nb_suppressions(), 0);
    assert_eq!(fs::read(&chemin_etat).unwrap(), avant);

    // Seule une exécution réelle remplace l'état.
    b.lancer(&p2, false);
    assert_ne!(fs::read(&chemin_etat).unwrap(), avant);
}

// ---------------------------------------------------------------- D6

#[test]
fn d6_droite_inexistante_dans_gauche_est_refusee_sans_rien_creer() {
    for simulation in [true, false] {
        let b = banc();
        ecrire(&b.g, "a.txt", "a", T0);
        let sous = b.g.join("sous");
        let mut p = b.profil(Mode::Sauvegarde);
        p.droite = sous.clone();
        let e = lancer(&p, simulation, &b.journaux).unwrap_err();
        assert!(e.to_string().contains("imbriqués"), "{e}");
        assert!(
            !sous.exists(),
            "rien ne doit être créé (simulation={simulation})"
        );
        // Forme non normalisée : gauche/x/../sous/profond.
        p.droite = b.g.join("x/../sous/profond");
        assert!(lancer(&p, simulation, &b.journaux).is_err());
        assert!(!b.g.join("sous").exists());
        assert!(!b.g.join("x").exists());
    }
}

#[test]
fn d6_gauche_dans_droite_et_identiques_sont_refuses() {
    let b = banc();
    fs::create_dir_all(b.d.join("g")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.gauche = b.d.join("g");
    assert!(lancer(&p, true, &b.journaux).is_err());
    p.gauche = b.g.clone();
    p.droite = b.g.join("."); // identique
    assert!(lancer(&p, false, &b.journaux).is_err());
    // Dossiers voisins dont les noms commencent pareil : acceptés.
    p.droite = b.tmp.path().join("gauche2");
    assert!(lancer(&p, true, &b.journaux).is_ok());
}

// ---------------------------------------------------------------- D5

#[test]
fn d5_noms_reserves_ignores_et_signales() {
    let b = banc();
    ecrire(&b.g, "ok.txt", "ok", T0);
    ecrire(&b.g, "perso.SyncRust.TMP", "x", T0);
    ecrire(&b.g, "Sous/$SRV$/utilisateur.txt", "x", T0);
    let p = b.profil(Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert!(!b.d.join("perso.SyncRust.TMP").exists());
    let j = journal(&r);
    assert!(
        j.contains("élément au nom réservé ignoré : perso.SyncRust.TMP"),
        "{j}"
    );
    assert!(
        j.contains("élément au nom réservé ignoré : Sous/$SRV$"),
        "{j}"
    );

    // Côté versionné : le dossier $SRV$ est celui de SyncRust, pas de signalement.
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.gauche = true;
    let r = b.lancer(&p, true);
    let j = journal(&r);
    assert!(!j.contains("Sous/$SRV$"), "{j}");
    assert!(j.contains("perso.SyncRust.TMP"), "{j}");
}

// ---------------------------------------------------------------- I4

#[cfg(unix)]
mod liens {
    use super::*;
    use std::os::unix::fs::symlink;
    use syncrust_core::{executer, Action, Journal, Plan};

    fn plan(actions: Vec<Action>) -> Plan {
        Plan {
            actions,
            ..Plan::default()
        }
    }

    #[test]
    fn i4_copie_a_travers_un_lien_de_la_destination_refusee() {
        for simulation in [true, false] {
            let b = banc();
            let externe = b.tmp.path().join("externe");
            fs::create_dir_all(&externe).unwrap();
            ecrire(&b.g, "lien/x.txt", "secret", T0);
            symlink(&externe, b.d.join("lien")).unwrap();
            let p = b.profil(Mode::Sauvegarde);
            let r = b.lancer(&p, simulation);
            assert!(!r.erreurs.is_empty(), "simulation={simulation}");
            assert!(
                r.erreurs
                    .iter()
                    .all(|e| e.contains("chemin traversant un lien : ")),
                "{:?}",
                r.erreurs
            );
            assert_eq!(r.copies, 0);
            assert!(fs::read_dir(&externe).unwrap().next().is_none());
            assert_eq!(code_retour(&r), 2);
        }
    }

    #[test]
    fn i4_ecriture_creation_et_suppression_refusees_via_un_plan() {
        let b = banc();
        let externe = b.tmp.path().join("externe");
        ecrire(&externe, "cible.txt", "intact", T0);
        ecrire(&b.g, "lien/neuf.txt", "neuf", T0);
        symlink(&externe, b.d.join("lien")).unwrap();
        let p = b.profil(Mode::Miroir);
        let plan = plan(vec![
            Action::CreerDossierDroite("lien/sous".into()),
            Action::CopierGaucheVersDroite("lien/neuf.txt".into()),
            Action::SupprimerDroite("lien/cible.txt".into()),
        ]);
        let mut j = Journal::new();
        let r = executer(&p, &plan, false, &mut j);
        assert_eq!(r.erreurs.len(), 3, "{:?}", r.erreurs);
        assert!(r
            .erreurs
            .iter()
            .all(|e| e.contains("chemin traversant un lien")));
        assert_eq!(r.copies + r.suppressions + r.dossiers_crees, 0);
        assert_eq!(lire(&externe, "cible.txt"), "intact");
        assert!(!externe.join("sous").exists());
        assert!(!externe.join("neuf.txt").exists());
    }

    #[test]
    fn i4_dossier_de_versions_lien_refuse() {
        let b = banc();
        let externe = b.tmp.path().join("externe");
        fs::create_dir_all(&externe).unwrap();
        ecrire(&b.g, "a.txt", "neuf", T0);
        ecrire(&b.d, "a.txt", "ancien", T0 - 9000);
        symlink(&externe, b.d.join("$SRV$")).unwrap();
        let mut p = b.profil(Mode::Sauvegarde);
        p.versions.droite = true;
        let r = b.lancer(&p, false);
        assert!(r
            .erreurs
            .iter()
            .any(|e| e.contains("chemin traversant un lien")));
        assert_eq!(lire(&b.d, "a.txt"), "ancien");
        assert!(fs::read_dir(&externe).unwrap().next().is_none());
    }

    #[test]
    fn i4_la_racine_peut_etre_un_lien() {
        let b = banc();
        let vraie = b.tmp.path().join("vraie_droite");
        fs::create_dir_all(&vraie).unwrap();
        let lien = b.tmp.path().join("lien_droite");
        symlink(&vraie, &lien).unwrap();
        ecrire(&b.g, "a.txt", "a", T0);
        let mut p = b.profil(Mode::Sauvegarde);
        p.droite = lien;
        let r = b.lancer(&p, false);
        assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
        assert_eq!(lire(&vraie, "a.txt"), "a");
    }
}

// ---------------------------------------------------------------- I5

#[test]
fn i5_source_en_lecture_seule_copiee_avec_sa_date_et_sa_lecture_seule() {
    let b = banc();
    ecrire(&b.g, "ro.txt", "contenu", T0 - 777);
    lecture_seule(&b.g.join("ro.txt"), true);
    let p = b.profil(Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(r.copies, 1);
    assert_eq!(lire(&b.d, "ro.txt"), "contenu");
    assert!(est_lecture_seule(&b.d.join("ro.txt")));
    let mtime = fs::metadata(b.d.join("ro.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        mtime.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64,
        T0 - 777
    );
    // Aucun temporaire ne traîne.
    assert!(!b.d.join("ro.txt.syncrust.tmp").exists());
    // Deuxième passage : rien à refaire.
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.erreurs.len()), (0, 0));
}

#[test]
fn i5_remplacement_d_une_destination_en_lecture_seule() {
    for versions in [false, true] {
        let b = banc();
        ecrire(&b.g, "a.txt", "nouveau", T0);
        ecrire(&b.g, "b.txt", "nouveau b", T0);
        ecrire(&b.d, "a.txt", "ancien", T0 - 5000);
        ecrire(&b.d, "b.txt", "ancien b", T0 - 5000);
        lecture_seule(&b.d.join("a.txt"), true);
        lecture_seule(&b.d.join("b.txt"), true);
        lecture_seule(&b.g.join("b.txt"), true);
        let mut p = b.profil(Mode::Sauvegarde);
        p.versions.droite = versions;
        let r = b.lancer(&p, false);
        assert!(r.erreurs.is_empty(), "versions={versions} {:?}", r.erreurs);
        assert_eq!(lire(&b.d, "a.txt"), "nouveau");
        assert_eq!(lire(&b.d, "b.txt"), "nouveau b");
        assert!(!est_lecture_seule(&b.d.join("a.txt")));
        assert!(est_lecture_seule(&b.d.join("b.txt")));
    }
}

// ---------------------------------------------------------------- I6

#[test]
fn i6_miroir_dossier_orphelin_au_contenu_exclu_n_est_pas_une_erreur() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "vieux/x.db-wal", "journal", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    let p = b.profil(Mode::Miroir);
    for passage in 1..=2 {
        let r = b.lancer(&p, false);
        assert!(r.erreurs.is_empty(), "passage {passage} : {:?}", r.erreurs);
        assert_eq!(code_retour(&r), 0, "passage {passage}");
        assert_eq!(lire(&b.d, "vieux/x.db-wal"), "journal");
        assert!(!b.d.join("orphelin.txt").exists());
    }
}

// ---------------------------------------------------------------- I2

/// Un remplacement sauté ne doit pas effacer l'état de base : au 3e passage,
/// la modification des deux côtés est un conflit, rien n'est perdu.
#[test]
fn i2_remplacement_saute_conserve_l_etat_de_base() {
    let b = banc();
    ecrire(&b.g, "f.txt", "v1", T0);
    let mut p = b.profil(Mode::Synchro);
    p.attributs.ne_pas_ecraser_lecture_seule = true;
    // Passage 1 : synchronisation initiale.
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(lire(&b.d, "f.txt"), "v1");

    // Passage 2 : droite en lecture seule, gauche modifié : remplacement sauté.
    lecture_seule(&b.d.join("f.txt"), true);
    ecrire(&b.g, "f.txt", "version gauche", T0 + 100);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 0);
    assert_eq!(lire(&b.d, "f.txt"), "v1");

    // Passage 3 : droite modifiée à son tour (plus récente que la gauche).
    lecture_seule(&b.d.join("f.txt"), false);
    ecrire(&b.d, "f.txt", "version droite", T0 + 200);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 0, "aucun écrasement");
    assert_eq!(r.conflits.len(), 1, "{:?}", r.conflits);
    assert_eq!(lire(&b.g, "f.txt"), "version gauche");
    assert_eq!(lire(&b.d, "f.txt"), "version droite");
}

/// Une suppression sautée (lecture seule protégée) garde l'entrée de base :
/// le fichier n'est pas recopié comme s'il était nouveau.
#[test]
fn i2_suppression_sautee_conserve_l_etat_de_base() {
    let b = banc();
    ecrire(&b.g, "f.txt", "v1", T0);
    let mut p = b.profil(Mode::Synchro);
    p.attributs.ne_pas_supprimer_lecture_seule = true;
    b.lancer(&p, false);
    // Supprimé à droite, protégé (lecture seule) à gauche : suppression sautée.
    lecture_seule(&b.g.join("f.txt"), true);
    fs::remove_file(b.d.join("f.txt")).unwrap();
    b.lancer(&p, false);
    assert!(b.g.join("f.txt").exists());
    // Passage suivant : toujours pas recopié à droite.
    let r = b.lancer(&p, false);
    assert!(!b.d.join("f.txt").exists(), "{:?}", r.copies);
}

// ---------------------------------------------------------------- détails

/// Un `x.syncrust.tmp` qui est un lien n'est jamais suivi : la cible reste
/// intacte et la copie aboutit.
#[cfg(unix)]
#[test]
fn temporaire_qui_est_un_lien_n_est_pas_suivi() {
    let b = banc();
    let hors = b.tmp.path().join("hors.txt");
    fs::write(&hors, "intact").unwrap();
    ecrire(&b.g, "a.txt", "contenu", T0);
    std::os::unix::fs::symlink(&hors, b.d.join("a.txt.syncrust.tmp")).unwrap();
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(fs::read_to_string(&hors).unwrap(), "intact");
    assert_eq!(lire(&b.d, "a.txt"), "contenu");
    assert!(fs::symlink_metadata(b.d.join("a.txt.syncrust.tmp")).is_err());
}

/// I6 : un dossier conservé (contenu exclu) n'est compté ni en simulation ni en réel.
#[test]
fn i6_simulation_et_reel_comptent_les_memes_suppressions_de_dossiers() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "garde/x.keep", "x", T0);
    ecrire(&b.d, "vide/y.txt", "y", T0);
    let mut p = b.profil(Mode::Miroir);
    p.exclusions = vec!["*.keep".to_string()];
    let sim = b.lancer(&p, true);
    let reel = b.lancer(&p, false);
    assert!(reel.erreurs.is_empty(), "{:?}", reel.erreurs);
    assert!(b.d.join("garde/x.keep").exists());
    assert!(!b.d.join("vide").exists());
    // vide/y.txt + vide : 2 suppressions ; garde : conservé, non compté.
    assert_eq!(reel.suppressions, 2);
    assert_eq!(sim.suppressions, reel.suppressions);
}
