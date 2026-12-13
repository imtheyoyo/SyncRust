//! VSS « toujours » non activé : avertissement dans le rapport (code 1) en
//! exécution réelle ; `si_verrouille`, simulation et plan : journal seulement.
//! Fournisseur factice et options : aucun VSS réel n'est nécessaire.

use std::fs;
use syncrust_core::vss::{FournisseurFactice, Instantanes};
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Journal, Mode, ModeVss, OptionsLancement,
    Profil,
};

fn profil(t: &std::path::Path, vss: ModeVss) -> Profil {
    let g = t.join("g");
    let d = t.join("d");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    let mut p = Profil::nouveau("t", &g, &d, Mode::Sauvegarde);
    p.dossier_etat = Some(t.join("etat"));
    p.verrous.vss = vss;
    p
}

fn options() -> OptionsLancement {
    OptionsLancement {
        autoriser_vss: true,
        ..OptionsLancement::default()
    }
}

/// Hors Windows (ou non élevé) le VSS demandé ne peut pas être activé.
fn vss_indisponible() -> bool {
    !syncrust_core::privileges::est_eleve() || !cfg!(windows)
}

#[test]
fn toujours_non_active_execution_reelle_avertit_dans_le_rapport() {
    if !vss_indisponible() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), ModeVss::Toujours);
    let r = lancer_avec_options(&p, false, &t.path().join("j"), &options()).unwrap();
    assert!(
        r.avertissements.iter().any(|a| a.contains("VSS")),
        "{:?}",
        r.avertissements
    );
    assert!(r.erreurs.is_empty());
    assert_eq!(code_retour(&r), 1);
    // Le fichier est copié quand même (lecture directe) et le journal le dit.
    assert!(t.path().join("d/a.txt").exists());
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(journal.contains("AVERTISSEMENT") && journal.contains("VSS"));
}

#[test]
fn simulation_et_plan_ne_changent_rien() {
    if !vss_indisponible() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), ModeVss::Toujours);
    let r = lancer_avec_options(&p, true, &t.path().join("j"), &options()).unwrap();
    assert!(r.avertissements.is_empty(), "{:?}", r.avertissements);
    assert_eq!(code_retour(&r), 0);
    let (plan, avert_scan) = calculer_plan(&p, &options()).unwrap();
    assert!(avert_scan
        .iter()
        .chain(&plan.avertissements)
        .all(|a| !a.contains("VSS")));
}

#[test]
fn si_verrouille_reste_au_journal_seulement() {
    if !vss_indisponible() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), ModeVss::SiVerrouille);
    let r = lancer_avec_options(&p, false, &t.path().join("j"), &options()).unwrap();
    assert!(r.avertissements.is_empty(), "{:?}", r.avertissements);
    assert_eq!(code_retour(&r), 0);
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(journal.contains("AVERTISSEMENT") && journal.contains("VSS"));
}

#[test]
fn fournisseur_factice_volume_non_pris_en_charge() {
    let t = tempfile::tempdir().unwrap();
    for (vss, attendu) in [(ModeVss::Toujours, 1), (ModeVss::SiVerrouille, 0)] {
        let p = profil(t.path(), vss);
        let mut j = Journal::new();
        let i = Instantanes::preparer_avec(
            &p,
            Box::new(FournisseurFactice::en_echec("volume non pris en charge")),
            &mut j,
        );
        assert_eq!(i.avertissements_demarrage().len(), attendu);
        if attendu == 1 {
            assert!(i.avertissements_demarrage()[0].contains("volume non pris en charge"));
            assert!(j.contenu().contains("AVERTISSEMENT"));
        }
    }
}

#[test]
fn fournisseur_factice_qui_reussit_n_avertit_pas() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), ModeVss::Toujours);
    let snap = t.path().join("snap");
    fs::create_dir_all(&snap).unwrap();
    let mut j = Journal::new();
    let i = Instantanes::preparer_avec(
        &p,
        Box::new(FournisseurFactice::nouveau(vec![(p.gauche.clone(), snap)])),
        &mut j,
    );
    assert!(i.avertissements_demarrage().is_empty(), "{}", j.contenu());
}
