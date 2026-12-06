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
