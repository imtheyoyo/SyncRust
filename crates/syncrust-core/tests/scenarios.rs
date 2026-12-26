//! Scénarios d'intégration correspondant à docs/TESTS_v0.1.md.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::{code_retour, lancer, Mode, Profil, Rapport};
use tempfile::TempDir;

struct Banc {
    _tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    etat: PathBuf,
    journaux: PathBuf,
}

const T0: i64 = 1_700_000_000;

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    let d = tmp.path().join("droite");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    Banc {
        etat: tmp.path().join("etat"),
        journaux: tmp.path().join("journaux"),
        g,
        d,
        _tmp: tmp,
    }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("essai", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.etat.clone());
        p
    }
    fn lancer(&self, mode: Mode) -> Rapport {
        lancer(&self.profil(mode), false, &self.journaux).unwrap()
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

fn mtime_secs(m: &fs::Metadata) -> i64 {
    match m.modified().unwrap().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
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

fn mtime(racine: &Path, rel: &str) -> i64 {
    let m = fs::metadata(racine.join(rel)).unwrap();
    mtime_secs(&m)
}

/// Liste triée de tous les éléments d'un arbre avec taille et date.
fn instantane(racine: &Path) -> Vec<(String, u64, i64)> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<(String, u64, i64)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, m.len(), mtime_secs(&m)));
            if m.is_dir() {
                rec(base, &e.path(), out);
            }
        }
    }
    let mut v = Vec::new();
    rec(racine, racine, &mut v);
    v.sort();
    v
}

#[test]
fn scenario_01_sauvegarde_fichier_nouveau_copie() {
    let b = banc();
    ecrire(&b.g, "nouveau.txt", "salut", T0);
    ecrire(&b.g, "sous/dossier/autre.txt", "x", T0);
    let r = b.lancer(Mode::Sauvegarde);
    assert_eq!(lire(&b.d, "nouveau.txt"), "salut");
    assert_eq!(lire(&b.d, "sous/dossier/autre.txt"), "x");
    assert_eq!(r.copies, 2);
    assert_eq!(code_retour(&r), 0);
}

#[test]
fn scenario_02_sauvegarde_modifie_ecrase_meme_si_destination_plus_recente() {
    let b = banc();
    ecrire(&b.g, "a.txt", "version gauche", T0);
    ecrire(&b.d, "a.txt", "ancienne droite", T0 + 5000);
    let r = b.lancer(Mode::Sauvegarde);
    assert_eq!(lire(&b.d, "a.txt"), "version gauche");
    assert_eq!(r.copies, 1);
}

#[test]
fn scenario_03_sauvegarde_fichier_seulement_a_droite_conserve() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "garde-moi", T0);
    let r = b.lancer(Mode::Sauvegarde);
    assert_eq!(lire(&b.d, "orphelin.txt"), "garde-moi");
    assert_eq!(r.suppressions, 0);
}

#[test]
fn scenario_04_miroir_fichier_seulement_a_droite_supprime() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "b.txt", "b", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "x", T0);
    ecrire(&b.d, "vieux/dossier/y.txt", "y", T0);
    let r = b.lancer(Mode::Miroir);
    assert!(!b.d.join("orphelin.txt").exists());
    assert!(!b.d.join("vieux").exists());
    assert_eq!(lire(&b.d, "a.txt"), "a");
    assert_eq!(r.suppressions, 4);
    assert_eq!(code_retour(&r), 0);
}

#[test]
fn scenario_05_synchro_premiere_execution_sans_suppression() {
    let b = banc();
    ecrire(&b.g, "gauche_seul.txt", "g", T0);
    ecrire(&b.d, "droite_seul.txt", "d", T0);
    ecrire(&b.g, "commun.txt", "ancien", T0);
    ecrire(&b.d, "commun.txt", "recent!", T0 + 1000);
    let r = b.lancer(Mode::Synchro);
    assert_eq!(r.suppressions, 0);
    assert_eq!(lire(&b.d, "gauche_seul.txt"), "g");
    assert_eq!(lire(&b.g, "droite_seul.txt"), "d");
    assert_eq!(lire(&b.g, "commun.txt"), "recent!");
    assert_eq!(code_retour(&r), 0);
}

#[test]
fn scenario_06_synchro_deuxieme_execution_suppression_propagee() {
    let b = banc();
    for n in ["a", "b", "c"] {
        ecrire(&b.g, &format!("{n}.txt"), n, T0);
    }
    let r1 = b.lancer(Mode::Synchro);
    assert_eq!(r1.copies, 3);
    // Suppression à gauche et à droite de deux fichiers différents.
    fs::remove_file(b.g.join("b.txt")).unwrap();
    fs::remove_file(b.d.join("c.txt")).unwrap();
    let r2 = b.lancer(Mode::Synchro);
    assert_eq!(r2.suppressions, 2);
    assert!(!b.d.join("b.txt").exists());
    assert!(!b.g.join("c.txt").exists());
    assert!(b.g.join("a.txt").exists() && b.d.join("a.txt").exists());
    assert_eq!(code_retour(&r2), 0);
    // Troisième passage : plus rien à faire.
    let r3 = b.lancer(Mode::Synchro);
    assert_eq!((r3.copies, r3.suppressions), (0, 0));
}

#[test]
fn scenario_06b_etat_ignore_si_le_couple_change() {
    let b = banc();
    for n in ["a", "b", "c"] {
        ecrire(&b.g, &format!("{n}.txt"), n, T0);
    }
    b.lancer(Mode::Synchro);
    // Autre dossier de droite, avec un fichier de plus : pas de base, donc aucune suppression.
    let autre = b.d.parent().unwrap().join("autre_droite");
    ecrire(&autre, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Synchro);
    p.droite = autre.clone();
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert_eq!(r.suppressions, 0);
    assert_eq!(lire(&autre, "b.txt"), "b");
}

#[test]
fn scenario_07_synchro_modifie_des_deux_cotes_est_un_conflit() {
    let b = banc();
    ecrire(&b.g, "doc.txt", "origine", T0);
    ecrire(&b.g, "autre.txt", "o", T0);
    b.lancer(Mode::Synchro);
    ecrire(&b.g, "doc.txt", "modif gauche", T0 + 100);
    ecrire(&b.d, "doc.txt", "modif droite plus longue", T0 + 200);
    let r = b.lancer(Mode::Synchro);
    assert_eq!(r.conflits.len(), 1);
    assert!(r.conflits[0].starts_with("doc.txt"));
    assert_eq!(code_retour(&r), 1);
    assert_eq!(lire(&b.g, "doc.txt"), "modif gauche");
    assert_eq!(lire(&b.d, "doc.txt"), "modif droite plus longue");
    // Le conflit persiste tant qu'il n'est pas résolu.
    let r2 = b.lancer(Mode::Synchro);
    assert_eq!(r2.conflits.len(), 1);
}

#[test]
fn scenario_07b_synchro_taille_differente_meme_date_conflit() {
    let b = banc();
    ecrire(&b.g, "x.txt", "court", T0);
    ecrire(&b.d, "x.txt", "beaucoup plus long", T0 + 1);
    let r = b.lancer(Mode::Synchro);
    assert_eq!(r.conflits.len(), 1);
    assert_eq!(r.copies, 0);
}

#[test]
fn scenario_08_tolerances_2s_et_3600s_identiques() {
    let b = banc();
    ecrire(&b.g, "a.txt", "meme", T0);
    ecrire(&b.d, "a.txt", "meme", T0 + 2);
    ecrire(&b.g, "b.txt", "meme", T0);
    ecrire(&b.d, "b.txt", "meme", T0 + 3600);
    ecrire(&b.g, "c.txt", "meme", T0);
    ecrire(&b.d, "c.txt", "meme", T0 - 3599);
    let r = b.lancer(Mode::Sauvegarde);
    assert_eq!(r.copies, 0);
    // Hors tolérance : copié.
    ecrire(&b.d, "a.txt", "meme", T0 + 10);
    ecrire(&b.d, "b.txt", "meme", T0 + 7200);
    let r = b.lancer(Mode::Sauvegarde);
    assert_eq!(r.copies, 2);
}

#[test]
fn scenario_08b_tolerance_heure_desactivable() {
    let b = banc();
    ecrire(&b.g, "b.txt", "meme", T0);
    ecrire(&b.d, "b.txt", "meme", T0 + 3600);
    let mut p = b.profil(Mode::Sauvegarde);
    p.tolerance_heure = false;
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert_eq!(r.copies, 1);
}

#[test]
fn scenario_09_simulation_aucune_modification_sur_disque() {
    for mode in [Mode::Sauvegarde, Mode::Miroir, Mode::Synchro] {
        let b = banc();
        ecrire(&b.g, "a.txt", "a", T0);
        ecrire(&b.g, "dos/b.txt", "b", T0);
        ecrire(&b.d, "orphelin.txt", "o", T0);
        ecrire(&b.d, "a.txt", "different", T0 + 99);
        let avant_g = instantane(&b.g);
        let avant_d = instantane(&b.d);
        let r = lancer(&b.profil(mode), true, &b.journaux).unwrap();
        assert!(r.simulation);
        assert!(r.copies > 0);
        assert_eq!(instantane(&b.g), avant_g);
        assert_eq!(instantane(&b.d), avant_d);
        assert!(!b.etat.exists(), "aucun état écrit en simulation");
    }
}

#[test]
fn scenario_09b_simulation_vers_destination_inexistante() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.droite = b.d.join("pas_encore");
    let r = lancer(&p, true, &b.journaux).unwrap();
    assert_eq!(r.copies, 1);
    assert!(!p.droite.exists());
}

#[test]
fn scenario_10_garde_fou_source_vide_en_miroir() {
    let b = banc();
    ecrire(&b.d, "important1.txt", "1", T0);
    ecrire(&b.d, "dos/important2.txt", "2", T0);
    let r = b.lancer(Mode::Miroir);
    assert!(r
        .abandon
        .as_deref()
        .unwrap()
        .contains("Trop de fichiers seront supprimés"));
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.suppressions, 0);
    assert_eq!(lire(&b.d, "important1.txt"), "1");
    assert_eq!(lire(&b.d, "dos/important2.txt"), "2");
}

#[test]
fn scenario_10b_garde_fou_desactive_ou_seuil_personnalise() {
    let b = banc();
    ecrire(&b.d, "a.txt", "1", T0);
    let mut p = b.profil(Mode::Miroir);
    p.garde_suppression_pct = 0;
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert_eq!(r.suppressions, 1);

    let b = banc();
    ecrire(&b.g, "reste.txt", "r", T0);
    ecrire(&b.d, "reste.txt", "r", T0);
    for i in 0..4 {
        ecrire(&b.d, &format!("x{i}.txt"), "x", T0);
    }
    let mut p = b.profil(Mode::Miroir);
    p.garde_suppression_pct = 50;
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert_eq!(code_retour(&r), 3);
    assert!(b.d.join("x0.txt").exists());
}

#[test]
fn scenario_11_date_de_modification_conservee_apres_copie() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0 - 123_456);
    ecrire(&b.g, "dos/b.txt", "b", T0 - 999);
    b.lancer(Mode::Sauvegarde);
    assert_eq!(mtime(&b.d, "a.txt"), T0 - 123_456);
    assert_eq!(mtime(&b.d, "dos/b.txt"), T0 - 999);
    // Synchro : copie droite -> gauche conserve aussi la date.
    let b = banc();
    ecrire(&b.d, "c.txt", "c", T0 - 5000);
    b.lancer(Mode::Synchro);
    assert_eq!(mtime(&b.g, "c.txt"), T0 - 5000);
}

#[test]
fn exclusions_et_journal() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "base.db-wal", "w", T0);
    let r = b.lancer(Mode::Sauvegarde);
    assert!(!b.d.join("base.db-wal").exists());
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(journal.contains("Début") && journal.contains("Fin"));
    assert!(journal.contains("Profil : essai") && journal.contains("Mode : sauvegarde"));
    assert!(journal.contains("1 copie(s)"));
    assert!(
        !journal.contains("Copie (gauche"),
        "pas de ligne par fichier par défaut"
    );
}

#[test]
fn source_inexistante_est_une_erreur() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.gauche = b.g.join("absent");
    assert!(lancer(&p, false, &b.journaux).is_err());
}

#[test]
fn dossiers_imbriques_refuses() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.droite = b.g.join("dedans");
    fs::create_dir_all(&p.droite).unwrap();
    assert!(lancer(&p, false, &b.journaux).is_err());
}
