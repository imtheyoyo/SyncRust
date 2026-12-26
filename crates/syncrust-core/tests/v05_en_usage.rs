//! Fichiers écrits par l'exécution elle-même (journaux, historique) rangés
//! dans un côté du profil : ni copiés, ni supprimés, ni en conflit ; les autres
//! fichiers du même dossier restent traités. Et première passe d'une exécution
//! à relancer en administrateur : aucune trace d'échec.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Elevation, Erreur, Mode, NotificateurMemoire,
    OptionsLancement, Profil, Rapport,
};

struct Banc {
    tmp: tempfile::TempDir,
    g: PathBuf,
    d: PathBuf,
}

fn ecrire(c: &Path, contenu: &str) {
    fs::create_dir_all(c.parent().unwrap()).unwrap();
    fs::write(c, contenu).unwrap();
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let (g, d) = (tmp.path().join("g"), tmp.path().join("d"));
    fs::create_dir_all(&d).unwrap();
    ecrire(&g.join("a.txt"), "a");
    Banc { tmp, g, d }
}

impl Banc {
    fn profil(&self, mode: Mode, journaux: &Path) -> Profil {
        let mut p = Profil::nouveau("p", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p.journal.dossier = journaux.to_string_lossy().into_owned();
        // Une exclusion par défaut masquerait le défaut.
        p.exclusions.clear();
        p
    }

    fn options(&self) -> OptionsLancement {
        OptionsLancement {
            dossier_donnees: Some(self.tmp.path().join("data")),
            ..OptionsLancement::default()
        }
    }

    fn lancer(&self, p: &Profil) -> Rapport {
        let defaut = self.tmp.path().join("journaux");
        let r = lancer_avec_options(p, false, &defaut, &self.options()).unwrap();
        // Jamais de journal cité qui n'existe pas.
        let j = r.journal.as_ref().expect("journal");
        assert!(j.is_file(), "{}", j.display());
        r
    }
}

fn noms(dossier: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dossier)
        .map(|l| {
            l.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn miroir_journaux_a_droite_le_journal_en_cours_survit() {
    let b = banc();
    let journaux = b.d.join("Journaux");
    let p = b.profil(Mode::Miroir, &journaux);
    // Journaux précédents, d'un autre profil aussi : conservés.
    ecrire(&journaux.join("p_20250101-000000.html"), "h");
    ecrire(&journaux.join("autre_20250101-000000_12.jsonl"), "j");
    let r = b.lancer(&p);
    assert_eq!((code_retour(&r), r.suppressions), (0, 0), "{r:?}");
    assert!(journaux.join("p_20250101-000000.html").exists());
    assert!(journaux.join("autre_20250101-000000_12.jsonl").exists());
    assert!(b.d.join("a.txt").exists());
    // Un fichier de l'utilisateur dans ce dossier suit la règle du miroir.
    ecrire(&journaux.join("notes_2025.log"), "utilisateur");
    let r = b.lancer(&p);
    assert_eq!((code_retour(&r), r.suppressions), (0, 1), "{r:?}");
    assert!(!journaux.join("notes_2025.log").exists());
    assert!(journaux.join("p_20250101-000000.html").exists());
}

#[test]
fn synchro_journaux_dans_un_cote_aucun_conflit() {
    for a_gauche in [true, false] {
        let b = banc();
        let (cote, autre) = if a_gauche { (&b.g, &b.d) } else { (&b.d, &b.g) };
        let journaux = cote.join("journaux");
        let p = b.profil(Mode::Synchro, &journaux);
        for _ in 0..3 {
            let r = b.lancer(&p);
            assert_eq!(code_retour(&r), 0, "{r:?}");
            assert!(r.conflits.is_empty() && r.suppressions == 0, "{r:?}");
        }
        assert!(!autre.join("journaux").exists(), "journaux recopiés");
        // Les autres fichiers du dossier restent synchronisés.
        ecrire(&journaux.join("notes.txt"), "n");
        ecrire(&journaux.join("sous/p_20250101-000000.log"), "s");
        let r = b.lancer(&p);
        assert_eq!((code_retour(&r), r.copies), (0, 2), "{r:?}");
        assert_eq!(noms(&autre.join("journaux")), ["notes.txt", "sous"]);
    }
}

#[test]
fn journaux_a_la_racine_d_un_cote_et_historique() {
    let b = banc();
    let mut p = b.profil(Mode::Synchro, &b.g);
    p.id = Some(format!("en-usage-{}", std::process::id()));
    let o = OptionsLancement {
        dossier_donnees: Some(b.g.join("data")),
        ..OptionsLancement::default()
    };
    for _ in 0..3 {
        let r = lancer_avec_options(&p, false, &b.tmp.path().join("j"), &o).unwrap();
        assert_eq!(code_retour(&r), 0, "{r:?}");
        assert!(r.conflits.is_empty(), "{r:?}");
    }
    assert!(noms(&b.g).iter().any(|n| n.ends_with(".jsonl")));
    // Ni journal, ni historique copiés ; les fichiers de l'utilisateur, si.
    assert_eq!(noms(&b.d), ["a.txt", "data"]);
    assert!(noms(&b.d.join("data/planif/historique")).is_empty());
    assert!(!noms(&b.g.join("data/planif/historique")).is_empty());
}

#[test]
fn le_plan_ecarte_les_memes_fichiers() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir, Path::new(""));
    // Journaux par défaut, à côté du profil rangé à droite.
    p.chemin_fichier = Some(b.d.join("p.toml"));
    ecrire(&b.g.join("p.toml"), "x");
    ecrire(&b.d.join("journaux/p_20250101-000000.jsonl"), "j");
    let (plan, avertissements) = calculer_plan(&p, &b.options()).unwrap();
    assert_eq!(plan.nb_suppressions(), 0, "{plan:?}");
    assert!(
        avertissements
            .iter()
            .any(|a| a.starts_with("1 fichier(s) écrit(s) par SyncRust")),
        "{avertissements:?}"
    );
}

#[cfg(unix)]
#[test]
fn journal_disparu_signale_et_jamais_cite() {
    let b = banc();
    let journaux = b.tmp.path().join("volatils");
    let mut p = b.profil(Mode::Miroir, &journaux);
    p.programme_avant = Some(syncrust_core::Programme {
        commande: "rm".into(),
        arguments: vec!["-rf".into(), journaux.to_string_lossy().into_owned()],
        attendre: true,
        ..Default::default()
    });
    let r = lancer_avec_options(&p, false, &b.tmp.path().join("j"), &b.options()).unwrap();
    assert_eq!(r.journal, None);
    assert_eq!(code_retour(&r), 1);
    assert!(r.avertissements[0].contains("disparu"), "{r:?}");
}

#[cfg(unix)]
#[test]
fn confinement_dossier_des_journaux_par_un_lien() {
    let b = banc();
    let racine = b.tmp.path().canonicalize().unwrap().join("racine");
    let dehors = b.tmp.path().join("dehors");
    fs::create_dir_all(&racine).unwrap();
    fs::create_dir_all(&dehors).unwrap();
    std::os::unix::fs::symlink(&dehors, racine.join("lien")).unwrap();
    let p = b.profil(Mode::Miroir, &racine.join("lien/sous"));
    let o = OptionsLancement {
        confinement: Some(racine.canonicalize().unwrap()),
        ..b.options()
    };
    // `journal.dossier` mène dehors : ignoré, le dossier par défaut sert.
    let r = lancer_avec_options(&p, false, &racine.join("journaux"), &o).unwrap();
    assert!(r.journal.unwrap().starts_with(racine.join("journaux")));
    assert!(noms(&dehors).is_empty(), "écriture hors du confinement");
    // Le dossier par défaut mène lui-même dehors : aucun journal écrit.
    let r = lancer_avec_options(&p, false, &racine.join("lien"), &o).unwrap();
    assert_eq!(r.journal, None);
    assert!(noms(&dehors).is_empty(), "écriture hors du confinement");
}

#[test]
fn elevation_requise_en_interactif_ni_historique_ni_notification() {
    if syncrust_core::elevation::verifier_etat(
        Elevation::Toujours,
        syncrust_core::privileges::est_eleve(),
    )
    .is_ok()
    {
        return; // Processus élevé (CI Windows) : rien à relancer.
    }
    let b = banc();
    let mut p = b.profil(Mode::Miroir, &b.tmp.path().join("j"));
    p.id = Some(format!("elevation-{}", std::process::id()));
    p.elevation = Elevation::Toujours;
    let historique = b.tmp.path().join("data/planif/historique");
    let lancer = |interactif: bool| {
        let n = Arc::new(NotificateurMemoire::default());
        let o = OptionsLancement {
            interactif,
            notificateur: Some(n.clone()),
            ..b.options()
        };
        let e = lancer_avec_options(&p, false, &b.tmp.path().join("j"), &o).unwrap_err();
        assert!(matches!(e, Erreur::ElevationRequise(_)), "{e}");
        n.appels().len()
    };
    assert_eq!(lancer(true), 0);
    assert!(noms(&historique).is_empty(), "historique écrit");
    // Non interactif (tâche, MCP) : c'est un échec, notifié et historisé.
    assert_eq!(lancer(false), 1);
    assert_eq!(noms(&historique).len(), 1);
}
