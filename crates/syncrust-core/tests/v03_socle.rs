//! Lot 0 v0.3 : socle commun (accroches du moteur, corrections mineures de v0.2).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::executer::executer_session;
use syncrust_core::{
    calculer_plan, code_retour, lancer, lancer_avec_options, Action, Erreur, Journal, Mode,
    OptionsLancement, Plan, Profil, Programme, Session,
};
use tempfile::TempDir;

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
    fn nb_journaux(&self) -> usize {
        fs::read_dir(&self.journaux)
            .map(|d| {
                d.filter(|e| {
                    e.as_ref()
                        .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
                })
                .count()
            })
            .unwrap_or(0)
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime as u64))
        .unwrap();
}

const T0: i64 = 1_700_000_000;

// ------------------------------------------------------------ correction 2

#[test]
fn deux_executions_donnent_deux_journaux() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let p = b.profil(Mode::Sauvegarde);
    let r1 = lancer(&p, true, &b.journaux).unwrap();
    let r2 = lancer(&p, true, &b.journaux).unwrap();
    let (j1, j2) = (r1.journal.unwrap(), r2.journal.unwrap());
    assert_ne!(j1, j2);
    assert!(j1.exists() && j2.exists());
    assert_eq!(b.nb_journaux(), 2);
    // Un échec avant le scan écrit aussi son journal, sous un nom unique.
    let mut cassé = b.profil(Mode::Sauvegarde);
    cassé.gauche = b.tmp.path().join("absent");
    assert!(lancer(&cassé, true, &b.journaux).is_err());
    assert!(lancer(&cassé, true, &b.journaux).is_err());
    assert_eq!(b.nb_journaux(), 4);
}

// ------------------------------------------------------------ correction 3

#[test]
fn miroir_dossier_dont_le_contenu_est_exclu_est_conserve_sans_avertissement() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    // Dossier orphelin à droite dont le seul contenu est exclu par défaut.
    ecrire(&b.d, "orphelin/x.db-wal", "x", T0);
    let p = b.profil(Mode::Miroir);
    for _ in 0..2 {
        let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
        assert!(
            !plan
                .actions
                .iter()
                .any(|a| matches!(a, Action::SupprimerDroite(_))),
            "{:?}",
            plan.actions
        );
        assert!(plan.avertissements.is_empty(), "{:?}", plan.avertissements);
        let r = lancer(&p, false, &b.journaux).unwrap();
        assert!(r.erreurs.is_empty() && r.avertissements.is_empty(), "{r:?}");
        assert_eq!(code_retour(&r), 0);
        assert_eq!(r.suppressions, 0);
        assert!(b.d.join("orphelin/x.db-wal").exists());
    }
}

#[test]
fn miroir_dossier_orphelin_vraiment_vide_est_toujours_supprime() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin/f.txt", "f", T0);
    let p = b.profil(Mode::Miroir);
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert_eq!(r.suppressions, 2);
    assert!(!b.d.join("orphelin").exists());
}

#[test]
fn miroir_dossier_avec_fichier_et_contenu_exclu_perd_le_fichier_seulement() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin/f.txt", "f", T0);
    ecrire(&b.d, "orphelin/x.db-wal", "x", T0);
    let r = lancer(&b.profil(Mode::Miroir), false, &b.journaux).unwrap();
    assert!(r.erreurs.is_empty());
    assert!(!b.d.join("orphelin/f.txt").exists());
    assert!(b.d.join("orphelin/x.db-wal").exists());
    // Second passage : plus rien à signaler.
    let r2 = lancer(&b.profil(Mode::Miroir), false, &b.journaux).unwrap();
    assert_eq!(code_retour(&r2), 0);
    assert_eq!(r2.suppressions, 0);
}

// ------------------------------------------------------------ autorisations

#[test]
fn vss_refuse_sans_autorisation() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.verrous.vss = syncrust_core::ModeVss::Toujours;
    let e = lancer_avec_options(&p, true, &b.journaux, &OptionsLancement::default()).unwrap_err();
    assert!(matches!(e, Erreur::Profil(_)), "{e}");
    assert_eq!(b.nb_journaux(), 1, "le refus est journalisé");
    // Autorisé : le bouchon retombe sur la lecture directe avec un avertissement.
    let o = OptionsLancement {
        autoriser_vss: true,
        ..OptionsLancement::default()
    };
    let r = lancer_avec_options(&p, true, &b.journaux, &o).unwrap();
    assert!(r.erreurs.is_empty());
}

#[test]
fn profil_incoherent_refuse_avant_tout_effet() {
    let b = banc();
    let marqueur = b.tmp.path().join("avant_execute");
    let mut p = b.profil(Mode::Synchro);
    p.compression.mode = syncrust_core::ModeCompression::Unique;
    p.programme_avant = Some(programme_marqueur(&marqueur));
    let e = lancer(&p, false, &b.journaux).unwrap_err();
    assert!(matches!(e, Erreur::Profil(_)));
    assert!(
        !marqueur.exists(),
        "le programme « avant » ne doit pas s'exécuter"
    );
    assert!(calculer_plan(&p, &OptionsLancement::default()).is_err());
}

#[cfg(not(windows))]
fn programme_marqueur(marqueur: &Path) -> Programme {
    Programme {
        commande: "sh".into(),
        arguments: vec!["-c".into(), format!("echo x > '{}'", marqueur.display())],
        ..Programme::default()
    }
}

#[cfg(windows)]
fn programme_marqueur(marqueur: &Path) -> Programme {
    Programme {
        commande: "cmd".into(),
        arguments: vec!["/C".into(), format!("echo x> \"{}\"", marqueur.display())],
        ..Programme::default()
    }
}

#[cfg(not(windows))]
#[test]
fn elevation_requise_avant_le_programme_avant() {
    let b = banc();
    let marqueur = b.tmp.path().join("avant_execute");
    let mut p = b.profil(Mode::Sauvegarde);
    p.elevation = syncrust_core::Elevation::Toujours;
    p.programme_avant = Some(programme_marqueur(&marqueur));
    let e = lancer(&p, false, &b.journaux).unwrap_err();
    assert!(matches!(e, Erreur::ElevationRequise(_)), "{e}");
    assert!(!marqueur.exists());
    assert_eq!(b.nb_journaux(), 1);
}

#[test]
fn elevation_jamais_passe_hors_windows_non_eleve() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.elevation = syncrust_core::Elevation::Jamais;
    ecrire(&b.g, "a.txt", "a", T0);
    if !syncrust_core::privileges::est_eleve() {
        let r = lancer(&p, true, &b.journaux).unwrap();
        assert!(r.erreurs.is_empty());
    }
}

#[test]
fn section_reseau_refusee_par_le_bouchon_avec_journal() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.reseau.droite = Some(syncrust_core::ConnexionReseau::default());
    let e = lancer(&p, true, &b.journaux).unwrap_err();
    assert!(matches!(e, Erreur::Reseau(_)));
    assert_eq!(b.nb_journaux(), 1);
}

#[test]
fn compression_ecrit_une_archive_par_fichier_et_non_le_fichier() {
    // Depuis le lot D, la compression n'est plus un bouchon : la destination
    // reçoit `a.txt.zip` (détails dans `v03_compression.rs`).
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.compression.mode = syncrust_core::ModeCompression::ParFichier;
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    let noms: Vec<_> = fs::read_dir(&b.d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(noms, ["a.txt.zip"]);
}

// ------------------------------------------------------------ accroches

#[test]
fn lecture_depuis_une_racine_differente_de_l_ecriture() {
    let b = banc();
    // « Instantané » : même arborescence, autre contenu et autre date.
    let snap = b.tmp.path().join("snap");
    ecrire(&b.g, "a.txt", "vivant", T0 + 500);
    ecrire(&snap, "a.txt", "instantane", T0);
    let p = b.profil(Mode::Sauvegarde);
    let plan = Plan {
        actions: vec![Action::CopierGaucheVersDroite("a.txt".into())],
        ..Plan::default()
    };
    let mut session = Session::locale(&p);
    session.racine_lecture_gauche = snap.clone();
    let r = executer_session(&p, &plan, false, &mut Journal::new(), &session);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(fs::read_to_string(b.d.join("a.txt")).unwrap(), "instantane");
    // Date du contenu réellement lu, pas celle du fichier vivant.
    let mtime = fs::metadata(b.d.join("a.txt")).unwrap().modified().unwrap();
    assert_eq!(mtime, UNIX_EPOCH + Duration::from_secs(T0 as u64));
    // La source vivante n'est pas touchée.
    assert_eq!(fs::read_to_string(b.g.join("a.txt")).unwrap(), "vivant");
    assert_eq!(
        r.lus_depuis_instantane, 0,
        "origine Directe dans le bouchon"
    );
}

#[test]
fn nouvelles_actions_en_simulation_et_en_reel() {
    let b = banc();
    let p = b.profil(Mode::Sauvegarde);
    let plan = Plan {
        actions: vec![
            Action::CopierLienGaucheVersDroite("l".into()),
            Action::CopierLienDroiteVersGauche("l2".into()),
            Action::CopierSecuriteGaucheVersDroite("s".into()),
            Action::CopierSecuriteDroiteVersGauche("s2".into()),
        ],
        ..Plan::default()
    };
    let r = syncrust_core::executer(&p, &plan, true, &mut Journal::new());
    assert_eq!((r.liens_copies, r.securites_copiees), (2, 2));
    assert!(r.erreurs.is_empty());
    assert_eq!((r.copies, r.suppressions), (0, 0));
    // En réel, les bouchons refusent proprement : erreurs, rien d'écrit.
    let r = syncrust_core::executer(&p, &plan, false, &mut Journal::new());
    assert_eq!(r.erreurs.len(), 4);
    assert_eq!((r.liens_copies, r.securites_copiees), (0, 0));
    assert!(fs::read_dir(&b.d).unwrap().next().is_none());
}

#[test]
fn groupe_de_liens_physiques_sans_reference_est_signale() {
    let b = banc();
    let p = b.profil(Mode::Sauvegarde);
    let plan = Plan {
        groupes_liens_physiques: vec![vec!["a".into(), "b".into()]],
        ..Plan::default()
    };
    let r = syncrust_core::executer(&p, &plan, false, &mut Journal::new());
    assert_eq!(r.liens_physiques_crees, 0);
    assert_eq!(r.avertissements.len(), 1);
}

#[cfg(unix)]
#[test]
fn liens_copies_donnent_des_actions_de_lien_sans_avertissement() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    std::os::unix::fs::symlink("a.txt", b.g.join("l1")).unwrap();
    std::os::unix::fs::symlink("a.txt", b.g.join("l2")).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    // Par défaut : liens ignorés, aucun avertissement (comportement v0.2).
    let (_, avert) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(avert.is_empty());
    p.liens.fichiers = syncrust_core::TraitementLien::CopierLien;
    let (plan, avert) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(avert.is_empty(), "{avert:?}");
    assert_eq!(
        plan.actions,
        vec![
            Action::CopierGaucheVersDroite("a.txt".into()),
            Action::CopierLienGaucheVersDroite("l1".into()),
            Action::CopierLienGaucheVersDroite("l2".into()),
        ]
    );
}

#[test]
fn rapport_serialise_les_nouveaux_compteurs() {
    let r = syncrust_core::Rapport::default();
    let v = serde_json::to_value(&r).unwrap();
    for k in [
        "liens_copies",
        "liens_physiques_crees",
        "securites_copiees",
        "lus_depuis_instantane",
        "reessais",
    ] {
        assert_eq!(v[k], 0, "{k}");
    }
}

// ------------------------------------------------ champs inconnus du profil

#[test]
fn champ_inconnu_du_profil_signale_au_journal_et_au_plan() {
    let b = banc();
    let chemin = b.tmp.path().join("p.toml");
    fs::write(
        &chemin,
        format!(
            "nom = \"essai\"\ngauche = {:?}\ndroite = {:?}\nmode = \"sauvegarde\"\n\
             dossier_etat = {:?}\n[liens]\ntraitement = \"suivre\"\n",
            b.g.to_string_lossy(),
            b.d.to_string_lossy(),
            b.tmp.path().join("etat").to_string_lossy()
        ),
    )
    .unwrap();
    let p = Profil::charger(&chemin).unwrap();
    let attendu = "profil : champ inconnu ignoré : liens.traitement";

    let (_, avert) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(avert.iter().any(|a| a == attendu), "{avert:?}");

    let r = lancer_avec_options(&p, true, &b.journaux, &OptionsLancement::default()).unwrap();
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(journal.contains(attendu), "{journal}");
    // Journal seulement : pas d'effet sur le code de retour.
    assert_eq!(code_retour(&r), 0);
}

// ----------------------------------------- plan avec dossier source absent

#[test]
fn plan_refuse_un_dossier_de_gauche_absent_comme_l_execution() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.gauche = b.tmp.path().join("absent");
    let e = calculer_plan(&p, &OptionsLancement::default()).unwrap_err();
    assert!(
        e.to_string().contains("le dossier de gauche n'existe pas"),
        "{e}"
    );
}
