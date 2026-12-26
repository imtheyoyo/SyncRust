//! Non-régression du moteur de la veille (relecture indépendante de la v0.5) :
//! aucune modification ni demande perdue. Horloge simulée, aucun sommeil.

use chrono::{DateTime, Duration, Local, TimeZone};
use std::path::PathBuf;
use std::sync::Arc;
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::{CleProfil, CoteProfil, Declenchement, Profil};
use syncrust_planif::veille::{Decision, Evenement, ExecutantMemoire, HorlogeSimulee, Pilote};
use syncrust_planif::{Horloge, MoteurVeille, ProfilInvalide, ProfilSurveille};

const FICHIERS: &str =
    "[[declencheurs]]\ntype = \"fichiers\"\ncotes = \"les_deux\"\ncalme_s = 30\n";
const RACCOURCI: &str = "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+F9\"\n";

fn t0() -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap()
}

fn s(n: i64) -> Duration {
    Duration::seconds(n)
}

/// Profil de clé `id`, dans `fichier`, aux côtés donnés.
fn profil(
    id: &str,
    fichier: &str,
    mode: &str,
    cotes: (&str, &str),
    suite: &str,
) -> ProfilSurveille {
    let texte = format!(
        "nom = \"{}\"\ngauche = '{}'\ndroite = '{}'\nmode = \"{mode}\"\n{suite}",
        fichier.trim_end_matches(".toml"),
        cotes.0,
        cotes.1
    );
    ProfilSurveille {
        cle: CleProfil::depuis_id(id),
        chemin: PathBuf::from(fichier),
        profil: Profil::depuis_texte(&texte).unwrap(),
    }
}

fn simple(id: &str, mode: &str, suite: &str) -> ProfilSurveille {
    profil(id, &format!("{id}.toml"), mode, ("g", "d"), suite)
}

fn moteur(
    profils: Vec<ProfilSurveille>,
    file_attente: bool,
) -> (MoteurVeille, Arc<HorlogeSimulee>) {
    let h = Arc::new(HorlogeSimulee::nouvelle(t0()));
    let config = ConfigVeille {
        file_attente,
        ..ConfigVeille::default()
    };
    (
        MoteurVeille::nouveau(&config, profils, h.clone()).unwrap(),
        h,
    )
}

fn fichier(id: &str, cote: CoteProfil) -> Evenement {
    Evenement::Fichier {
        profil: CleProfil::depuis_id(id),
        cote,
    }
}

fn fin(id: &str) -> Evenement {
    Evenement::FinExecution {
        profil: CleProfil::depuis_id(id),
        code: 0,
        journal: None,
    }
}

fn lances(d: &[Decision]) -> Vec<String> {
    d.iter()
        .filter_map(|x| match x {
            Decision::Lancer(d) => Some(d.chemin.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Va à la prochaine échéance, qui doit lancer `n` exécution(s).
fn echeance(m: &mut MoteurVeille, h: &HorlogeSimulee) -> Vec<String> {
    let e = m.prochaine_echeance().expect("aucune échéance");
    h.regler(e.max(h.maintenant()));
    lances(&m.traiter(Evenement::Tic))
}

// --- B2 ---------------------------------------------------------------------

#[test]
fn fichier_ecrit_en_continu_ne_bloque_pas_la_sauvegarde() {
    let (mut m, h) = moteur(vec![simple("a", "sauvegarde", FICHIERS)], true);
    let mut lance = None;
    for _ in 0..3600 {
        m.traiter(fichier("a", CoteProfil::Gauche));
        if !lances(&m.traiter(Evenement::Tic)).is_empty() {
            lance = Some(h.maintenant() - t0());
            break;
        }
        h.avancer(s(1));
    }
    // 10 délais de calme.
    assert_eq!(lance, Some(s(300)));
}

// --- B3 ---------------------------------------------------------------------

#[test]
fn modification_a_gauche_pendant_une_sauvegarde_est_sauvegardee_ensuite() {
    for mode in ["sauvegarde", "miroir"] {
        let (mut m, h) = moteur(vec![simple("a", mode, FICHIERS)], true);
        m.traiter(fichier("a", CoteProfil::Gauche));
        assert_eq!(echeance(&mut m, &h), ["a.toml"]);
        // Pendant la copie : l'utilisateur modifie la gauche, SyncRust écrit à
        // droite.
        h.avancer(s(10));
        m.traiter(fichier("a", CoteProfil::Droite));
        m.traiter(fichier("a", CoteProfil::Gauche));
        assert_eq!(m.prochaine_echeance(), None, "{mode} : rien avant la fin");
        h.avancer(s(10));
        m.traiter(fin("a"));
        let e = m.prochaine_echeance();
        assert_eq!(e, Some(h.maintenant() + s(30)), "{mode}");
        assert_eq!(echeance(&mut m, &h), ["a.toml"]);
        // Droite seule pendant l'exécution et juste après : rien.
        m.traiter(fichier("a", CoteProfil::Droite));
        m.traiter(fin("a"));
        m.traiter(fichier("a", CoteProfil::Droite));
        assert_eq!(m.prochaine_echeance(), None, "{mode}");
        // Gauche dans les 2 s qui suivent la fin : prise en compte.
        h.avancer(s(1));
        m.traiter(fichier("a", CoteProfil::Gauche));
        assert!(m.prochaine_echeance().is_some(), "{mode}");
    }
}

#[test]
fn synchro_un_passage_de_controle_sans_rebouclage() {
    let (mut m, h) = moteur(vec![simple("a", "synchro", FICHIERS)], true);
    m.traiter(fichier("a", CoteProfil::Gauche));
    assert_eq!(echeance(&mut m, &h), ["a.toml"]);
    // Ses copies, ou une modification de l'utilisateur : indiscernables.
    m.traiter(fichier("a", CoteProfil::Droite));
    m.traiter(fin("a"));
    m.traiter(fichier("a", CoteProfil::Droite));
    assert_eq!(m.prochaine_echeance(), Some(h.maintenant() + s(30)));
    assert_eq!(echeance(&mut m, &h), ["a.toml"], "contrôle");
    // Le contrôle ne copie rien : aucun événement, plus rien de prévu.
    m.traiter(fin("a"));
    assert_eq!(m.prochaine_echeance(), None);
}

#[test]
fn controles_qui_changent_toujours_quelque_chose_sont_espaces() {
    let (mut m, h) = moteur(vec![simple("a", "synchro", FICHIERS)], true);
    m.traiter(fichier("a", CoteProfil::Gauche));
    let mut delais = Vec::new();
    for _ in 0..10 {
        assert_eq!(echeance(&mut m, &h), ["a.toml"]);
        m.traiter(fichier("a", CoteProfil::Droite));
        m.traiter(fin("a"));
        delais.push((m.prochaine_echeance().unwrap() - h.maintenant()).num_seconds());
    }
    assert_eq!(delais, [30, 60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
    // Une vraie modification (hors exécution) retrouve le délai normal.
    h.avancer(s(10));
    m.traiter(fichier("a", CoteProfil::Gauche));
    assert_eq!(m.prochaine_echeance(), Some(h.maintenant() + s(30)));
}

#[test]
fn lancement_refuse_est_reprogramme() {
    let (m, h) = moteur(vec![simple("a", "sauvegarde", FICHIERS)], true);
    let x = Arc::new(ExecutantMemoire::nouveau());
    let cle = CleProfil::depuis_id("a");
    x.definir_occupe(&cle, true);
    let mut p = Pilote::nouveau(m, x.clone(), None);
    p.traiter(fichier("a", CoteProfil::Gauche));
    h.avancer(s(30));
    p.traiter(Evenement::Tic);
    assert!(x.demandes().is_empty());
    // Nouveaux essais espacés : 1, 2, 4, 8 puis 15 min.
    let mut delais = Vec::new();
    for _ in 0..6 {
        let e = p.moteur().prochaine_echeance().expect("demande perdue");
        delais.push((e - h.maintenant()).num_seconds());
        h.regler(e);
        p.traiter(Evenement::Tic);
    }
    assert_eq!(delais, [60, 120, 240, 480, 900, 900]);
    assert_eq!(
        p.moteur().etat().executions.len(),
        1,
        "un seul refus affiché"
    );
    x.definir_occupe(&cle, false);
    h.avancer(s(900));
    p.traiter(Evenement::Tic);
    assert_eq!(x.demandes().len(), 1);
    p.traiter(fin("a"));
    assert_eq!(p.moteur().prochaine_echeance(), None);
}

#[test]
fn demande_pendant_l_execution_sans_file_refaite_apres() {
    let suite = format!(
        "{RACCOURCI}[[declencheurs]]\ntype = \"programme\"\nevenement = \"arret\"\nnom = \"x.exe\"\n"
    );
    let (mut m, h) = moteur(vec![simple("a", "sauvegarde", &suite)], false);
    let id = m.id_raccourci("Ctrl+Alt+F9").unwrap();
    assert_eq!(lances(&m.traiter(Evenement::Raccourci { id })), ["a.toml"]);
    m.traiter(Evenement::Processus {
        nom: "x.exe".into(),
        pid: 1,
        demarre: false,
    });
    h.avancer(s(5));
    let d = m.traiter(Evenement::Tic);
    assert!(
        matches!(&d[..], [Decision::Ignorer { raison, .. }] if raison.contains("à la fin")),
        "{d:?}"
    );
    assert_eq!(m.prochaine_echeance(), None, "pas de boucle active");
    h.avancer(s(60));
    m.traiter(fin("a"));
    let d = m.traiter(Evenement::Tic);
    assert!(
        matches!(&d[..], [Decision::Lancer(d)]
            if matches!(d.declencheur, Declenchement::Programme { .. })),
        "{d:?}"
    );
    m.traiter(fin("a"));
    assert_eq!(m.prochaine_echeance(), None);
}

#[test]
fn rechargement_garde_la_modification_en_attente() {
    let (mut m, h) = moteur(vec![simple("a", "sauvegarde", FICHIERS)], true);
    m.traiter(fichier("a", CoteProfil::Gauche));
    let e = m.prochaine_echeance();
    h.avancer(s(5));
    // Profil modifié et identifiant ajouté (autre clé), puis fichier renommé.
    let mut p = profil("b", "a.toml", "miroir", ("g", "d"), FICHIERS);
    m.recharger(vec![p.clone()], vec![]);
    assert_eq!(m.prochaine_echeance(), e);
    p.chemin = PathBuf::from("c.toml");
    m.recharger(vec![p.clone()], vec![]);
    assert_eq!(m.prochaine_echeance(), e);
    // TOML illisible (enregistrement en cours), puis de nouveau lisible.
    m.recharger(
        vec![],
        vec![ProfilInvalide {
            chemin: p.chemin.clone(),
            erreur: "TOML".into(),
        }],
    );
    assert_eq!(m.prochaine_echeance(), None);
    m.recharger(vec![p], vec![]);
    assert_eq!(echeance(&mut m, &h), ["c.toml"]);
}

// --- B4 ---------------------------------------------------------------------

#[test]
fn surveillance_retablie_declenche_une_execution() {
    let retablie = |volume_inconnu| Evenement::SurveillanceRetablie {
        profil: CleProfil::depuis_id("a"),
        cote: CoteProfil::Droite,
        volume_inconnu,
        message: "rétablie".into(),
    };
    let (mut m, h) = moteur(vec![simple("a", "miroir", FICHIERS)], true);
    // Autre disque à la même place : rien d'automatique.
    m.traiter(retablie(true));
    assert_eq!(m.prochaine_echeance(), None);
    m.traiter(retablie(false));
    assert_eq!(echeance(&mut m, &h), ["a.toml"]);
    // Pendant l'exécution, même du côté écrit : mémorisé.
    m.traiter(retablie(false));
    m.traiter(fin("a"));
    assert_eq!(echeance(&mut m, &h), ["a.toml"]);
}

// --- B5 ---------------------------------------------------------------------

#[test]
fn copie_d_un_profil_ne_prend_jamais_sa_place() {
    let original = profil("x", "p.toml", "miroir", ("g", "d"), RACCOURCI);
    let copie = profil("x", "p - Copie.toml", "miroir", ("g", "d"), RACCOURCI);
    let actifs = |m: &MoteurVeille| -> Vec<(String, bool)> {
        m.etat()
            .profils
            .iter()
            .map(|p| (p.chemin.clone(), p.actif))
            .collect()
    };
    let attendu = vec![
        ("p - Copie.toml".to_string(), false),
        ("p.toml".to_string(), true),
    ];
    // Dès le premier chargement.
    let (m, _) = moteur(vec![copie.clone(), original.clone()], true);
    assert_eq!(actifs(&m), attendu);
    // Copie faite pendant l'exécution de l'original : la fin est reconnue.
    let (mut m, _) = moteur(vec![original.clone()], true);
    let id = m.id_raccourci("Ctrl+Alt+F9").unwrap();
    m.traiter(Evenement::Raccourci { id });
    m.recharger(vec![copie.clone(), original.clone()], vec![]);
    assert_eq!(actifs(&m), attendu);
    assert_eq!(m.nom_profil(&original.cle).as_deref(), Some("p"));
    assert_eq!(m.en_cours(), 1);
    m.traiter(fin("x"));
    assert_eq!(m.en_cours(), 0, "file bloquée");
    // Même un nom plus court ne remplace pas le profil déjà surveillé, y
    // compris s'il est modifié en même temps, ni son raccourci.
    let court = profil("x", "a.toml", "miroir", ("g", "d"), RACCOURCI);
    let modifie = profil("x", "p.toml", "miroir", ("g", "d2"), RACCOURCI);
    m.recharger(vec![court.clone(), modifie.clone()], vec![]);
    assert_eq!(actifs(&m)[1], ("p.toml".into(), true));
    let mut autre_id = court;
    autre_id.cle = CleProfil::depuis_id("y");
    m.recharger(vec![autre_id, modifie], vec![]);
    assert_eq!(
        actifs(&m),
        [("a.toml".to_string(), false), ("p.toml".to_string(), true)]
    );
}

#[test]
fn profil_retire_puis_remis_pendant_son_execution() {
    let a = simple("a", "miroir", RACCOURCI);
    let (mut m, _) = moteur(vec![a.clone()], true);
    let id = m.id_raccourci("Ctrl+Alt+F9").unwrap();
    m.traiter(Evenement::Raccourci { id });
    m.recharger(vec![], vec![]);
    m.recharger(vec![a], vec![]);
    assert!(m.etat().profils[0].en_cours);
    m.traiter(fin("a"));
    assert_eq!(m.en_cours(), 0);
}

// --- I5 ---------------------------------------------------------------------

#[test]
fn bascule_de_la_file_d_attente_ne_fige_pas_la_veille() {
    let r =
        |k: &str| format!("[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+{k}\"\n");
    let (mut m, _) = moteur(
        vec![
            simple("a", "miroir", &r("F1")),
            simple("b", "miroir", &r("F2")),
        ],
        true,
    );
    let (ia, ib) = (
        m.id_raccourci("Ctrl+Alt+F1").unwrap(),
        m.id_raccourci("Ctrl+Alt+F2").unwrap(),
    );
    m.traiter(Evenement::Raccourci { id: ia });
    m.traiter(Evenement::Raccourci { id: ia });
    m.traiter(Evenement::Raccourci { id: ib });
    assert_eq!(m.etat().file, ["a", "b"]);
    // Sans file : b part tout de suite, a après sa propre fin.
    assert_eq!(lances(&m.definir_file_attente(false)), ["b.toml"]);
    assert!(m.etat().file.is_empty());
    m.traiter(fin("a"));
    assert_eq!(lances(&m.traiter(Evenement::Tic)), ["a.toml"]);
    // Retour à la file : elle avance.
    assert!(m.definir_file_attente(true).is_empty());
    m.traiter(fin("a"));
    m.traiter(Evenement::Raccourci { id: ia });
    assert_eq!(lances(&m.traiter(fin("b"))), ["a.toml"]);
}

// --- I6 ---------------------------------------------------------------------

#[test]
fn volume_arrive_sous_une_autre_lettre_que_le_profil() {
    let usb = "[[declencheurs]]\ntype = \"peripherique\"\netiquette = \"SAUV*\"\n";
    let vol = |lettre| Evenement::Volume {
        lettre,
        etiquette: "SAUVEGARDE".into(),
        numero_serie: "1A2B-3C4D".into(),
        pret: true,
    };
    let avec = |g: &str, d: &str| profil("a", "a.toml", "miroir", (g, d), usb);
    let (m, _) = moteur(vec![avec(r"C:\Photos", r"E:\Photos")], true);
    let x = Arc::new(ExecutantMemoire::nouveau());
    let mut p = Pilote::nouveau(m, x, None);
    let d = p.traiter(vol('F'));
    assert!(
        matches!(&d[..], [Decision::Refuser { raison, .. }]
            if raison.contains("F:") && raison.contains("C: et E:")),
        "{d:?}"
    );
    assert_eq!(p.moteur().prochaine_echeance(), None);
    assert!(p
        .lignes()
        .iter()
        .any(|l| l.starts_with("AVERTISSEMENT : a : volume arrivé en F:")));
    // Même lettre signalée deux fois : un seul refus. La bonne lettre donnée
    // aussitôt après n'est pas un doublon.
    assert!(matches!(
        &p.traiter(vol('F'))[..],
        [Decision::Ignorer { .. }]
    ));
    assert!(p.traiter(vol('E')).is_empty());
    assert!(p.moteur().prochaine_echeance().is_some());
    assert!(matches!(
        &p.traiter(vol('E'))[..],
        [Decision::Ignorer { .. }]
    ));
    // Bonne lettre ; aucun côté à lettre (partage, distant) : permis.
    for (g, d) in [
        (r"C:\Photos", r"f:\Photos"),
        (r"\\nas\photos", r"\\nas\sauv"),
    ] {
        let (mut m, _) = moteur(vec![avec(g, d)], true);
        m.traiter(vol('F'));
        assert!(m.prochaine_echeance().is_some(), "{g} {d}");
    }
    // Variables développées.
    let mut v = avec("%DISQUE%Photos", r"C:\Photos");
    v.profil.variables.insert("DISQUE".into(), r"G:\".into());
    let (mut m, _) = moteur(vec![v], true);
    assert!(matches!(
        &m.traiter(vol('F'))[..],
        [Decision::Refuser { .. }]
    ));
}

// --- Mineur 2 ---------------------------------------------------------------

#[test]
fn rechargement_garde_les_programmes_et_ne_rejoue_pas_au_demarrage() {
    let suite = |n: u32| {
        format!(
            "[[declencheurs]]\ntype = \"programme\"\nevenement = \"arret\"\nnom = \"x.exe\"\ndelai_s = 0\n\
             [[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = {n}\nau_demarrage = true\n"
        )
    };
    let (mut m, h) = moteur(vec![simple("a", "miroir", &suite(60))], true);
    assert_eq!(lances(&m.traiter(Evenement::Tic)), ["a.toml"]);
    m.traiter(fin("a"));
    m.traiter(Evenement::ProcessusPresents {
        processus: vec![("x.exe".into(), 1), ("x.exe".into(), 2)],
    });
    h.avancer(s(600));
    // Autre changement que le déclencheur : l'échéance périodique reste.
    let mut p = simple("a", "miroir", &suite(60));
    p.profil.tolerance_s = 5;
    m.recharger(vec![p], vec![]);
    assert_eq!(m.prochaine_echeance(), Some(t0() + s(3600)));
    // Période changée : elle part de maintenant, sans exécution immédiate.
    m.recharger(vec![simple("a", "miroir", &suite(30))], vec![]);
    assert_eq!(m.prochaine_echeance(), Some(t0() + s(2400)));
    let arret = |pid| Evenement::Processus {
        nom: "x.exe".into(),
        pid,
        demarre: false,
    };
    assert!(m.traiter(arret(1)).is_empty(), "une instance reste");
    assert_eq!(lances(&m.traiter(arret(2))), ["a.toml"]);
}
