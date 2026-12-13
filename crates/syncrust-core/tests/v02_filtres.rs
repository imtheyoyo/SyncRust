//! Scénarios de bout en bout : filtres, variables, compteur, taille, scan.

use std::fs;
use std::path::{Path, PathBuf};
use syncrust_core::{lancer, Mode, Profil, Rapport, TypeFiltre};
use tempfile::TempDir;

struct Banc {
    _tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    etat: PathBuf,
    journaux: PathBuf,
}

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
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer(p, simulation, &self.journaux).unwrap()
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, contenu).unwrap();
}

/// Chemins relatifs (avec `/`) de tous les éléments d'un arbre, triés.
fn arbre(racine: &Path) -> Vec<String> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
            if e.metadata().unwrap().is_dir() {
                rec(base, &e.path(), out);
            }
        }
    }
    let mut v = Vec::new();
    rec(racine, racine, &mut v);
    v.sort();
    v
}

fn remplir(b: &Banc) {
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.g, "b.doc", "b");
    ecrire(&b.g, "Sous/c.txt", "c");
    ecrire(&b.g, "Sous/d.doc", "d");
    ecrire(&b.g, "Temp/e.txt", "e");
    ecrire(&b.g, "x.tmp", "x");
}

#[test]
fn exclusions_dos_motifs_multiples_et_dossier() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Sauvegarde);
    p.exclusions = vec!["*.tmp/*.doc".into(), "\\temp\\".into()];
    b.lancer(&p, false);
    assert_eq!(arbre(&b.d), vec!["Sous", "Sous/c.txt", "a.txt"]);
}

#[test]
fn inclusion_dossier_non_inclus_ni_parcouru() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Sauvegarde);
    p.exclusions = Vec::new();
    p.inclusions = vec!["*.txt".into()];
    b.lancer(&p, false);
    // `Sous` et `Temp` ne correspondent pas à l'inclusion : leur contenu est absent.
    assert_eq!(arbre(&b.d), vec!["a.txt"]);
    // En ajoutant les dossiers, le contenu `.txt` est copié.
    p.inclusions = vec!["*.txt/*\\".into()];
    b.lancer(&p, false);
    assert_eq!(
        arbre(&b.d),
        vec!["Sous", "Sous/c.txt", "Temp", "Temp/e.txt", "a.txt"]
    );
}

#[test]
fn exclusion_l_emporte_sur_inclusion() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Sauvegarde);
    p.inclusions = vec!["*.txt/*\\".into()];
    p.exclusions = vec!["\\a.txt".into(), "\\temp\\".into()];
    b.lancer(&p, false);
    assert_eq!(arbre(&b.d), vec!["Sous", "Sous/c.txt"]);
}

#[test]
fn filtre_regex() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Sauvegarde);
    p.type_filtre = TypeFiltre::Regex;
    p.exclusions = vec![r"\\TEMP\\".into(), r"\.doc$".into()];
    b.lancer(&p, false);
    assert_eq!(arbre(&b.d), vec!["Sous", "Sous/c.txt", "a.txt", "x.tmp"]);
}

#[test]
fn regex_invalide_donne_une_erreur() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Sauvegarde);
    p.type_filtre = TypeFiltre::Regex;
    p.exclusions = vec!["(abc".into()];
    let e = lancer(&p, false, &b.journaux).unwrap_err();
    assert!(e.to_string().contains("Motif de filtre invalide"));
    assert!(arbre(&b.d).is_empty());
}

#[test]
fn variable_du_profil_dans_droite() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let mut p = b.profil(Mode::Sauvegarde);
    p.droite = b.d.join("%MAVAR%").join("%YEAR%");
    p.variables
        .insert("MAVAR".into(), "sauv_%PROFILENAME%".into());
    let r = b.lancer(&p, false);
    let annee = chrono::Local::now().format("%Y").to_string();
    assert_eq!(r.copies, 1);
    assert!(b.d.join("sauv_essai").join(&annee).join("a.txt").exists());
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(journal.contains(&format!(
        "Droite : {}",
        b.d.join("sauv_essai").join(&annee).display()
    )));
    assert!(journal.contains("Gauche : "));
}

#[test]
fn autoinc_incremente_en_fin_d_execution_pas_en_simulation() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let mut p = b.profil(Mode::Sauvegarde);
    p.droite = b.d.join("sauv_%AUTOINC%");
    p.autoinc.actif = true;
    p.autoinc.min = 1;
    p.autoinc.max = 2;
    // Simulation : rien n'est écrit, compteur inchangé.
    b.lancer(&p, true);
    assert!(arbre(&b.d).is_empty());
    assert!(!b.etat.join("essai.autoinc").exists());
    b.lancer(&p, false);
    b.lancer(&p, false);
    b.lancer(&p, false);
    assert_eq!(
        arbre(&b.d),
        vec!["sauv_1", "sauv_1/a.txt", "sauv_2", "sauv_2/a.txt"]
    );
    assert_eq!(
        fs::read_to_string(b.etat.join("essai.autoinc")).unwrap(),
        "2"
    );
}

#[test]
fn taille_min_max_des_deux_cotes() {
    let b = banc();
    ecrire(&b.g, "petit.bin", "12");
    ecrire(&b.g, "moyen.bin", "12345678");
    ecrire(&b.g, "grand.bin", &"x".repeat(100));
    let mut p = b.profil(Mode::Sauvegarde);
    p.taille_min = 5;
    p.taille_max = 50;
    b.lancer(&p, false);
    assert_eq!(arbre(&b.d), vec!["moyen.bin"]);
}

#[test]
fn versions_et_copies_temporaires_jamais_scannes() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.g, "$SRV$/v.txt", "v");
    ecrire(&b.g, "Sous/$srv$/w.txt", "w");
    ecrire(&b.g, "Sous/b.txt.syncrust.tmp", "t");
    let p = b.profil(Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert_eq!(arbre(&b.d), vec!["Sous", "a.txt"]);
}

#[test]
fn simulation_sans_ecriture_disque_hors_journal() {
    let b = banc();
    remplir(&b);
    let mut p = b.profil(Mode::Synchro);
    p.droite = b.d.join("nouveau");
    let r = b.lancer(&p, true);
    assert!(r.copies > 0);
    assert!(arbre(&b.d).is_empty());
    assert!(!b.etat.exists());
    assert!(r.journal.is_some());
}

#[test]
fn profil_v01_avec_exclusions_par_defaut() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.g, "Sous/base.db-wal", "w");
    ecrire(&b.g, "Sous/base.db-shm", "w");
    ecrire(&b.g, "x.secor", "w");
    let p = b.profil(Mode::Sauvegarde);
    b.lancer(&p, false);
    assert_eq!(arbre(&b.d), vec!["Sous", "a.txt", "x.secor"]);
}

#[test]
fn miroir_exclusion_par_nom_seul_epargne_le_dossier_de_droite() {
    // Profil v0.1 : `exclusions = ["Archives"]` doit toujours exclure le dossier.
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.d, "Archives/precieux.txt", "precieux");
    ecrire(&b.d, "orphelin.txt", "o");
    let mut p = b.profil(Mode::Miroir);
    p.exclusions = vec!["Archives".to_string()];
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(
        fs::read_to_string(b.d.join("Archives/precieux.txt")).unwrap(),
        "precieux"
    );
    // Seul l'orphelin non exclu est supprimé.
    assert!(!b.d.join("orphelin.txt").exists());
    assert_eq!(r.suppressions, 1);
}

#[test]
fn exclusion_v01_en_forme_de_chemin_est_refusee_sans_rien_supprimer() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.d, "orphelin.txt", "o");
    let mut p = b.profil(Mode::Miroir);
    p.exclusions = vec!["**/node_modules".to_string()];
    let e = lancer(&p, false, &b.journaux).unwrap_err().to_string();
    assert!(e.contains("motif d'exclusion qui exclut tout"), "{e}");
    assert!(b.d.join("orphelin.txt").exists());
    assert!(!b.d.join("a.txt").exists());
    // Écrit avec `\` ou en nom seul : accepté.
    p.exclusions = vec!["node_modules".to_string(), "\\Projets\\tmp\\".to_string()];
    let r = b.lancer(&p, true);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
}
