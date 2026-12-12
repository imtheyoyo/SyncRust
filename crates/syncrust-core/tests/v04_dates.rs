//! Lot A v0.4 : table des dates distantes (`<nom>.dates_distantes.json`).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use syncrust_core::distant::dates::{chemin_table, TableDates};
use syncrust_core::distant::memoire::{EmplacementMemoire, FabriqueMemoire};
use syncrust_core::distant::CoteProfil;
use syncrust_core::{
    calculer_plan, lancer_avec_options, Action, Entree, Mode, OptionsLancement, Profil,
};

const T: i64 = 1_700_000_000;

fn entree(nom: &str, taille: u64, mtime: i64, approx: bool) -> (String, Entree) {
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

/// Profil entre deux serveurs en mémoire, état dans `dossier`.
struct Banc {
    g: EmplacementMemoire,
    d: EmplacementMemoire,
    profil: Profil,
    options: OptionsLancement,
}

fn banc(mode: Mode, dossier: &Path) -> Banc {
    let g = EmplacementMemoire::nouveau("g");
    let d = EmplacementMemoire::nouveau("d");
    let f = Arc::new(FabriqueMemoire::nouvelle());
    f.enregistrer("ftp://g.exemple/x", &g).unwrap();
    f.enregistrer("ftp://d.exemple/x", &d).unwrap();
    let mut profil = Profil::nouveau("dates", "ftp://g.exemple/x", "ftp://d.exemple/x", mode);
    profil.dossier_etat = Some(dossier.to_path_buf());
    Banc {
        g,
        d,
        profil,
        options: OptionsLancement {
            distant: Some(f),
            ..Default::default()
        },
    }
}

fn contenu_dossier(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn ecriture_seulement_si_la_date_observee_differe_de_la_reference() {
    let t = tempfile::tempdir().unwrap();
    let b = banc(Mode::Sauvegarde, t.path());
    let mut table = TableDates::charger(&b.profil).unwrap();
    // Date conservée (à la tolérance près) : pas de ligne, donc pas de fichier.
    table.noter(CoteProfil::Droite, "a.txt", 3, T + 1, T, 2);
    table.enregistrer(&b.profil).unwrap();
    assert!(!chemin_table(&b.profil).unwrap().exists());
    // Date non conservée : une ligne.
    table.noter(CoteProfil::Droite, "b.txt", 3, T + 500, T, 2);
    table.enregistrer(&b.profil).unwrap();
    let rechargee = TableDates::charger(&b.profil).unwrap();
    assert_eq!(rechargee.nombre(), 1);
    let l = rechargee.ligne(CoteProfil::Droite, "B.TXT").unwrap();
    assert_eq!((l.taille, l.observe, l.reference), (3, T + 500, T));
    // Aucune trace temporaire.
    assert_eq!(
        contenu_dossier(t.path()),
        vec!["dates.dates_distantes.json".to_string()]
    );
}

#[test]
fn le_plan_utilise_la_table_et_ne_l_ecrit_pas() {
    let t = tempfile::tempdir().unwrap();
    let b = banc(Mode::Synchro, t.path());
    // Gauche : modifiée plus tard, même taille. Droite : serveur qui n'a pas
    // gardé la date (il liste l'heure du dépôt).
    b.g.ajouter_fichier("a.txt", b"nouveau", T + 100);
    b.g.ajouter_fichier("b.txt", b"stable", T);
    b.d.ajouter_fichier("a.txt", b"ancien!", T + 9_000);
    b.d.ajouter_fichier("b.txt", b"stable", T + 9_000);
    b.d.etat().capacites.dates_exactes = false;

    // Sans table : tailles égales, jugées identiques (décision P4).
    let (plan, avert) = calculer_plan(&b.profil, &b.options).unwrap();
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
    assert_eq!(plan.identiques_presumes.len(), 2);
    assert!(avert.iter().all(|a| !a.contains("collision")));

    // Avec la table (écrite par une exécution précédente) : la date de
    // référence de a.txt est T, la gauche est plus récente et sera copiée.
    let mut table = TableDates::default();
    table.noter(CoteProfil::Droite, "a.txt", 7, T + 9_000, T, 2);
    table.noter(CoteProfil::Droite, "b.txt", 6, T + 9_000, T, 2);
    table.enregistrer(&b.profil).unwrap();
    let avant = fs::read(chemin_table(&b.profil).unwrap()).unwrap();

    let (plan, _) = calculer_plan(&b.profil, &b.options).unwrap();
    assert_eq!(
        plan.actions,
        vec![Action::CopierGaucheVersDroite("a.txt".into())]
    );
    assert!(plan.identiques_presumes.is_empty(), "dates fiables");

    // Un plan n'écrit rien : table intacte, aucun autre fichier local.
    assert_eq!(fs::read(chemin_table(&b.profil).unwrap()).unwrap(), avant);
    assert_eq!(
        contenu_dossier(t.path()),
        vec!["dates.dates_distantes.json".to_string()]
    );
    assert_eq!(
        b.g.appels().modifications() + b.d.appels().modifications(),
        0
    );
}

#[test]
fn fichier_modifie_sur_le_serveur_est_vu_modifie() {
    let t = tempfile::tempdir().unwrap();
    let b = banc(Mode::Synchro, t.path());
    b.g.ajouter_fichier("a.txt", b"original", T);
    // Le serveur a gardé notre écriture (ligne de table), puis quelqu'un l'a
    // modifiée : taille et date observée ont changé.
    b.d.ajouter_fichier("a.txt", b"modifie par un tiers", T + 50_000);
    b.d.etat().capacites.dates_exactes = false;
    let mut table = TableDates::default();
    table.noter(CoteProfil::Droite, "a.txt", 8, T + 9_000, T, 2);
    table.enregistrer(&b.profil).unwrap();

    let (plan, _) = calculer_plan(&b.profil, &b.options).unwrap();
    // Date fiable (plus récente) : la droite est copiée vers la gauche, comme
    // une modification ordinaire. Aucun « identique présumé ».
    assert_eq!(
        plan.actions,
        vec![Action::CopierDroiteVersGauche("a.txt".into())]
    );
    assert!(plan.conflits.is_empty());
}

#[test]
fn nettoyage_des_lignes_dont_le_fichier_a_disparu() {
    let t = tempfile::tempdir().unwrap();
    let b = banc(Mode::Synchro, t.path());
    let mut table = TableDates::default();
    table.noter(CoteProfil::Droite, "reste.txt", 1, T + 900, T, 2);
    table.noter(CoteProfil::Droite, "parti.txt", 1, T + 900, T, 2);
    table.noter(CoteProfil::Gauche, "autre_cote.txt", 1, T + 900, T, 2);
    table.enregistrer(&b.profil).unwrap();

    let mut table = TableDates::charger(&b.profil).unwrap();
    assert_eq!(table.nombre(), 3);
    // Scan du seul côté droit : « parti.txt » n'y est plus ; le côté gauche,
    // non scanné, garde ses lignes.
    let mut vu = [entree("reste.txt", 1, T + 900, true)]
        .into_iter()
        .collect();
    table.substituer(CoteProfil::Droite, &mut vu);
    // Un fichier écrit pendant l'exécution n'est pas nettoyé.
    table.noter(CoteProfil::Droite, "neuf.txt", 1, T + 900, T, 2);
    table.enregistrer(&b.profil).unwrap();
    let t2 = TableDates::charger(&b.profil).unwrap();
    assert!(t2.ligne(CoteProfil::Droite, "reste.txt").is_some());
    assert!(t2.ligne(CoteProfil::Droite, "neuf.txt").is_some());
    assert!(t2.ligne(CoteProfil::Droite, "parti.txt").is_none());
    assert!(t2.ligne(CoteProfil::Gauche, "autre_cote.txt").is_some());
}

#[test]
fn retirer_apres_suppression_et_remplacement() {
    let mut table = TableDates::default();
    table.noter(CoteProfil::Droite, "d/a.txt", 1, T + 900, T, 2);
    table.noter(CoteProfil::Droite, "d/b.txt", 1, T + 900, T, 2);
    table.retirer(CoteProfil::Droite, "d");
    assert!(table.est_vide());
}

#[test]
fn simulation_n_ecrit_ni_table_ni_distant() {
    let t = tempfile::tempdir().unwrap();
    let journaux = tempfile::tempdir().unwrap();
    let b = banc(Mode::Sauvegarde, t.path());
    b.g.ajouter_fichier("a.txt", b"x", T);
    b.d.ajouter_fichier("a.txt", b"x", T + 9_000);
    b.d.etat().capacites.dates_exactes = false;
    // Une table existante n'est pas modifiée non plus.
    let mut table = TableDates::default();
    table.noter(CoteProfil::Droite, "a.txt", 1, T + 9_000, T, 2);
    table.enregistrer(&b.profil).unwrap();
    let avant = fs::read(chemin_table(&b.profil).unwrap()).unwrap();

    let _ = lancer_avec_options(&b.profil, true, journaux.path(), &b.options);

    assert_eq!(
        b.g.appels().modifications() + b.d.appels().modifications(),
        0
    );
    assert_eq!(fs::read(chemin_table(&b.profil).unwrap()).unwrap(), avant);
    assert_eq!(
        contenu_dossier(t.path()),
        vec!["dates.dates_distantes.json".to_string()]
    );
}

#[test]
fn simulation_sans_table_ne_cree_rien() {
    let t = tempfile::tempdir().unwrap();
    let journaux = tempfile::tempdir().unwrap();
    let b = banc(Mode::Synchro, t.path());
    b.g.ajouter_fichier("a.txt", b"xx", T);
    b.d.ajouter_fichier("a.txt", b"xx", T + 9_000);
    b.d.etat().capacites.dates_exactes = false;
    let _ = lancer_avec_options(&b.profil, true, journaux.path(), &b.options);
    assert_eq!(
        b.g.appels().modifications() + b.d.appels().modifications(),
        0
    );
    assert!(contenu_dossier(t.path()).is_empty());
}
