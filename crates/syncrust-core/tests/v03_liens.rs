//! Lot A v0.3 : liens symboliques et liens physiques, avec de vrais liens Unix
//! (les jonctions et la création de liens Windows sont testées par la CI).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Action, Mode, OptionsLancement, Profil,
    Rapport, TraitementLien,
};
use tempfile::TempDir;

struct Banc {
    tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    ext: PathBuf,
}

const T0: i64 = 1_700_000_000;

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    // Chemins canoniques : les cibles absolues des tests se comparent telles quelles.
    let base = tmp.path().canonicalize().unwrap();
    let g = base.join("gauche");
    let d = base.join("droite");
    let ext = base.join("externe");
    for r in [&g, &d, &ext] {
        fs::create_dir_all(r).unwrap();
    }
    Banc { tmp, g, d, ext }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("liens", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p
    }
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        let o = OptionsLancement {
            autoriser_vss: true,
            ..OptionsLancement::default()
        };
        lancer_avec_options(p, simulation, &self.tmp.path().join("journaux"), &o).unwrap()
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(T0 as u64))
        .unwrap();
}

fn plan_de(p: &Profil) -> (Vec<Action>, Vec<String>, Vec<String>) {
    let (plan, avert) = calculer_plan(p, &OptionsLancement::default()).unwrap();
    (plan.actions, avert, plan.avertissements)
}

fn est_lien(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn cible(p: &Path) -> String {
    fs::read_link(p).unwrap().to_string_lossy().into_owned()
}

// ------------------------------------------------------------------ ignorer

#[test]
fn ignorer_garde_le_comportement_v02() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "x.txt", "x");
    symlink(&b.ext, b.g.join("ld")).unwrap();
    symlink("a.txt", b.g.join("lf")).unwrap();
    let p = b.profil(Mode::Sauvegarde);
    let (actions, avert, plan_avert) = plan_de(&p);
    assert_eq!(
        actions,
        vec![Action::CopierGaucheVersDroite("a.txt".into())]
    );
    assert!(avert.is_empty() && plan_avert.is_empty(), "{avert:?}");
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert!(!b.d.join("ld").exists() && !b.d.join("lf").exists());
}

#[test]
fn ignorer_ne_supprime_pas_le_dossier_qui_contient_un_lien_cote_destination() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    fs::create_dir_all(b.d.join("sous")).unwrap();
    symlink(&b.ext, b.d.join("sous/l")).unwrap();
    let p = b.profil(Mode::Miroir);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // Le dossier « sous » n'est pas supprimé : il contient un lien invisible.
    assert!(est_lien(&b.d.join("sous/l")));
    assert!(b.ext.exists());
}

// ------------------------------------------------------------------- suivre

#[test]
fn suivre_copie_le_contenu_d_un_lien_de_dossier_externe_en_fichiers_reels() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "x.txt", "x");
    ecrire(&b.ext, "sous/y.txt", "y");
    symlink(&b.ext, b.g.join("ld")).unwrap();
    symlink(b.ext.join("x.txt"), b.g.join("lf")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    p.liens.fichiers = TraitementLien::Suivre;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(fs::read_to_string(b.d.join("ld/x.txt")).unwrap(), "x");
    assert_eq!(fs::read_to_string(b.d.join("ld/sous/y.txt")).unwrap(), "y");
    assert_eq!(fs::read_to_string(b.d.join("lf")).unwrap(), "x");
    // Des fichiers et dossiers RÉELS, pas des liens.
    assert!(!est_lien(&b.d.join("ld")) && !est_lien(&b.d.join("lf")));
    // Deuxième passage : rien à faire.
    let (actions, ..) = plan_de(&p);
    assert!(actions.is_empty(), "{actions:?}");
}

#[test]
fn suivre_ignore_un_lien_vers_un_ancetre_avec_avertissement() {
    let b = banc();
    ecrire(&b.g, "a/f.txt", "f");
    symlink(&b.g, b.g.join("a/haut")).unwrap();
    symlink(b.g.join("a"), b.g.join("a/soi")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    let (actions, avert, _) = plan_de(&p);
    assert_eq!(
        actions,
        vec![
            Action::CreerDossierDroite("a".into()),
            Action::CopierGaucheVersDroite("a/f.txt".into()),
        ]
    );
    assert_eq!(avert.len(), 2, "{avert:?}");
    assert!(avert.iter().all(|a| a.contains("lien ignoré")));
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
}

#[test]
fn le_marqueur_force_le_double_scan_mais_jamais_un_cycle() {
    let b = banc();
    ecrire(&b.g, "x/f.txt", "f");
    ecrire(&b.g, "x/syncrust.scan", "");
    // Lien sous la racine vers x : suivi grâce au marqueur (double scan).
    symlink(b.g.join("x"), b.g.join("copie")).unwrap();
    // Lien de x vers x : cycle, jamais suivi même avec le marqueur.
    symlink(b.g.join("x"), b.g.join("x/boucle")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    let (actions, avert, _) = plan_de(&p);
    assert!(actions.contains(&Action::CopierGaucheVersDroite("copie/f.txt".into())));
    assert!(actions.contains(&Action::CopierGaucheVersDroite("x/f.txt".into())));
    assert!(
        !actions.iter().any(|a| format!("{a:?}").contains("boucle")),
        "{actions:?}"
    );
    assert!(
        avert
            .iter()
            .any(|a| a.contains("boucle") && a.contains("cycle")),
        "{avert:?}"
    );
    // Sans le marqueur, le double scan n'a pas lieu.
    fs::remove_file(b.g.join("x/syncrust.scan")).unwrap();
    let (actions, avert, _) = plan_de(&p);
    assert!(!actions.iter().any(|a| format!("{a:?}").contains("copie/")));
    assert!(avert.iter().any(|a| a.contains("copie")), "{avert:?}");
}

#[test]
fn suivre_ignore_les_liens_vers_un_dossier_deja_suivi() {
    let b = banc();
    ecrire(&b.ext, "x.txt", "x");
    symlink(&b.ext, b.g.join("l1")).unwrap();
    symlink(&b.ext, b.g.join("l2")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    let (actions, avert, _) = plan_de(&p);
    let copies = actions
        .iter()
        .filter(|a| matches!(a, Action::CopierGaucheVersDroite(_)))
        .count();
    assert_eq!(copies, 1, "{actions:?}");
    assert_eq!(avert.len(), 1, "{avert:?}");
}

#[test]
fn suivre_n_est_jamais_applique_a_la_destination() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "intrus.txt", "i");
    symlink(&b.ext, b.d.join("ld")).unwrap();
    let mut p = b.profil(Mode::Miroir);
    p.liens.dossiers = TraitementLien::Suivre;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // Rien n'a été supprimé à travers le lien de la destination.
    assert!(b.ext.join("intrus.txt").exists());
    assert!(est_lien(&b.d.join("ld")));
}

#[test]
fn suivre_une_cible_pendante_est_ignoree_avec_avertissement() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    symlink(b.g.join("absent"), b.g.join("pendant")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.fichiers = TraitementLien::Suivre;
    let (actions, avert, _) = plan_de(&p);
    assert_eq!(
        actions,
        vec![Action::CopierGaucheVersDroite("a.txt".into())]
    );
    assert_eq!(avert.len(), 1, "{avert:?}");
}

#[test]
fn le_confinement_empeche_de_suivre_un_lien_qui_sort() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "secret.txt", "s");
    symlink(&b.ext, b.g.join("sortie")).unwrap();
    symlink(b.g.join("a.txt"), b.g.join("interne")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    p.liens.fichiers = TraitementLien::Suivre;
    let o = OptionsLancement {
        confinement: Some(b.g.clone()),
        ..OptionsLancement::default()
    };
    let (plan, avert) = calculer_plan(&p, &o).unwrap();
    assert!(!plan
        .actions
        .iter()
        .any(|a| format!("{a:?}").contains("secret")));
    assert!(
        avert
            .iter()
            .any(|a| a.contains("sortie") && a.contains("confinement")),
        "{avert:?}"
    );
    // Le lien de fichier qui reste dans la racine est suivi.
    assert!(plan
        .actions
        .contains(&Action::CopierGaucheVersDroite("interne".into())));
}

#[test]
fn les_filtres_s_appliquent_aux_liens() {
    let b = banc();
    ecrire(&b.ext, "x.txt", "x");
    symlink(&b.ext, b.g.join("cache")).unwrap();
    symlink("a.txt", b.g.join("garde.lnk")).unwrap();
    symlink("a.txt", b.g.join("exclu.tmp")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::CopierLien;
    p.liens.fichiers = TraitementLien::CopierLien;
    p.exclusions = vec!["*.tmp".into(), "\\cache\\".into()];
    let (actions, ..) = plan_de(&p);
    assert_eq!(
        actions,
        vec![Action::CopierLienGaucheVersDroite("garde.lnk".into())]
    );
}

// -------------------------------------------------------------- copier_lien

fn profil_liens(b: &Banc, mode: Mode) -> Profil {
    let mut p = b.profil(mode);
    p.liens.dossiers = TraitementLien::CopierLien;
    p.liens.fichiers = TraitementLien::CopierLien;
    p
}

#[test]
fn copier_lien_recree_les_liens_a_l_identique_et_corrige_sous_la_base() {
    let b = banc();
    ecrire(&b.g, "dos/f.txt", "f");
    symlink("dos/f.txt", b.g.join("relatif")).unwrap();
    symlink(b.g.join("dos"), b.g.join("abs_interne")).unwrap();
    symlink(&b.ext, b.g.join("abs_externe")).unwrap();
    let p = profil_liens(&b, Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.liens_copies, 3);
    assert_eq!(cible(&b.d.join("relatif")), "dos/f.txt");
    // Jonction ou lien absolu sous la base : réécrit vers la destination.
    assert_eq!(
        cible(&b.d.join("abs_interne")),
        b.d.join("dos").to_string_lossy()
    );
    // Cible hors base : inchangée.
    assert_eq!(cible(&b.d.join("abs_externe")), b.ext.to_string_lossy());
    // Le contenu n'est pas dupliqué à travers les liens.
    assert!(est_lien(&b.d.join("relatif")));
    assert_eq!(fs::read_to_string(b.d.join("relatif")).unwrap(), "f");
    // Passage suivant : plan vide (la correction est reconnue comme conforme).
    let (actions, avert, _) = plan_de(&p);
    assert!(
        actions.is_empty() && avert.is_empty(),
        "{actions:?} {avert:?}"
    );
    let r = b.lancer(&p, false);
    assert_eq!((r.liens_copies, code_retour(&r)), (0, 0));
}

#[test]
fn copier_lien_sans_correction_copie_la_cible_telle_quelle() {
    let b = banc();
    ecrire(&b.g, "dos/f.txt", "f");
    symlink(b.g.join("dos"), b.g.join("l")).unwrap();
    let mut p = profil_liens(&b, Mode::Sauvegarde);
    p.liens.corriger_cible = false;
    b.lancer(&p, false);
    assert_eq!(cible(&b.d.join("l")), b.g.join("dos").to_string_lossy());
    assert!(plan_de(&p).0.is_empty());
}

#[test]
fn copier_lien_en_simulation_n_ecrit_rien() {
    let b = banc();
    symlink("x", b.g.join("l")).unwrap();
    let p = profil_liens(&b, Mode::Sauvegarde);
    let r = b.lancer(&p, true);
    assert_eq!(r.liens_copies, 1);
    assert!(fs::symlink_metadata(b.d.join("l")).is_err());
}

#[test]
fn un_lien_face_a_un_dossier_reel_donne_un_conflit_sans_suppression() {
    let b = banc();
    ecrire(&b.d, "l/precieux.txt", "garder");
    symlink("ailleurs", b.g.join("l")).unwrap();
    ecrire(&b.g, "f", "fichier");
    symlink("ailleurs", b.d.join("f")).unwrap();
    for mode in [Mode::Sauvegarde, Mode::Miroir, Mode::Synchro] {
        let p = profil_liens(&b, mode);
        let (actions, ..) = plan_de(&p);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Conflit(c, _) if c == "l")),
            "{mode:?} : {actions:?}"
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Conflit(c, _) if c == "f")),
            "{mode:?} : {actions:?}"
        );
        assert_eq!(
            actions
                .iter()
                .filter(|a| matches!(a, Action::SupprimerDroite(_) | Action::SupprimerGauche(_)))
                .count(),
            0,
            "{mode:?}"
        );
    }
    let r = b.lancer(&profil_liens(&b, Mode::Miroir), false);
    assert_eq!(r.conflits.len(), 2, "{r:?}");
    assert_eq!(
        fs::read_to_string(b.d.join("l/precieux.txt")).unwrap(),
        "garder"
    );
    assert!(est_lien(&b.d.join("f")));
}

#[test]
fn le_miroir_supprime_un_lien_orphelin_seul_la_cible_reste_intacte() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "x.txt", "x");
    symlink(&b.ext, b.d.join("orphelin_dossier")).unwrap();
    symlink(b.ext.join("x.txt"), b.d.join("orphelin_fichier")).unwrap();
    let p = profil_liens(&b, Mode::Miroir);
    let (actions, ..) = plan_de(&p);
    assert!(actions.contains(&Action::SupprimerDroite("orphelin_dossier".into())));
    assert!(actions.contains(&Action::SupprimerDroite("orphelin_fichier".into())));
    // Simulation : rien n'est supprimé.
    let r = b.lancer(&p, true);
    assert_eq!(r.suppressions, 2);
    assert!(est_lien(&b.d.join("orphelin_dossier")));
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.suppressions, 2);
    assert!(fs::symlink_metadata(b.d.join("orphelin_dossier")).is_err());
    assert!(fs::symlink_metadata(b.d.join("orphelin_fichier")).is_err());
    // Les cibles sont intactes.
    assert_eq!(fs::read_to_string(b.ext.join("x.txt")).unwrap(), "x");
    assert!(b.ext.is_dir());
}

#[test]
fn le_miroir_remplace_un_lien_different_sans_toucher_a_l_ancienne_cible() {
    let b = banc();
    ecrire(&b.ext, "ancien/f.txt", "garder");
    symlink("nouvelle", b.g.join("l")).unwrap();
    symlink(b.ext.join("ancien"), b.d.join("l")).unwrap();
    let p = profil_liens(&b, Mode::Miroir);
    assert_eq!(
        plan_de(&p).0,
        vec![Action::CopierLienGaucheVersDroite("l".into())]
    );
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(cible(&b.d.join("l")), "nouvelle");
    assert_eq!(
        fs::read_to_string(b.ext.join("ancien/f.txt")).unwrap(),
        "garder"
    );
}

#[test]
fn un_lien_n_est_jamais_mis_en_version() {
    let b = banc();
    symlink("nouvelle", b.g.join("l")).unwrap();
    symlink("ancienne", b.d.join("l")).unwrap();
    ecrire(&b.d, "orphelin.txt", "x");
    symlink("x", b.d.join("orphelin_lien")).unwrap();
    let mut p = profil_liens(&b, Mode::Miroir);
    p.versions.droite = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // Le fichier orphelin est mis en version, pas les liens.
    assert_eq!(r.versions_creees, 1, "{r:?}");
    let sv = b.d.join("$SRV$");
    let versions: Vec<String> = fs::read_dir(&sv)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        versions
            .iter()
            .all(|n| !n.contains("lien") && !n.starts_with('l')),
        "{versions:?}"
    );
}

#[test]
fn copier_lien_ne_traverse_pas_un_lien_du_chemin_de_destination() {
    let b = banc();
    // « sous » est un lien côté destination : on n'écrit jamais à travers.
    fs::create_dir_all(b.g.join("sous")).unwrap();
    symlink("x", b.g.join("sous/l")).unwrap();
    symlink(&b.ext, b.d.join("sous")).unwrap();
    let p = profil_liens(&b, Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert!(!r.erreurs.is_empty() || !r.conflits.is_empty(), "{r:?}");
    assert!(fs::symlink_metadata(b.ext.join("l")).is_err());
}

#[test]
fn lien_vers_fichier_et_lien_vers_dossier_ont_chacun_leur_traitement() {
    let b = banc();
    ecrire(&b.g, "dos/f.txt", "f");
    symlink("dos/f.txt", b.g.join("lf")).unwrap();
    symlink("dos", b.g.join("ld")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.fichiers = TraitementLien::CopierLien;
    // Les liens de dossier restent ignorés.
    let (actions, ..) = plan_de(&p);
    assert!(actions.contains(&Action::CopierLienGaucheVersDroite("lf".into())));
    assert!(!actions.iter().any(|a| format!("{a:?}").contains("\"ld\"")));
}

// ------------------------------------------------------------------ synchro

#[test]
fn synchro_propage_la_creation_et_la_suppression_d_un_lien() {
    let b = banc();
    ecrire(&b.ext, "x.txt", "x");
    ecrire(&b.g, "autre.txt", "autre");
    symlink(b.ext.join("x.txt"), b.g.join("l")).unwrap();
    let p = profil_liens(&b, Mode::Synchro);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(cible(&b.d.join("l")), b.ext.join("x.txt").to_string_lossy());
    // Passage suivant : rien.
    assert!(plan_de(&p).0.is_empty());
    // Le lien est supprimé à gauche : la suppression est propagée au lien seul.
    fs::remove_file(b.g.join("l")).unwrap();
    let (actions, ..) = plan_de(&p);
    assert_eq!(actions, vec![Action::SupprimerDroite("l".into())]);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert!(fs::symlink_metadata(b.d.join("l")).is_err());
    assert_eq!(fs::read_to_string(b.ext.join("x.txt")).unwrap(), "x");
}

#[test]
fn synchro_lien_modifie_d_un_seul_cote_est_propage_et_des_deux_cotes_est_un_conflit() {
    let b = banc();
    symlink("v1", b.g.join("l")).unwrap();
    let p = profil_liens(&b, Mode::Synchro);
    b.lancer(&p, false);
    // Modifié à droite seulement : propagé vers la gauche.
    fs::remove_file(b.d.join("l")).unwrap();
    symlink("v2", b.d.join("l")).unwrap();
    assert_eq!(
        plan_de(&p).0,
        vec![Action::CopierLienDroiteVersGauche("l".into())]
    );
    b.lancer(&p, false);
    assert_eq!(cible(&b.g.join("l")), "v2");
    // Modifié des deux côtés : conflit, rien n'est écrasé.
    fs::remove_file(b.g.join("l")).unwrap();
    symlink("g3", b.g.join("l")).unwrap();
    fs::remove_file(b.d.join("l")).unwrap();
    symlink("d3", b.d.join("l")).unwrap();
    let (actions, ..) = plan_de(&p);
    assert!(
        matches!(actions.as_slice(), [Action::Conflit(c, _)] if c == "l"),
        "{actions:?}"
    );
    let r = b.lancer(&p, false);
    assert_eq!(r.conflits.len(), 1);
    assert_eq!(
        (cible(&b.g.join("l")), cible(&b.d.join("l"))),
        ("g3".into(), "d3".into())
    );
}

#[test]
fn l_etat_de_base_v02_reste_lisible_avec_les_liens() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let p = profil_liens(&b, Mode::Synchro);
    // Premier passage sans lien : état au format v0.2 (taille et date).
    b.lancer(&p, false);
    let etat = fs::read_to_string(b.tmp.path().join("etat/liens.etat.json")).unwrap();
    assert!(etat.contains("\"mtime\"") && !etat.contains("lien"));
    // Un lien apparaît : l'état existant est relu, le lien est ajouté.
    symlink("a.txt", b.g.join("l")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert!(plan_de(&p).0.is_empty());
}

// ------------------------------------------------------------ liens physiques

#[test]
fn liens_physiques_recrees_a_destination() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu");
    fs::hard_link(b.g.join("a.txt"), b.g.join("b.txt")).unwrap();
    ecrire(&b.g, "seul.txt", "seul");
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.liens_physiques = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.liens_physiques_crees, 1);
    assert_eq!(fs::metadata(b.d.join("a.txt")).unwrap().nlink(), 2);
    assert_eq!(
        fs::metadata(b.d.join("a.txt")).unwrap().ino(),
        fs::metadata(b.d.join("b.txt")).unwrap().ino()
    );
    assert_eq!(fs::metadata(b.d.join("seul.txt")).unwrap().nlink(), 1);
    let journal = syncrust_core::journal::lire_texte(&r.journal.unwrap()).unwrap();
    assert!(journal.contains("lien physique créé"), "{journal}");
    // Deuxième passage : plus de groupe à recréer, plan vide.
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(plan.actions.is_empty() && plan.groupes_liens_physiques.is_empty());
    let r = b.lancer(&p, false);
    assert_eq!((r.liens_physiques_crees, code_retour(&r)), (0, 0));
}

#[test]
fn liens_physiques_non_demandes_donnent_des_fichiers_separes() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu");
    fs::hard_link(b.g.join("a.txt"), b.g.join("b.txt")).unwrap();
    let p = b.profil(Mode::Sauvegarde);
    b.lancer(&p, false);
    assert_eq!(fs::metadata(b.d.join("a.txt")).unwrap().nlink(), 1);
}

#[test]
fn liens_physiques_seulement_sous_la_base() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu");
    // Second lien physique HORS de la base : le groupe ne contient qu'un membre.
    fs::hard_link(b.g.join("a.txt"), b.ext.join("dehors.txt")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.liens_physiques = true;
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(plan.groupes_liens_physiques.is_empty());
    b.lancer(&p, false);
    assert_eq!(fs::metadata(b.d.join("a.txt")).unwrap().nlink(), 1);
}

#[test]
fn liens_physiques_en_simulation_n_ecrivent_rien() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu");
    fs::hard_link(b.g.join("a.txt"), b.g.join("b.txt")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.liens_physiques = true;
    let r = b.lancer(&p, true);
    assert_eq!(r.liens_physiques_crees, 1);
    assert!(!b.d.join("a.txt").exists());
}

#[test]
fn liens_physiques_en_synchro_sont_signales_et_ignores() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu");
    fs::hard_link(b.g.join("a.txt"), b.g.join("b.txt")).unwrap();
    let mut p = b.profil(Mode::Synchro);
    p.liens.liens_physiques = true;
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(plan.groupes_liens_physiques.is_empty());
    assert!(plan
        .avertissements
        .iter()
        .any(|a| a.contains("liens physiques")));
}
