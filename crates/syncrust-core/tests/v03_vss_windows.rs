//! Lot B v0.3 : instantanés VSS réels (Windows, processus élevé).
//!
//! Tests `#[ignore]`, lancés par la CI avec
//! `cargo test -p syncrust-core --test v03_vss_windows -- --include-ignored`
//! et `SYNCRUST_CI_ADMIN=1`. Chacun vérifie qu'AUCUN instantané ne reste une fois
//! l'exécution terminée (compte `Win32_ShadowCopy` avant et après).
#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use syncrust_core::vss::Instantanes;
use syncrust_core::{
    lancer_avec_options, privileges, Journal, Mode, ModeVss, OptionsLancement, Profil,
};

/// Vrai si le test peut s'exécuter ; sinon explique pourquoi il passe sans rien
/// vérifier (règle des tests réservés à l'administrateur).
fn eleve() -> bool {
    if std::env::var_os("SYNCRUST_CI_ADMIN").is_none() && !privileges::est_eleve() {
        eprintln!("ignoré : non élevé");
        return false;
    }
    assert!(
        privileges::est_eleve(),
        "SYNCRUST_CI_ADMIN exige l'élévation"
    );
    true
}

/// Nombre d'instantanés du système.
fn nombre_instantanes() -> usize {
    let sortie = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-CimInstance Win32_ShadowCopy | Measure-Object).Count",
        ])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&sortie.stdout)
        .trim()
        .parse()
        .unwrap_or_else(|_| {
            panic!(
                "compte illisible : {} {}",
                String::from_utf8_lossy(&sortie.stdout),
                String::from_utf8_lossy(&sortie.stderr)
            )
        })
}

/// Attend (au plus 20 s) que le compte revienne à `avant` : Windows supprime les
/// instantanés non persistants peu après la libération des interfaces.
fn attendre_retour(avant: usize) -> usize {
    let debut = Instant::now();
    loop {
        let n = nombre_instantanes();
        if n <= avant || debut.elapsed() > Duration::from_secs(20) {
            return n;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn poser(chemin: &Path, contenu: &str, secondes: u64) -> SystemTime {
    fs::create_dir_all(chemin.parent().unwrap()).unwrap();
    fs::write(chemin, contenu).unwrap();
    let d = UNIX_EPOCH + Duration::from_secs(secondes);
    fs::OpenOptions::new()
        .write(true)
        .open(chemin)
        .unwrap()
        .set_modified(d)
        .unwrap();
    d
}

fn options() -> OptionsLancement {
    OptionsLancement {
        autoriser_vss: true,
        ..OptionsLancement::default()
    }
}

/// Dossier de travail sur le disque système (NTFS, pris en charge par VSS).
fn dossier_de_travail() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("syncrust_vss_")
        .tempdir()
        .unwrap()
}

#[test]
#[ignore = "exige un processus élevé et le service VSS (SYNCRUST_CI_ADMIN=1)"]
fn si_verrouille_copie_depuis_l_instantane_puis_le_libere() {
    if !eleve() {
        return;
    }
    let avant = nombre_instantanes();
    let t = dossier_de_travail();
    let g = t.path().join("g");
    let d = t.path().join("d");
    let date_verrouille = poser(
        &g.join("verrouille.txt"),
        "contenu verrouille",
        1_650_000_000,
    );
    poser(&g.join("libre.txt"), "libre", 1_650_000_001);
    fs::create_dir_all(&d).unwrap();
    // Partage exclusif : aucune lecture ordinaire ne réussit pendant l'exécution.
    let (pret_tx, pret_rx) = channel();
    let (fin_tx, fin_rx) = channel::<()>();
    let chemin = g.join("verrouille.txt");
    let verrou = std::thread::spawn(move || {
        let f = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&chemin)
            .unwrap();
        pret_tx.send(()).unwrap();
        let _ = fin_rx.recv();
        drop(f);
    });
    pret_rx.recv().unwrap();

    let mut p = Profil::nouveau("vss", &g, &d, Mode::Sauvegarde);
    p.verrous.vss = ModeVss::SiVerrouille;
    let journaux = t.path().join("journaux");
    let r = lancer_avec_options(&p, false, &journaux, &options()).unwrap();
    let _ = fin_tx.send(());
    verrou.join().unwrap();

    assert!(
        r.erreurs.is_empty(),
        "{:?} {:?}",
        r.erreurs,
        r.avertissements
    );
    assert_eq!(r.copies, 2);
    assert_eq!(r.lus_depuis_instantane, 1, "{:?}", r.avertissements);
    assert_eq!(
        fs::read_to_string(d.join("verrouille.txt")).unwrap(),
        "contenu verrouille"
    );
    assert_eq!(
        fs::metadata(d.join("verrouille.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        date_verrouille,
        "date de destination = date dans l'instantané"
    );
    assert_eq!(fs::read_to_string(d.join("libre.txt")).unwrap(), "libre");
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().expect("journal")).unwrap();
    assert!(journal.contains("Instantané VSS créé"), "{journal}");
    assert!(attendre_retour(avant) <= avant, "un instantané est resté");
}

#[test]
#[ignore = "exige un processus élevé et le service VSS (SYNCRUST_CI_ADMIN=1)"]
fn toujours_lit_l_instantane_et_ignore_ce_qui_est_cree_apres() {
    if !eleve() {
        return;
    }
    let avant = nombre_instantanes();
    let t = dossier_de_travail();
    let g = t.path().join("g");
    let d = t.path().join("d");
    poser(&g.join("avant.txt"), "avant", 1_650_000_000);
    fs::create_dir_all(&d).unwrap();
    let mut p = Profil::nouveau("vss", &g, &d, Mode::Sauvegarde);
    p.verrous.vss = ModeVss::Toujours;

    let mut j = Journal::new();
    let inst = Instantanes::preparer(&p, false, &options(), &mut j);
    assert_eq!(inst.nombre(), 1, "{}", j.contenu());
    assert!(
        nombre_instantanes() > avant,
        "l'instantané existe pendant l'exécution"
    );
    // Créé APRÈS l'instantané.
    poser(&g.join("apres.txt"), "apres", 1_650_000_100);
    let racine = inst.racine_lecture(&g);
    assert_ne!(racine, g, "la lecture est redirigée vers l'instantané");
    assert!(racine.join("avant.txt").exists());
    assert!(
        !racine.join("apres.txt").exists(),
        "un fichier créé après l'instantané n'y figure pas"
    );
    assert_eq!(
        fs::read_to_string(racine.join("avant.txt")).unwrap(),
        "avant"
    );
    // Libération (avant le programme « après » dans le moteur).
    drop(inst);
    assert!(attendre_retour(avant) <= avant, "un instantané est resté");
}

#[test]
#[ignore = "exige un processus élevé et le service VSS (SYNCRUST_CI_ADMIN=1)"]
fn simulation_et_plan_ne_creent_aucun_instantane() {
    if !eleve() {
        return;
    }
    let avant = nombre_instantanes();
    let t = dossier_de_travail();
    let g = t.path().join("g");
    let d = t.path().join("d");
    poser(&g.join("a.txt"), "a", 1_650_000_000);
    fs::create_dir_all(&d).unwrap();
    let mut p = Profil::nouveau("vss", &g, &d, Mode::Sauvegarde);
    p.verrous.vss = ModeVss::Toujours;
    let mut j = Journal::new();
    let inst = Instantanes::preparer(&p, true, &options(), &mut j);
    assert_eq!(inst.nombre(), 0);
    let r = lancer_avec_options(&p, true, &t.path().join("journaux"), &options()).unwrap();
    assert_eq!(r.lus_depuis_instantane, 0);
    assert!(!d.join("a.txt").exists());
    assert_eq!(nombre_instantanes(), avant);
}

#[test]
#[ignore = "exige un processus élevé et le service VSS (SYNCRUST_CI_ADMIN=1)"]
fn volume_reseau_ou_inconnu_continue_sans_vss() {
    if !eleve() {
        return;
    }
    let avant = nombre_instantanes();
    let mut p = Profil::nouveau(
        "vss",
        "\\\\hote-inexistant\\partage",
        "C:\\x",
        Mode::Sauvegarde,
    );
    p.verrous.vss = ModeVss::Toujours;
    let mut j = Journal::new();
    let inst = Instantanes::preparer(&p, false, &options(), &mut j);
    assert_eq!(inst.nombre(), 0);
    assert!(j.contenu().contains("réseau"), "{}", j.contenu());
    assert_eq!(nombre_instantanes(), avant);
}
