//! Lot A v0.4 : règles `date_approx` du plan (§4.4) et état de base calculé
//! depuis des cartes.

use std::collections::BTreeMap;
use std::fs;
use syncrust_core::distant::dates::TableDates;
use syncrust_core::distant::memoire::EmplacementMemoire;
use syncrust_core::distant::scan::parcourir_arborescence;
use syncrust_core::distant::CoteProfil;
use syncrust_core::etat::{enregistrer_apres_execution, enregistrer_depuis_cartes};
use syncrust_core::plan::{DateAdoptee, IdentiquePresume};
use syncrust_core::profil::{DecisionDeuxCotes, ResolutionConflit};
use syncrust_core::{
    planifier, planifier_avec, scanner_profil, Action, ComparateurContenu, Entree, Etat, Filtre,
    Mode, Plan, Profil,
};

const T: i64 = 1_700_000_000;

fn fic(nom: &str, taille: u64, mtime: i64, approx: bool) -> (String, Entree) {
    (
        nom.to_lowercase(),
        Entree {
            chemin_relatif: nom.into(),
            taille,
            mtime,
            date_approx: approx,
            ..Entree::default()
        },
    )
}

fn carte(v: Vec<(String, Entree)>) -> BTreeMap<String, Entree> {
    v.into_iter().collect()
}

fn profil(mode: Mode) -> Profil {
    Profil::nouveau("t", "g", "d", mode)
}

/// Comparateur dont la réponse est fixée.
struct Fixe(Result<bool, &'static str>, usize);

impl ComparateurContenu for Fixe {
    fn identiques(&mut self, _: &str, _: &str) -> std::io::Result<bool> {
        self.1 += 1;
        self.0.map_err(std::io::Error::other)
    }
}

fn planifier_fixe(p: &Profil, g: &BTreeMap<String, Entree>, d: &BTreeMap<String, Entree>) -> Plan {
    planifier_avec(p, g, d, None, T, &mut Fixe(Ok(false), 0))
}

// ---------------------------------------------------------------- tableau du §4.4

#[test]
fn tailles_egales_identique_presume_et_adopte() {
    for mode in [Mode::Sauvegarde, Mode::Miroir, Mode::Synchro] {
        let g = carte(vec![fic("a.txt", 5, T, false)]);
        // Date distante très différente (heure du serveur, minute) : sans effet.
        let d = carte(vec![fic("a.txt", 5, T + 86_400 * 30, true)]);
        let plan = planifier_fixe(&profil(mode), &g, &d);
        assert!(plan.actions.is_empty(), "{mode:?} : {:?}", plan.actions);
        assert!(plan.conflits.is_empty());
        assert_eq!(
            plan.identiques_presumes,
            vec![IdentiquePresume {
                chemin: "a.txt".into(),
                taille: 5,
                gauche: None,
                droite: Some(DateAdoptee {
                    observe: T + 86_400 * 30,
                    reference: T
                }),
            }]
        );
        assert!(
            plan.avertissements
                .iter()
                .any(|a| a.contains("1 fichier(s) à date distante non fiable jugé(s) identique(s)")),
            "{:?}",
            plan.avertissements
        );
    }
}

#[test]
fn approximation_a_gauche_la_reference_est_la_date_de_droite() {
    let g = carte(vec![fic("a", 5, T, true)]);
    let d = carte(vec![fic("a", 5, T + 99, false)]);
    let plan = planifier_fixe(&profil(Mode::Sauvegarde), &g, &d);
    assert_eq!(
        plan.identiques_presumes[0].gauche,
        Some(DateAdoptee {
            observe: T,
            reference: T + 99
        })
    );
    assert_eq!(plan.identiques_presumes[0].droite, None);
}

#[test]
fn deux_dates_approximatives_gardent_la_date_de_gauche_comme_reference() {
    let g = carte(vec![fic("a", 5, T, true)]);
    let d = carte(vec![fic("a", 5, T + 60, true)]);
    let plan = planifier_fixe(&profil(Mode::Synchro), &g, &d);
    let i = &plan.identiques_presumes[0];
    assert_eq!(i.gauche.unwrap().reference, T);
    assert_eq!(i.droite.unwrap().reference, T);
    assert_eq!(i.droite.unwrap().observe, T + 60);
}

#[test]
fn date_inconnue_n_est_jamais_adoptee() {
    // Date distante inconnue (0) : jugé identique sur la taille, mais aucune ligne.
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 5, 0, true)]);
    let plan = planifier_fixe(&profil(Mode::Synchro), &g, &d);
    assert!(plan.actions.is_empty());
    assert!(plan.identiques_presumes.is_empty());
    // Référence inconnue des deux côtés : rien non plus.
    let g = carte(vec![fic("a", 5, 0, true)]);
    let plan = planifier_fixe(&profil(Mode::Synchro), &g, &d);
    assert!(plan.identiques_presumes.is_empty());
}

#[test]
fn methode_lente_compare_le_contenu() {
    let mut p = profil(Mode::Sauvegarde);
    p.decisions.methode_lente = true;
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 5, T + 500, true)]);
    // Contenu identique : rien à faire, adopté sans « présumé ».
    let mut c = Fixe(Ok(true), 0);
    let plan = planifier_avec(&p, &g, &d, None, T, &mut c);
    assert_eq!(c.1, 1);
    assert!(plan.actions.is_empty());
    assert_eq!(plan.identiques_presumes.len(), 1);
    assert!(!plan
        .avertissements
        .iter()
        .any(|a| a.contains("jugé(s) identique(s)")));
    // Contenu différent, tailles égales : la source l'emporte en sauvegarde.
    let mut c = Fixe(Ok(false), 0);
    let plan = planifier_avec(&p, &g, &d, None, T, &mut c);
    assert_eq!(
        plan.actions,
        vec![Action::CopierGaucheVersDroite("a".into())]
    );
    assert!(plan.identiques_presumes.is_empty());
    // Synchro : conflit, rien n'est écrasé.
    p.mode = Mode::Synchro;
    let plan = planifier_avec(&p, &g, &d, None, T, &mut Fixe(Ok(false), 0));
    assert_eq!(plan.conflits.len(), 1);
    assert!(plan
        .actions
        .iter()
        .all(|a| matches!(a, Action::Conflit(..))));
    // Tailles différentes : inutile de lire les fichiers.
    let d2 = carte(vec![fic("a", 6, T + 500, true)]);
    let mut c = Fixe(Ok(true), 0);
    planifier_avec(&p, &g, &d2, None, T, &mut c);
    assert_eq!(c.1, 0);
}

#[test]
fn erreur_de_comparaison_donne_identique_sans_adoption() {
    let mut p = profil(Mode::Synchro);
    p.decisions.methode_lente = true;
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 5, T + 500, true)]);
    let plan = planifier_avec(&p, &g, &d, None, T, &mut Fixe(Err("réseau"), 0));
    assert!(plan.actions.is_empty());
    assert!(plan.identiques_presumes.is_empty());
    assert!(plan
        .avertissements
        .iter()
        .any(|a| a.contains("comparaison du contenu impossible")));
}

#[test]
fn tailles_differentes_sauvegarde_et_miroir_la_source_l_emporte() {
    for mode in [Mode::Sauvegarde, Mode::Miroir] {
        // Quelle que soit la date affichée par le serveur, même plus récente.
        for mtime_distant in [T - 5_000, T + 5_000] {
            let g = carte(vec![fic("a", 5, T, false)]);
            let d = carte(vec![fic("a", 9, mtime_distant, true)]);
            let plan = planifier_fixe(&profil(mode), &g, &d);
            assert_eq!(
                plan.actions,
                vec![Action::CopierGaucheVersDroite("a".into())],
                "{mode:?}"
            );
        }
    }
    // « Plus récent » n'a pas de sens : la source l'emporte quand même.
    for decision in [DecisionDeuxCotes::PlusRecent, DecisionDeuxCotes::PlusAncien] {
        let mut p = profil(Mode::Sauvegarde);
        p.decisions.deux_cotes = Some(decision);
        let g = carte(vec![fic("a", 5, T, false)]);
        let d = carte(vec![fic("a", 9, T + 5_000, true)]);
        assert_eq!(
            planifier_fixe(&p, &g, &d).actions,
            vec![Action::CopierGaucheVersDroite("a".into())]
        );
    }
    // Les décisions qui ne reposent pas sur la date restent respectées.
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 9, T, true)]);
    let mut p = profil(Mode::Sauvegarde);
    p.decisions.deux_cotes = Some(DecisionDeuxCotes::Rien);
    assert!(planifier_fixe(&p, &g, &d).actions.is_empty());
    p.decisions.deux_cotes = Some(DecisionDeuxCotes::PlusGrand);
    assert_eq!(
        planifier_fixe(&p, &g, &d).actions,
        vec![Action::CopierDroiteVersGauche("a".into())]
    );
}

#[test]
fn tailles_differentes_synchro_est_toujours_un_conflit() {
    for (resolution, approx_gauche) in [
        (ResolutionConflit::Signaler, false),
        (ResolutionConflit::Gauche, false),
        (ResolutionConflit::Droite, false),
        (ResolutionConflit::PlusRecent, false),
        (ResolutionConflit::PlusRecent, true),
    ] {
        let mut p = profil(Mode::Synchro);
        p.decisions.conflit = resolution;
        let g = carte(vec![fic("a", 5, T, approx_gauche)]);
        let d = carte(vec![fic("a", 9, T + 5_000, !approx_gauche)]);
        let plan = planifier_fixe(&p, &g, &d);
        assert_eq!(plan.conflits.len(), 1, "{resolution:?}");
        assert!(plan.conflits[0].raison.contains("Date distante non fiable"));
        assert!(
            plan.actions
                .iter()
                .all(|a| matches!(a, Action::Conflit(..))),
            "aucun écrasement : {:?}",
            plan.actions
        );
        assert!(plan.identiques_presumes.is_empty());
    }
}

#[test]
fn synchro_avec_etat_de_base_n_ecrase_rien_sur_date_non_fiable() {
    // Le fichier a changé de taille de l'autre côté : conflit, même avec un état
    // de base qui dirait « modifié à droite seulement ».
    let p = profil(Mode::Synchro);
    let mut base = Etat::vide(&p);
    base.fichiers_vus.insert(
        "a".into(),
        syncrust_core::FichierVu {
            est_dossier: false,
            taille: 5,
            mtime: T,
        },
    );
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 9, T + 100, true)]);
    let plan = planifier_avec(&p, &g, &d, Some(&base), T, &mut Fixe(Ok(false), 0));
    assert_eq!(plan.conflits.len(), 1);
    assert!(plan
        .actions
        .iter()
        .all(|a| matches!(a, Action::Conflit(..))));
}

#[test]
fn synchro_plusieurs_fichiers_aucun_ecrasement() {
    let g = carte(vec![
        fic("egal.txt", 5, T, false),
        fic("grand.txt", 50, T, false),
        fic("seul_g.txt", 1, T, false),
    ]);
    let d = carte(vec![
        fic("egal.txt", 5, T + 777, true),
        fic("grand.txt", 51, T + 777, true),
        fic("seul_d.txt", 1, T + 777, true),
    ]);
    let plan = planifier_fixe(&profil(Mode::Synchro), &g, &d);
    let ecrasements: Vec<&Action> = plan
        .actions
        .iter()
        .filter(|a| {
            matches!(
                a,
                Action::CopierGaucheVersDroite(c) | Action::CopierDroiteVersGauche(c)
                    if c == "egal.txt" || c == "grand.txt"
            )
        })
        .collect();
    assert!(ecrasements.is_empty(), "{ecrasements:?}");
    assert_eq!(plan.conflits.len(), 1);
    assert_eq!(plan.conflits[0].chemin, "grand.txt");
    // Les fichiers seuls d'un côté sont copiés comme d'habitude.
    assert!(plan
        .actions
        .contains(&Action::CopierGaucheVersDroite("seul_g.txt".into())));
    assert!(plan
        .actions
        .contains(&Action::CopierDroiteVersGauche("seul_d.txt".into())));
}

#[test]
fn avertissement_sans_emplacement_d_etat() {
    let g = carte(vec![fic("a", 5, T, false)]);
    let d = carte(vec![fic("a", 5, T + 1_000, true)]);
    let plan = planifier_fixe(&profil(Mode::Sauvegarde), &g, &d);
    assert!(
        plan.avertissements
            .iter()
            .any(|a| a.contains("aucun emplacement d'état")),
        "{:?}",
        plan.avertissements
    );
    let dossier = tempfile::tempdir().unwrap();
    let mut p = profil(Mode::Sauvegarde);
    p.dossier_etat = Some(dossier.path().to_path_buf());
    let plan = planifier_fixe(&p, &g, &d);
    assert!(!plan
        .avertissements
        .iter()
        .any(|a| a.contains("aucun emplacement")));
}

// ---------------------------------------------------------------- disque inchangé

#[test]
fn les_dates_fiables_suivent_les_regles_v02() {
    // Aucune entrée approximative : mêmes décisions qu'avant la v0.4.
    let g = carte(vec![fic("a", 1, 100, false), fic("b", 5, 100, false)]);
    let d = carte(vec![fic("a", 1, 900, false), fic("b", 6, 100, false)]);
    let plan = planifier(&profil(Mode::Synchro), &g, &d, None);
    assert!(plan
        .actions
        .contains(&Action::CopierDroiteVersGauche("a".into())));
    assert_eq!(plan.conflits.len(), 1);
    assert_eq!(plan.conflits[0].raison, "Taille différente à la même date");
    assert!(plan.identiques_presumes.is_empty());
}

// ---------------------------------------------------------------- cycle avec la table

#[test]
fn adoption_puis_table_rendent_la_date_fiable_au_passage_suivant() {
    let dossier = tempfile::tempdir().unwrap();
    let mut p = profil(Mode::Synchro);
    p.gauche = "ftp://g.exemple/x".into();
    p.droite = "ftp://d.exemple/x".into();
    p.dossier_etat = Some(dossier.path().to_path_buf());

    // Serveur de droite : dates listées à la minute, sans table.
    let mut gm = EmplacementMemoire::nouveau("g");
    gm.ajouter_fichier("a.txt", b"12345", T);
    gm.ajouter_fichier("b.txt", b"12345", T);
    let mut dm = EmplacementMemoire::nouveau("d");
    dm.ajouter_fichier("a.txt", b"abcde", T + 9_000);
    dm.ajouter_fichier("b.txt", b"abcde", T + 9_000);
    dm.etat().dates_approx = true;
    let f = Filtre::aucun();

    let table = TableDates::charger(&p).unwrap();
    let mut sg = parcourir_arborescence(&mut gm, &f).unwrap();
    let mut sd = parcourir_arborescence(&mut dm, &f).unwrap();
    table.substituer(CoteProfil::Gauche, &mut sg.entrees);
    table.substituer(CoteProfil::Droite, &mut sd.entrees);
    let plan = planifier_fixe(&p, &sg.entrees, &sd.entrees);
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
    assert_eq!(plan.identiques_presumes.len(), 2);

    // L'exécuteur adopte, le moteur enregistre.
    let mut table = table;
    table.adopter(&plan.identiques_presumes);
    table.enregistrer(&p).unwrap();

    // Passage suivant : la date distante est celle de référence.
    let table = TableDates::charger(&p).unwrap();
    assert_eq!(table.nombre(), 2);
    let mut sd = parcourir_arborescence(&mut dm, &f).unwrap();
    table.substituer(CoteProfil::Droite, &mut sd.entrees);
    assert_eq!(sd.entrees["a.txt"].mtime, T);
    assert!(!sd.entrees["a.txt"].date_approx);
    let plan = planifier_fixe(&p, &sg.entrees, &sd.entrees);
    assert!(plan.actions.is_empty() && plan.identiques_presumes.is_empty());

    // Le fichier est modifié en local (même taille, plus récent) : la date est
    // désormais fiable, la modification n'est plus ignorée.
    gm.ajouter_fichier("a.txt", b"54321", T + 100);
    let mut sg = parcourir_arborescence(&mut gm, &f).unwrap();
    let plan = planifier_fixe(&p, &sg.entrees, &sd.entrees);
    assert_eq!(
        plan.actions,
        vec![Action::CopierGaucheVersDroite("a.txt".into())]
    );

    // Modifié sur le serveur (taille changée, autre date) : vu comme modifié,
    // pas comme « identique présumé ».
    dm.ajouter_fichier("b.txt", b"abcdef", T + 20_000);
    let mut sd = parcourir_arborescence(&mut dm, &f).unwrap();
    table.substituer(CoteProfil::Droite, &mut sd.entrees);
    sg.entrees.get_mut("b.txt").unwrap().date_approx = false;
    assert!(!sd.entrees["b.txt"].date_approx);
    let plan = planifier_fixe(&p, &sg.entrees, &sd.entrees);
    assert!(plan
        .actions
        .contains(&Action::CopierDroiteVersGauche("b.txt".into())));
}

// ---------------------------------------------------------------- état de base

fn vues(p: &Profil) -> String {
    fs::read_to_string(syncrust_core::etat::chemin_etat(p).unwrap()).unwrap()
}

#[test]
fn etat_depuis_cartes_identique_a_l_etat_apres_execution_sur_disque() {
    let t = tempfile::tempdir().unwrap();
    let (g, d) = (t.path().join("g"), t.path().join("d"));
    fs::create_dir_all(g.join("sous")).unwrap();
    fs::create_dir_all(d.join("sous")).unwrap();
    for (rel, contenu, mtime) in [
        ("a.txt", "abc", T),
        ("sous/b.txt", "de", T + 10),
        ("conflit.txt", "g", T),
    ] {
        for racine in [&g, &d] {
            let c = if rel == "conflit.txt" && racine == &d {
                "dd"
            } else {
                contenu
            };
            let chemin = racine.join(rel);
            fs::write(&chemin, c).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(&chemin)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime as u64))
                .unwrap();
        }
    }
    let mut p = Profil::nouveau("etat", &g, &d, Mode::Synchro);
    p.dossier_etat = Some(t.path().join("etat"));
    p.decisions.conflit = ResolutionConflit::Signaler;
    let plan = {
        let (cg, cd) = scanner_profil(&p).unwrap();
        planifier(&p, &cg, &cd, None)
    };
    assert_eq!(plan.conflits.len(), 1);

    enregistrer_apres_execution(&p, &plan).unwrap();
    let attendu = vues(&p);
    fs::remove_file(syncrust_core::etat::chemin_etat(&p).unwrap()).unwrap();
    let (cg, cd) = scanner_profil(&p).unwrap();
    enregistrer_depuis_cartes(&p, &plan, &cg, &cd).unwrap();
    assert_eq!(vues(&p), attendu);
    let e = Etat::charger(&p).unwrap().unwrap();
    assert!(e.fichiers_vus.contains_key("a.txt") && e.fichiers_vus.contains_key("sous"));
    assert!(!e.fichiers_vus.contains_key("conflit.txt"));
}

#[test]
fn etat_depuis_cartes_distantes_retient_la_date_du_cote_fiable() {
    let t = tempfile::tempdir().unwrap();
    let mut p = Profil::nouveau("etat", "ftp://g/x", "ftp://d/x", Mode::Synchro);
    p.dossier_etat = Some(t.path().to_path_buf());
    // Droite à date non fiable, jugée identique sur la taille.
    let g = carte(vec![fic("a.txt", 5, T, false), fic("c.txt", 5, T, false)]);
    let d = carte(vec![
        fic("a.txt", 5, T + 3_600 * 5, true),
        fic("c.txt", 6, T + 3_600 * 5, true),
    ]);
    let plan = planifier_fixe(&p, &g, &d);
    enregistrer_depuis_cartes(&p, &plan, &g, &d).unwrap();
    let e = Etat::charger(&p).unwrap().unwrap();
    assert_eq!(e.fichiers_vus["a.txt"].mtime, T);
    assert_eq!(e.fichiers_vus["a.txt"].taille, 5);
    // Tailles différentes sur une date non fiable : rien n'est retenu comme vu.
    assert!(!e.fichiers_vus.contains_key("c.txt"));
}
