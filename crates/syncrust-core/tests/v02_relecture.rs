//! Corrections de la relecture v0.2 : scénarios de bout en bout.

use filetime::{set_file_mtime, FileTime};
use std::fs;
use std::path::{Path, PathBuf};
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

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    set_file_mtime(&p, FileTime::from_unix_time(mtime, 0)).unwrap();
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
    fs::read_to_string(r.journal.as_ref().unwrap()).unwrap()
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
