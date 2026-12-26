//! Lot F : source `notify` réelle (Linux ici, Windows en CI) et chargement
//! des profils de la veille.

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use syncrust_core::{CleProfil, CoteProfil, Profil, VerrouProfil};
use syncrust_planif::veille::fichiers::{cibles_fichiers, SourceFichiers};
use syncrust_planif::veille::pilote::{charger_fichiers, charger_profil, fichiers_des_motifs};
use syncrust_planif::{Evenement, SourceEvenements};

fn ecrire_profil(dossier: &Path, nom: &str, suite: &str) -> std::path::PathBuf {
    let g = dossier.join(format!("{nom}_g"));
    fs::create_dir_all(&g).unwrap();
    let p = dossier.join(format!("{nom}.toml"));
    fs::write(
        &p,
        format!(
            "nom = \"{nom}\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n{suite}",
            g.display(),
            dossier.join(format!("{nom}_d")).display()
        ),
    )
    .unwrap();
    p
}

#[test]
fn notify_signale_un_changement_et_ignore_les_temporaires() {
    let t = tempfile::tempdir().unwrap();
    let chemin = ecrire_profil(
        t.path(),
        "f",
        "[[declencheurs]]\ntype = \"fichiers\"\ncalme_s = 2\n",
    );
    let p = Profil::charger(&chemin).unwrap();
    let cle = VerrouProfil::cle(&p, Some(&chemin));
    let cibles = cibles_fichiers(&[(cle.clone(), &p, chemin.clone())], &[]);
    assert_eq!(cibles.len(), 1);
    assert_eq!(cibles[0].cote, CoteProfil::Gauche);
    let (envoi, reception) = mpsc::channel();
    let mut s = SourceFichiers::nouvelle(cibles);
    s.demarrer(envoi).unwrap();
    assert_eq!(s.surveilles(), 1);
    let g = t.path().join("f_g");
    // Temporaire de copie : ignoré.
    fs::write(g.join("a.txt.syncrust.tmp"), "x").unwrap();
    assert!(reception.recv_timeout(Duration::from_millis(500)).is_err());
    fs::write(g.join("a.txt"), "x").unwrap();
    let e = reception.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        e,
        Evenement::Fichier {
            profil: cle,
            cote: CoteProfil::Gauche
        }
    );
    s.arreter();
}

#[test]
fn motifs_chargement_et_refus_p8() {
    let t = tempfile::tempdir().unwrap();
    let profils = t.path().join("profils");
    fs::create_dir_all(&profils).unwrap();
    ecrire_profil(&profils, "a", "");
    ecrire_profil(&profils, "b", "");
    fs::write(profils.join("notes.txt"), "x").unwrap();
    fs::write(profils.join("casse.toml"), "nom = [").unwrap();
    // Coffre à mot de passe maître + secret cité : refusé (P8).
    ecrire_profil(
        &profils,
        "secret",
        "[secrets]\nprotection = \"mot_de_passe\"\n[reseau.gauche]\nidentifiant = \"partage\"\n",
    );
    let f = fichiers_des_motifs(
        t.path(),
        &[r"profils\*.toml".to_string(), "profils/a.toml".to_string()],
    );
    let noms: Vec<_> = f
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(noms, ["a.toml", "b.toml", "casse.toml", "secret.toml"]);
    let c = charger_fichiers(&f, &|p: &Path| charger_profil(p, None));
    assert_eq!(c.profils.len(), 2);
    assert_eq!(c.invalides.len(), 2);
    let secret = c
        .invalides
        .iter()
        .find(|i| i.chemin.ends_with("secret.toml"))
        .unwrap();
    assert!(
        secret.erreur.contains("mot de passe maître"),
        "{}",
        secret.erreur
    );
    assert_eq!(c.signature.len(), 4);
    assert_ne!(c.profils[0].cle, CleProfil::depuis_id("a"));
}

/// Cible du profil `nom` dans `dossier` (déclencheur « fichiers »), avec une
/// source sans vérification périodique : les tests la demandent.
fn source(dossier: &Path, nom: &str) -> SourceFichiers {
    let chemin = ecrire_profil(dossier, nom, "[[declencheurs]]\ntype = \"fichiers\"\n");
    let p = Profil::charger(&chemin).unwrap();
    let cle = VerrouProfil::cle(&p, Some(&chemin));
    SourceFichiers::avec_periode(
        cibles_fichiers(&[(cle, &p, chemin)], &[]),
        Duration::from_secs(3600),
    )
}

/// Prochain événement de surveillance (les changements sont passés).
fn surveillance(r: &mpsc::Receiver<Evenement>) -> Option<Evenement> {
    r.try_iter()
        .find(|e| !matches!(e, Evenement::Fichier { .. }))
}

fn attend_un_changement(r: &mpsc::Receiver<Evenement>) {
    let e = r.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(e, Evenement::Fichier { .. }), "{e:?}");
}

#[test]
fn donnees_de_syncrust_sous_le_dossier_surveille() {
    // B2 : SyncRust portable dans le dossier sauvegardé.
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let (outils, donnees) = (base.join("Outils"), base.join("Outils").join("data"));
    let profils = outils.join("profils");
    fs::create_dir_all(&profils).unwrap();
    let ecrire = |nom: &str, mode: &str| {
        let c = profils.join(format!("{nom}.toml"));
        fs::write(
            &c,
            format!(
                "nom = \"{nom}\"\ngauche = '{}'\ndroite = 'd'\nmode = \"{mode}\"\n\
                 [[declencheurs]]\ntype = \"fichiers\"\n",
                base.display()
            ),
        )
        .unwrap();
        (Profil::charger(&c).unwrap(), c)
    };
    let ((a, ca), (b, cb)) = (ecrire("a", "miroir"), ecrire("b", "synchro"));
    let cibles = cibles_fichiers(
        &[
            (CleProfil::depuis_id("a"), &a, ca.clone()),
            (CleProfil::depuis_id("b"), &b, cb),
        ],
        std::slice::from_ref(&donnees),
    );
    // Rien de tout cela n'existe encore au démarrage de la veille.
    let veille = donnees.join("veille");
    let ignores = [
        veille.join("etat.json"),
        veille.join("etat.json.tmp"),
        veille.join("journaux").join("veille_1.jsonl"),
        donnees.join("planif").join("historique").join("a.jsonl"),
        donnees.join("journaux").join("lancement_1.jsonl"),
        profils.join("journaux").join("b_1.jsonl"),
        profils.join("a.etat.json"),
        profils.join("b.etat.json"),
        profils.join("b.etat.json.tmp"),
    ];
    for c in &cibles {
        for i in &ignores {
            assert!(c.ignore(i), "{}", i.display());
        }
        // Les réglages et les autres fichiers se sauvegardent.
        assert!(!c.ignore(&donnees.join("syncrust.toml")));
        assert!(!c.ignore(&ca));
        assert!(!c.ignore(&base.join("x.json.tmp")));
    }
    // En vrai : la réécriture de l'état ne réveille rien.
    fs::create_dir_all(&veille).unwrap();
    let mut s = SourceFichiers::nouvelle(cibles);
    let (envoi, reception) = mpsc::channel();
    s.demarrer(envoi).unwrap();
    for _ in 0..3 {
        fs::write(veille.join("etat.json.tmp"), "{}").unwrap();
        fs::rename(veille.join("etat.json.tmp"), veille.join("etat.json")).unwrap();
    }
    assert!(reception.recv_timeout(Duration::from_millis(500)).is_err());
    fs::write(base.join("doc.txt"), "x").unwrap();
    attend_un_changement(&reception);
}

#[test]
fn dossier_absent_au_demarrage_surveille_des_son_arrivee() {
    let t = tempfile::tempdir().unwrap();
    let mut s = source(t.path(), "f");
    let g = t.path().join("f_g");
    fs::remove_dir(&g).unwrap();
    let (envoi, r) = mpsc::channel();
    s.demarrer(envoi).unwrap();
    assert_eq!((s.surveilles(), s.erreurs.len()), (0, 1));
    s.verifier_maintenant();
    assert_eq!(surveillance(&r), None, "absence signalée une seule fois");
    fs::create_dir(&g).unwrap();
    s.verifier_maintenant();
    assert!(matches!(
        surveillance(&r),
        Some(Evenement::SurveillanceRetablie {
            volume_inconnu: true,
            ..
        })
    ));
    // Volume jamais vu à cette place : surveillé, sans exécution (B1).
    assert_eq!(s.surveilles(), 1);
    s.verifier_maintenant();
    assert_eq!(surveillance(&r), None);
    fs::write(g.join("a.txt"), "x").unwrap();
    attend_un_changement(&r);
}

#[test]
fn dossier_qui_disparait_puis_revient() {
    let t = tempfile::tempdir().unwrap();
    let mut s = source(t.path(), "f");
    let (g, ailleurs) = (t.path().join("f_g"), t.path().join("ailleurs"));
    let (envoi, r) = mpsc::channel();
    s.demarrer(envoi).unwrap();
    assert_eq!(s.surveilles(), 1);
    fs::rename(&g, &ailleurs).unwrap();
    s.verifier_maintenant();
    assert!(matches!(
        surveillance(&r),
        Some(Evenement::SurveillancePerdue { .. })
    ));
    assert_eq!(s.surveilles(), 0);
    fs::rename(&ailleurs, &g).unwrap();
    s.verifier_maintenant();
    // Même volume qu'avant : une exécution suit.
    assert!(matches!(
        surveillance(&r),
        Some(Evenement::SurveillanceRetablie {
            volume_inconnu: false,
            ..
        })
    ));
    // Remplacé entre deux vérifications : l'ancienne surveillance ne voit que
    // l'ancien dossier.
    fs::rename(&g, &ailleurs).unwrap();
    fs::create_dir(&g).unwrap();
    s.verifier_maintenant();
    assert!(matches!(
        surveillance(&r),
        Some(Evenement::SurveillanceRetablie { .. })
    ));
    fs::write(g.join("a.txt"), "x").unwrap();
    attend_un_changement(&r);
    // Arrêtée : plus rien.
    s.arreter();
    // Un rappel de a.txt déjà en cours peut encore aboutir : attendre le silence.
    while r.recv_timeout(Duration::from_millis(300)).is_ok() {}
    fs::write(g.join("b.txt"), "x").unwrap();
    assert!(r.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn surveillance_retablie_sans_intervention() {
    // Fil de la source : vérification périodique et demandée.
    for periode in [50, 3_600_000] {
        let t = tempfile::tempdir().unwrap();
        let g = t.path().join("f_g");
        let chemin = ecrire_profil(t.path(), "f", "[[declencheurs]]\ntype = \"fichiers\"\n");
        fs::remove_dir(&g).unwrap();
        let p = Profil::charger(&chemin).unwrap();
        let cle = CleProfil::depuis_id("f");
        let mut s = SourceFichiers::avec_periode(
            cibles_fichiers(&[(cle, &p, chemin)], &[]),
            Duration::from_millis(periode),
        );
        let (envoi, r) = mpsc::channel();
        s.demarrer(envoi).unwrap();
        fs::create_dir(&g).unwrap();
        s.reverifier(None);
        let e = r.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(e, Evenement::SurveillanceRetablie { .. }), "{e:?}");
    }
}
