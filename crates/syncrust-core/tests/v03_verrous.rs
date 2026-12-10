//! Lot B v0.3 : fichiers verrouillés, lecture depuis un instantané, lecture de
//! sauvegarde. Le noyau est testé avec un faux instantané (un autre dossier) ;
//! les verrous réels (partage exclusif) ne sont testés que sous Windows.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_core::executer::executer_session;
use syncrust_core::verrous::{LecteurSource, OrigineLecture};
use syncrust_core::vss::Instantanes;
use syncrust_core::{
    code_retour, planifier, scanner, Attributs, Filtre, Journal, Mode, ModeVss, Profil, Session,
};

fn date(s: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(s)
}

fn poser(chemin: &Path, contenu: &str, d: u64) {
    fs::create_dir_all(chemin.parent().unwrap()).unwrap();
    fs::write(chemin, contenu).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(chemin)
        .unwrap()
        .set_modified(date(d))
        .unwrap();
}

/// `toujours` : le scan et la copie lisent l'instantané ; un fichier créé après
/// l'instantané n'est pas copié dans ce passage.
#[test]
fn toujours_ne_copie_pas_un_fichier_cree_apres_l_instantane() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("gauche");
    let d = t.path().join("droite");
    let snap = t.path().join("instantane");
    poser(&g.join("a.txt"), "a", 1_700_000_000);
    fs::create_dir_all(&d).unwrap();
    // L'« instantané » est pris ici : copie du contenu de la gauche.
    poser(&snap.join("a.txt"), "a", 1_700_000_000);
    // Fichier créé APRÈS l'instantané, et fichier modifié depuis.
    poser(&g.join("b.txt"), "b", 1_700_000_100);
    poser(&g.join("a.txt"), "a modifie", 1_700_000_200);

    let mut p = Profil::nouveau("t", &g, &d, Mode::Sauvegarde);
    p.dossier_etat = Some(t.path().join("etat"));
    p.verrous.vss = ModeVss::Toujours;
    let mut session = Session::locale(&p);
    session.instantanes = Instantanes::factice(vec![(g.clone(), snap.clone())]);
    session.racine_lecture_gauche = session.instantanes.racine_lecture(&p.gauche);
    assert_eq!(session.racine_lecture_gauche, snap);

    let filtre = Filtre::aucun();
    let attributs = Attributs::default();
    let sg = scanner(&session.racine_lecture_gauche, &filtre, &attributs).unwrap();
    let sd = scanner(&d, &filtre, &attributs).unwrap();
    let plan = planifier(&p, &sg, &sd, None);
    let mut j = Journal::new();
    let r = executer_session(&p, &plan, false, &mut j, &session);

    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(code_retour(&r), 0);
    assert_eq!(r.copies, 1);
    assert_eq!(r.lus_depuis_instantane, 1);
    assert!(!d.join("b.txt").exists(), "créé après l'instantané");
    assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "a");
    // La date posée est celle de l'instantané, pas celle du fichier vivant.
    assert_eq!(
        fs::metadata(d.join("a.txt")).unwrap().modified().unwrap(),
        date(1_700_000_000)
    );
}

/// Le contenu de la sauvegarde de la droite en synchro est lu dans l'instantané
/// aussi ; l'écriture, elle, reste sur les dossiers vivants.
#[test]
fn les_ecritures_ne_vont_jamais_dans_l_instantane() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("gauche");
    let d = t.path().join("droite");
    let snap = t.path().join("instantane");
    poser(&snap.join("x.txt"), "x", 1_700_000_000);
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    let mut p = Profil::nouveau("t", &g, &d, Mode::Sauvegarde);
    p.verrous.vss = ModeVss::Toujours;
    let mut session = Session::locale(&p);
    session.instantanes = Instantanes::factice(vec![(g.clone(), snap.clone())]);
    session.racine_lecture_gauche = snap.clone();
    let sg = scanner(&snap, &Filtre::aucun(), &Attributs::default()).unwrap();
    let plan = planifier(&p, &sg, &Default::default(), None);
    let r = executer_session(&p, &plan, false, &mut Journal::new(), &session);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(d.join("x.txt").exists());
    assert!(!snap.join("sous").exists());
    assert_eq!(
        fs::read_dir(&snap).unwrap().count(),
        1,
        "rien n'est écrit dans l'instantané"
    );
}

#[test]
fn lecteur_sans_instantane_copie_directement() {
    let t = tempfile::tempdir().unwrap();
    poser(&t.path().join("s.txt"), "abc", 1_650_000_000);
    let cfg = Default::default();
    let inst = Instantanes::aucun();
    let l = LecteurSource::nouveau(&cfg, &inst);
    let c = l
        .copier(&t.path().join("s.txt"), &t.path().join("d.txt"))
        .unwrap();
    assert_eq!(c.origine, OrigineLecture::Directe);
    assert_eq!(c.mtime, date(1_650_000_000));
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc::channel;
    use syncrust_core::privileges;
    use syncrust_core::profil::Verrous;

    /// Garde un fichier ouvert en partage exclusif pendant `duree`.
    fn verrouiller(chemin: &Path, duree: Duration) -> std::thread::JoinHandle<()> {
        let (pret_tx, pret_rx) = channel();
        let chemin: PathBuf = chemin.to_path_buf();
        let h = std::thread::spawn(move || {
            let f = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&chemin)
                .unwrap();
            pret_tx.send(()).unwrap();
            std::thread::sleep(duree);
            drop(f);
        });
        pret_rx.recv().unwrap();
        h
    }

    #[test]
    fn verrou_relache_pendant_les_reessais_sous_windows() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("s.txt");
        poser(&src, "contenu", 1_650_000_000);
        let h = verrouiller(&src, Duration::from_millis(1500));
        let cfg = Verrous {
            essais: 5,
            pause_s: 1,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let l = LecteurSource::nouveau(&cfg, &inst);
        let dst = t.path().join("d.txt");
        let c = l.copier(&src, &dst).unwrap();
        assert!(c.tentatives >= 2, "{}", c.tentatives);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "contenu");
        let m = l.vider_messages();
        assert!(m.iter().any(|x| x.texte.contains("nouvelle tentative 1/5")));
        h.join().unwrap();
    }

    #[test]
    fn verrou_maintenu_echoue_et_laisse_la_destination_intacte() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("s.txt");
        poser(&src, "nouveau", 1_650_000_000);
        let dst = t.path().join("d.txt");
        fs::write(&dst, "ancien").unwrap();
        let h = verrouiller(&src, Duration::from_secs(4));
        let cfg = Verrous {
            essais: 1,
            pause_s: 1,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let l = LecteurSource::nouveau(&cfg, &inst);
        let e = l.copier(&src, &dst).unwrap_err();
        assert!(e.to_string().contains("2 tentative"), "{e}");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "ancien");
        h.join().unwrap();
    }

    /// R-14 : après des réessais infructueux, le rapport les compte quand même.
    #[test]
    fn le_rapport_compte_les_reessais_d_une_copie_echouee_sous_windows() {
        let t = tempfile::tempdir().unwrap();
        let g = t.path().join("gauche");
        let d = t.path().join("droite");
        poser(&g.join("v.txt"), "nouveau", 1_650_000_000);
        fs::create_dir_all(&d).unwrap();
        let h = verrouiller(&g.join("v.txt"), Duration::from_secs(4));
        let mut p = Profil::nouveau("t", &g, &d, Mode::Sauvegarde);
        p.verrous.essais = 1;
        p.verrous.pause_s = 1;
        let session = Session::locale(&p);
        let sg = scanner(&g, &Filtre::aucun(), &Attributs::default()).unwrap();
        let plan = planifier(&p, &sg, &Default::default(), None);
        let r = executer_session(&p, &plan, false, &mut Journal::new(), &session);
        assert_eq!(r.erreurs.len(), 1, "{:?}", r.erreurs);
        assert_eq!(r.reessais, 1);
        h.join().unwrap();
    }

    /// Lecture de sauvegarde : un fichier interdit en lecture (ACE de refus) est
    /// copié quand le processus est élevé.
    #[test]
    fn lecture_de_sauvegarde_d_un_fichier_interdit() {
        if std::env::var_os("SYNCRUST_CI_ADMIN").is_none() && !privileges::est_eleve() {
            eprintln!("ignoré : non élevé");
            return;
        }
        assert!(
            privileges::est_eleve(),
            "SYNCRUST_CI_ADMIN exige l'élévation"
        );
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("interdit.txt");
        poser(&src, "secret de test", 1_650_000_000);
        let ok = std::process::Command::new("icacls")
            .arg(&src)
            .args(["/deny", "*S-1-1-0:(RD,REA,RA,RC)"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "icacls a échoué");
        assert!(
            fs::File::open(&src).is_err(),
            "le fichier doit être interdit en lecture pour que le test ait un sens"
        );
        let dst = t.path().join("copie.txt");
        let cfg = Verrous {
            lecture_sauvegarde: true,
            ..Verrous::default()
        };
        let inst = Instantanes::aucun();
        let l = LecteurSource::nouveau(&cfg, &inst);
        let c = l.copier(&src, &dst).unwrap();
        assert_eq!(c.origine, OrigineLecture::Sauvegarde);
        assert_eq!(c.mtime, date(1_650_000_000));
        assert_eq!(fs::read_to_string(&dst).unwrap(), "secret de test");
        // Sans l'option, l'accès refusé reste une erreur.
        let cfg2 = Verrous::default();
        let l2 = LecteurSource::nouveau(&cfg2, &inst);
        assert!(l2.copier(&src, &t.path().join("autre.txt")).is_err());
        // Nettoyage : rendre le dossier supprimable.
        let _ = std::process::Command::new("icacls")
            .arg(&src)
            .args(["/remove:d", "*S-1-1-0"])
            .output();
    }
}
