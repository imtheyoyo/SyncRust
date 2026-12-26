//! Lot F : moteur de la veille, horloge simulée et événements injectés
//! (`docs/PLAN_v0.5.md` §5.4, critères du lot F). Aucun sommeil réel.

use chrono::{DateTime, Duration, Local, TimeZone};
use std::path::PathBuf;
use std::sync::Arc;
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::{CleProfil, CoteProfil, Declenchement, Profil};
use syncrust_planif::veille::{
    Avis, Decision, Evenement, ExecutantMemoire, HorlogeSimulee, Pilote,
};
use syncrust_planif::{Horloge, MoteurVeille, ProfilInvalide, ProfilSurveille};

/// Lundi 14 décembre 2026 (pas de changement d'heure à proximité).
fn t(j: u32, h: u32, m: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, j, h, m, 0).unwrap()
}

fn profil(nom: &str, declencheurs: &str) -> ProfilSurveille {
    let texte = format!(
        "nom = \"{nom}\"\ngauche = 'g_{nom}'\ndroite = 'd_{nom}'\nmode = \"sauvegarde\"\n{declencheurs}"
    );
    ProfilSurveille {
        cle: CleProfil::depuis_id(nom),
        chemin: PathBuf::from(format!("{nom}.toml")),
        profil: Profil::depuis_texte(&texte).unwrap(),
    }
}

fn moteur(
    profils: Vec<ProfilSurveille>,
    file_attente: bool,
    debut: DateTime<Local>,
) -> (MoteurVeille, Arc<HorlogeSimulee>) {
    let h = Arc::new(HorlogeSimulee::nouvelle(debut));
    let config = ConfigVeille {
        file_attente,
        ..ConfigVeille::default()
    };
    (
        MoteurVeille::nouveau(&config, profils, h.clone()).unwrap(),
        h,
    )
}

fn lances(d: &[Decision]) -> Vec<(String, Declenchement)> {
    d.iter()
        .filter_map(|x| match x {
            Decision::Lancer(d) => Some((
                d.chemin.to_string_lossy().into_owned(),
                d.declencheur.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// Avance jusqu'à `fin` d'échéance en échéance ; chaque exécution lancée se
/// termine aussitôt (code 0). Renvoie (instant, fichier du profil, déclencheur).
fn derouler(
    m: &mut MoteurVeille,
    h: &HorlogeSimulee,
    fin: DateTime<Local>,
) -> Vec<(DateTime<Local>, String, Declenchement)> {
    let mut v = Vec::new();
    let mut a_traiter = m.traiter(Evenement::Tic);
    loop {
        while !a_traiter.is_empty() {
            let mut suite = Vec::new();
            for d in a_traiter {
                if let Decision::Lancer(d) = d {
                    v.push((
                        h.maintenant(),
                        d.chemin.to_string_lossy().into_owned(),
                        d.declencheur,
                    ));
                    suite.extend(m.traiter(Evenement::FinExecution {
                        profil: d.profil,
                        code: 0,
                        journal: None,
                    }));
                }
            }
            a_traiter = suite;
        }
        match m.prochaine_echeance() {
            Some(e) if e <= fin => {
                h.regler(e.max(h.maintenant()));
                a_traiter = m.traiter(Evenement::Tic);
            }
            _ => break,
        }
    }
    h.regler(fin);
    v
}

#[test]
fn periodique_dans_une_fenetre() {
    // R-20 : départ 07:30, fenêtre 08:00-10:00, toutes les 60 min.
    let p = profil(
        "v1",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\nfenetre = \"08:00-10:00\"\n",
    );
    let (mut m, h) = moteur(vec![p], true, t(14, 7, 30));
    assert_eq!(m.prochaine_echeance(), Some(t(14, 8, 0)));
    let v = derouler(&mut m, &h, t(14, 10, 30));
    let heures: Vec<_> = v.iter().map(|x| x.0).collect();
    assert_eq!(heures, vec![t(14, 8, 0), t(14, 9, 0)]);
    assert!(v.iter().all(|x| x.2 == Declenchement::Periodique));
    // Lendemain : de nouveau à l'ouverture.
    assert_eq!(m.prochaine_echeance(), Some(t(15, 8, 0)));
    let etat = m.etat();
    assert_eq!(etat.executions.len(), 2);
    assert_eq!(etat.executions[0].code, Some(0));
}

#[test]
fn periodique_fenetre_a_cheval_sur_minuit_et_jours() {
    let p = profil(
        "nuit",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 120\nfenetre = \"22:00-02:00\"\njours = [\"mar\"]\n",
    );
    // Lundi 12:00 : prochaine ouverture mardi 22:00.
    let (mut m, h) = moteur(vec![p], true, t(14, 12, 0));
    assert_eq!(m.prochaine_echeance(), Some(t(15, 22, 0)));
    let v = derouler(&mut m, &h, t(16, 12, 0));
    let heures: Vec<_> = v.iter().map(|x| x.0).collect();
    // Mardi 22:00, mercredi 00:00 (encore la fenêtre du mardi), puis 02:00
    // est hors fenêtre.
    assert_eq!(heures, vec![t(15, 22, 0), t(16, 0, 0)]);
    assert_eq!(m.prochaine_echeance(), Some(t(22, 22, 0)));
}

#[test]
fn periodique_au_demarrage_et_reprise_une_seule_fois() {
    let p = profil(
        "a",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\nau_demarrage = true\n",
    );
    let (mut m, h) = moteur(vec![p], true, t(14, 10, 0));
    let d = m.traiter(Evenement::Tic);
    assert_eq!(lances(&d).len(), 1, "au démarrage");
    m.traiter(Evenement::FinExecution {
        profil: CleProfil::depuis_id("a"),
        code: 0,
        journal: None,
    });
    assert_eq!(m.prochaine_echeance(), Some(t(14, 11, 0)));
    // L'ordinateur dort 5 h : une seule exécution de rattrapage.
    h.regler(t(14, 15, 0));
    let d = m.traiter(Evenement::Reprise);
    assert_eq!(lances(&d).len(), 1);
    m.traiter(Evenement::FinExecution {
        profil: CleProfil::depuis_id("a"),
        code: 0,
        journal: None,
    });
    assert!(lances(&m.traiter(Evenement::Tic)).is_empty());
    assert_eq!(m.prochaine_echeance(), Some(t(14, 16, 0)));
}

#[test]
fn periodique_attend_l_inactivite() {
    let p = profil(
        "i",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\ninactivite_min = 10\n",
    );
    let (mut m, h) = moteur(vec![p], true, t(14, 10, 0));
    h.regler(t(14, 11, 0));
    assert!(lances(&m.traiter(Evenement::Tic)).is_empty());
    // En attente d'inactivité : plus d'échéance horaire.
    assert_eq!(m.prochaine_echeance(), None);
    assert!(lances(&m.traiter(Evenement::Inactivite { secondes: 300 })).is_empty());
    let d = m.traiter(Evenement::Inactivite { secondes: 600 });
    assert_eq!(
        lances(&d),
        vec![("i.toml".into(), Declenchement::Periodique)]
    );
    assert_eq!(m.prochaine_echeance(), Some(t(14, 12, 0)));
}

#[test]
fn fichiers_rafale_et_delai_de_calme() {
    let p = profil(
        "f",
        "[[declencheurs]]\ntype = \"fichiers\"\ncotes = \"gauche\"\ncalme_s = 30\n",
    );
    let cle = CleProfil::depuis_id("f");
    let (mut m, h) = moteur(vec![p], true, t(14, 10, 0));
    let fichier = |c| Evenement::Fichier {
        profil: cle.clone(),
        cote: c,
    };
    // Côté non surveillé : rien.
    m.traiter(fichier(CoteProfil::Droite));
    assert_eq!(m.prochaine_echeance(), None);
    // Rafale de 50 événements, un toutes les 100 ms.
    for _ in 0..50 {
        assert!(m.traiter(fichier(CoteProfil::Gauche)).is_empty());
        h.avancer(Duration::milliseconds(100));
    }
    let dernier = h.maintenant() - Duration::milliseconds(100);
    assert_eq!(
        m.prochaine_echeance(),
        Some(dernier + Duration::seconds(30))
    );
    h.regler(dernier + Duration::seconds(29));
    assert!(lances(&m.traiter(Evenement::Tic)).is_empty());
    h.regler(dernier + Duration::seconds(30));
    let d = m.traiter(Evenement::Tic);
    assert_eq!(
        lances(&d),
        vec![(
            "f.toml".into(),
            Declenchement::Fichiers {
                cote: "gauche".into()
            }
        )]
    );
    // Pendant l'exécution, ses propres écritures sont ignorées…
    m.traiter(fichier(CoteProfil::Gauche));
    assert_eq!(m.prochaine_echeance(), None);
    m.traiter(Evenement::FinExecution {
        profil: cle.clone(),
        code: 0,
        journal: None,
    });
    // … et encore 2 s après.
    h.avancer(Duration::seconds(1));
    m.traiter(fichier(CoteProfil::Gauche));
    assert_eq!(m.prochaine_echeance(), None);
    h.avancer(Duration::seconds(2));
    m.traiter(fichier(CoteProfil::Gauche));
    assert_eq!(
        m.prochaine_echeance(),
        Some(h.maintenant() + Duration::seconds(30))
    );
}

#[test]
fn peripherique_filtres_non_pret_et_doublon() {
    // R-22.
    let p = profil(
        "v3",
        "[[declencheurs]]\ntype = \"peripherique\"\netiquette = \"sauv*\"\nnumero_serie = \"1A2B-*\"\n",
    );
    let (mut m, h) = moteur(vec![p], true, t(14, 10, 0));
    let vol = |e: &str, n: &str, pret: bool| Evenement::Volume {
        lettre: 'F',
        etiquette: e.into(),
        numero_serie: n.into(),
        pret,
    };
    assert!(m.traiter(vol("AUTRE", "1A2B-0000", true)).is_empty());
    assert!(m.traiter(vol("", "", false)).is_empty());
    assert!(m.traiter(vol("SAUVEGARDE", "1A2B-3C4D", true)).is_empty());
    // Délai par défaut de 5 s.
    assert_eq!(
        m.prochaine_echeance(),
        Some(t(14, 10, 0) + Duration::seconds(5))
    );
    let d = m.traiter(vol("SAUVEGARDE", "1A2B-3C4D", true));
    assert!(
        matches!(&d[..], [Decision::Ignorer { raison, .. }] if raison.contains("déjà signalé"))
    );
    let v = derouler(&mut m, &h, t(14, 10, 1));
    assert_eq!(
        v.iter().map(|x| x.2.clone()).collect::<Vec<_>>(),
        vec![Declenchement::Peripherique {
            lettre: "F:".into()
        }]
    );
    // Après 60 s, le même volume compte de nouveau.
    h.regler(t(14, 10, 2));
    m.traiter(vol("SAUVEGARDE", "1A2B-3C4D", true));
    assert!(m.prochaine_echeance().is_some());
}

#[test]
fn raccourcis_et_doublon_entre_profils() {
    let a = profil(
        "a",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+F11\"\n",
    );
    let b = profil(
        "b",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"alt+ctrl+f11\"\n",
    );
    let c = profil(
        "c",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Win+F12\"\n",
    );
    let (mut m, _h) = moteur(vec![a, b, c], false, t(14, 10, 0));
    let etat = m.etat();
    assert!(etat.profils[0].actif && etat.profils[2].actif);
    assert!(!etat.profils[1].actif);
    assert!(etat.profils[1]
        .erreur
        .as_deref()
        .unwrap()
        .contains("déjà utilisé par le profil a"));
    assert_eq!(m.raccourcis().len(), 2);
    let id = m.id_raccourci("CTRL+ALT+F11").unwrap();
    let d = m.traiter(Evenement::Raccourci { id });
    assert_eq!(
        lances(&d),
        vec![(
            "a.toml".into(),
            Declenchement::Raccourci {
                touches: "Ctrl+Alt+F11".into()
            }
        )]
    );
    // Raccourci refusé par Windows : déclencheur inactif.
    let id_c = m.id_raccourci("Win+F12").unwrap();
    m.traiter(Evenement::RaccourciRefuse {
        id: id_c,
        erreur: "déjà pris".into(),
    });
    assert!(m.traiter(Evenement::Raccourci { id: id_c }).is_empty());
    assert_eq!(m.raccourcis().len(), 1);
    // Raccourci sans modificateur : profil refusé au chargement.
    let s = profil(
        "s",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"S\"\n",
    );
    let (m, _) = moteur(vec![s], false, t(14, 10, 0));
    assert!(!m.etat().profils[0].actif);
}

#[test]
fn programme_demarrage_et_arret_de_la_derniere_instance() {
    let arret = profil(
        "arret",
        "[[declencheurs]]\ntype = \"programme\"\nevenement = \"arret\"\nnom = \"note*.exe\"\n",
    );
    let dem = profil(
        "dem",
        "[[declencheurs]]\ntype = \"programme\"\nevenement = \"demarrage\"\nnom = \"notepad\"\ndelai_s = 2\n",
    );
    let (mut m, h) = moteur(vec![arret, dem], false, t(14, 10, 0));
    let p = |nom: &str, pid, demarre| Evenement::Processus {
        nom: nom.into(),
        pid,
        demarre,
    };
    // Instance déjà présente au démarrage : connue, sans lancement.
    m.traiter(Evenement::ProcessusPresents {
        processus: vec![("Notepad.exe".into(), 1), ("autre.exe".into(), 9)],
    });
    assert_eq!(m.prochaine_echeance(), None);
    m.traiter(p("notepad.exe", 2, true));
    // `dem` attend 2 s ; `arret` ne fait rien au démarrage.
    assert_eq!(
        m.prochaine_echeance(),
        Some(t(14, 10, 0) + Duration::seconds(2))
    );
    let v = derouler(&mut m, &h, t(14, 10, 0) + Duration::seconds(3));
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].1, "dem.toml");
    // Arrêt d'une instance sur deux : rien ; de la dernière : lancement après 5 s.
    m.traiter(p("notepad.exe", 1, false));
    assert_eq!(m.prochaine_echeance(), None);
    m.traiter(p("autre.exe", 9, false));
    m.traiter(p("notepad.exe", 2, false));
    let fin = h.maintenant() + Duration::seconds(5);
    assert_eq!(m.prochaine_echeance(), Some(fin));
    let v = derouler(&mut m, &h, fin);
    assert_eq!(
        v.iter()
            .map(|x| (x.1.clone(), x.2.clone()))
            .collect::<Vec<_>>(),
        vec![(
            "arret.toml".into(),
            Declenchement::Programme {
                nom: "notepad.exe".into(),
                evenement: "arret".into()
            }
        )]
    );
}

fn deux_raccourcis(file_attente: bool) -> (MoteurVeille, u32, u32) {
    let a = profil(
        "a",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+A\"\n",
    );
    let b = profil(
        "b",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+B\"\n",
    );
    let (m, _) = moteur(vec![a, b], file_attente, t(14, 10, 0));
    let ia = m.id_raccourci("Ctrl+Alt+A").unwrap();
    let ib = m.id_raccourci("Ctrl+Alt+B").unwrap();
    (m, ia, ib)
}

fn fin(m: &mut MoteurVeille, nom: &str) -> Vec<Decision> {
    m.traiter(Evenement::FinExecution {
        profil: CleProfil::depuis_id(nom),
        code: 0,
        journal: Some(format!("{nom}.jsonl")),
    })
}

#[test]
fn file_d_attente_sequentielle_et_coalescence() {
    let (mut m, ia, ib) = deux_raccourcis(true);
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ia })[..],
        [Decision::Lancer(_)]
    ));
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ib })[..],
        [Decision::MettreEnFile(_)]
    ));
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ib })[..],
        [Decision::Ignorer { .. }]
    ));
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ib })[..],
        [Decision::Ignorer { .. }]
    ));
    // `a` en cours redemandé : une demande en file, une seule.
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ia })[..],
        [Decision::MettreEnFile(_)]
    ));
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ia })[..],
        [Decision::Ignorer { .. }]
    ));
    let e = m.etat();
    assert_eq!(e.file, vec!["b".to_string(), "a".to_string()]);
    assert!(e.profils[0].en_cours && e.profils[1].en_file);
    assert_eq!(
        lances(&fin(&mut m, "a")),
        vec![(
            "b.toml".into(),
            Declenchement::Raccourci {
                touches: "Ctrl+Alt+B".into()
            }
        )]
    );
    assert_eq!(lances(&fin(&mut m, "b")).len(), 1);
    assert!(fin(&mut m, "a").is_empty());
    let e = m.etat();
    assert_eq!(e.executions.len(), 3);
    assert_eq!(e.executions[0].journal.as_deref(), Some("a.jsonl"));
    assert!(e.file.is_empty());
}

#[test]
fn sans_file_d_attente_parallele_entre_profils() {
    let (mut m, ia, ib) = deux_raccourcis(false);
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ia })[..],
        [Decision::Lancer(_)]
    ));
    assert!(matches!(
        &m.traiter(Evenement::Raccourci { id: ib })[..],
        [Decision::Lancer(_)]
    ));
    match &m.traiter(Evenement::Raccourci { id: ia })[..] {
        [Decision::Ignorer { raison, .. }] => assert!(raison.contains("déjà en cours"), "{raison}"),
        autre => panic!("{autre:?}"),
    }
    assert_eq!(m.en_cours(), 2);
    assert!(fin(&mut m, "a").is_empty());
    assert_eq!(m.en_cours(), 1);
}

#[test]
fn rechargement_et_profil_invalide() {
    let a = profil(
        "a",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 30\n",
    );
    let b = profil(
        "b",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+B\"\n",
    );
    let (mut m, h) = moteur(vec![a.clone(), b.clone()], true, t(14, 10, 0));
    assert_eq!(m.prochaine_echeance(), Some(t(14, 10, 30)));
    h.regler(t(14, 10, 10));
    // Profil inchangé : échéance conservée ; b devient invalide.
    let msgs = m.recharger(
        vec![a.clone()],
        vec![ProfilInvalide {
            chemin: PathBuf::from("b.toml"),
            erreur: "TOML illisible".into(),
        }],
    );
    assert!(
        msgs.iter()
            .any(|l| l.contains("b désactivé : TOML illisible")),
        "{msgs:?}"
    );
    assert_eq!(m.prochaine_echeance(), Some(t(14, 10, 30)));
    let e = m.etat();
    assert!(e.profils[0].actif && !e.profils[1].actif);
    assert!(m.raccourcis().is_empty());
    // Profil modifié : rechargé, nouvelle échéance ; b restauré.
    let a2 = profil(
        "a",
        "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 5\n",
    );
    let msgs = m.recharger(vec![a2, b], Vec::new());
    assert!(msgs.iter().any(|l| l.contains("a modifié")), "{msgs:?}");
    assert!(msgs.iter().any(|l| l.contains("b chargé")), "{msgs:?}");
    assert_eq!(m.prochaine_echeance(), Some(t(14, 10, 15)));
    assert!(m.etat().profils.iter().all(|p| p.actif));
    assert_eq!(m.raccourcis().len(), 1);
    // Profil retiré.
    let msgs = m.recharger(vec![a], Vec::new());
    assert!(msgs.iter().any(|l| l.contains("b retiré")), "{msgs:?}");
}

#[test]
fn pilote_refuse_un_profil_occupe_hors_veille() {
    let a = profil(
        "a",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+A\"\n",
    );
    let b = profil(
        "b",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+B\"\n",
    );
    let (m, _h) = moteur(vec![a, b], true, t(14, 10, 0));
    let ia = m.id_raccourci("Ctrl+Alt+A").unwrap();
    let ib = m.id_raccourci("Ctrl+Alt+B").unwrap();
    let x = Arc::new(ExecutantMemoire::nouveau());
    x.definir_occupe(&CleProfil::depuis_id("a"), true);
    let mut p = Pilote::nouveau(m, x.clone(), None);
    p.traiter(Evenement::Raccourci { id: ia });
    assert!(x.demandes().is_empty());
    assert!(p.lignes().iter().any(|l| l.contains("déjà en cours")));
    let e = p.moteur().etat();
    assert!(!e.profils[0].en_cours);
    assert!(e.executions[0].refus.is_some());
    // La file n'est pas bloquée.
    p.traiter(Evenement::Raccourci { id: ib });
    assert_eq!(x.demandes().len(), 1);
    assert_eq!(x.demandes()[0].chemin, PathBuf::from("b.toml"));
}

#[test]
fn profil_interactif_transmis() {
    let a = profil(
        "a",
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+A\"\ninteractif = true\n",
    );
    let (m, _h) = moteur(vec![a], true, t(14, 10, 0));
    let id = m.id_raccourci("Ctrl+Alt+A").unwrap();
    let x = Arc::new(ExecutantMemoire::nouveau());
    let mut p = Pilote::nouveau(m, x.clone(), None);
    let annonces = Arc::new(std::sync::Mutex::new(Vec::new()));
    let a2 = annonces.clone();
    p.definir_annonce(Box::new(move |a| {
        a2.lock().unwrap().push(a.clone());
        Err("toast non affiché".into())
    }));
    p.traiter(Evenement::Raccourci { id });
    assert!(x.demandes()[0].interactif);
    assert_eq!(
        *annonces.lock().unwrap(),
        vec![Avis::Debut {
            profil: "a".into(),
            declencheur: "raccourci=Ctrl+Alt+A".into()
        }]
    );
    // Échec d'affichage : noté, jamais bloquant.
    assert!(p
        .lignes()
        .iter()
        .any(|l| l == "avis de début de a : toast non affiché"));
    // Raccourci refusé par Windows : erreur au journal et avis.
    p.traiter(Evenement::RaccourciRefuse {
        id,
        erreur: "déjà utilisé par un autre programme".into(),
    });
    assert!(p
        .lignes()
        .iter()
        .any(|l| l.starts_with("ERREUR : a : raccourci") && l.contains("inactif")));
    assert!(matches!(
        annonces.lock().unwrap().last(),
        Some(Avis::RaccourciInactif { .. })
    ));
}
