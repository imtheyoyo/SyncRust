//! Corrections de la 3e relecture v0.2 : scénarios de bout en bout.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use syncrust_core::etat::FichierVu;
use syncrust_core::{
    autoinc_courant, code_retour, lancer, planifier, retirer_ecartes_par_attributs, Action, Entree,
    Etat, Mode, Profil,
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
}

fn contenu_journaux(dossier: &Path) -> String {
    let mut tout = String::new();
    for e in fs::read_dir(dossier).unwrap() {
        tout.push_str(&fs::read_to_string(e.unwrap().path()).unwrap());
    }
    tout
}

// ---------------------------------------------------------------- point 3

#[test]
fn motif_dos_avec_barre_oblique_est_signale_dans_le_journal_seulement() {
    let b = banc();
    fs::write(b.g.join("a.txt"), "a").unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.exclusions = vec!["docs/old".into(), "*.tmp".into(), "build/*.o".into()];
    p.inclusions = vec!["*.txt/*.md".into()];
    let r = lancer(&p, true, &b.journaux).unwrap();
    let j = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    for motif in ["docs/old", "build/*.o", "*.txt/*.md"] {
        let attendu = format!(
            "motif « {motif} » contenant « / » : interprété comme plusieurs motifs ; \
             un chemin s'écrit avec « \\ »"
        );
        assert_eq!(j.matches(&attendu).count(), 1, "{motif} : {j}");
    }
    assert!(!j.contains("motif « *.tmp »"), "{j}");
    // Pas un avertissement du rapport : code de retour inchangé.
    assert!(r.avertissements.is_empty(), "{:?}", r.avertissements);
    assert_eq!(code_retour(&r), 0);
}

// ---------------------------------------------------------------- point 4

#[test]
fn erreur_de_developpement_ecrite_dans_le_journal() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    // Chaîne plus profonde que la limite : développement refusé.
    for i in 0..14 {
        p.variables.insert(format!("V{i}"), format!("%V{}%", i + 1));
    }
    p.variables.insert("V14".into(), "fin".into());
    p.gauche = PathBuf::from("%V0%");
    let e = lancer(&p, true, &b.journaux).unwrap_err().to_string();
    assert!(e.contains("trop profond"), "{e}");
    let j = contenu_journaux(&b.journaux);
    assert!(j.contains("trop profond"), "{j}");
    assert!(j.contains("Fin (échec)"), "{j}");
}

// ---------------------------------------------------------------- point 5

#[test]
fn compteur_autoinc_suit_le_dossier_d_etat_developpe() {
    let b = banc();
    fs::write(b.g.join("a.txt"), "a").unwrap();
    let etat = b.tmp.path().join("etat_var");
    fs::create_dir_all(&etat).unwrap();
    fs::write(etat.join("essai.autoinc"), "7").unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.variables
        .insert("MAVAR".into(), etat.to_string_lossy().into_owned());
    p.dossier_etat = Some(PathBuf::from("%MAVAR%"));
    p.autoinc.actif = true;
    p.autoinc.min = 1;
    p.autoinc.max = 100;
    // Lecture initiale : le fichier du dossier développé.
    assert_eq!(autoinc_courant(&p), Some(7));
    let r = lancer(&p, false, &b.journaux).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    // Écriture au même endroit.
    assert_eq!(fs::read_to_string(etat.join("essai.autoinc")).unwrap(), "8");
    assert!(!Path::new("%MAVAR%").exists(), "dossier littéral créé");
    assert_eq!(autoinc_courant(&p), Some(8));
}

// ---------------------------------------------------------------- point 7

fn entree(rel: &str, dossier: bool) -> Entree {
    Entree {
        chemin_relatif: rel.to_string(),
        est_dossier: dossier,
        taille: if dossier { 0 } else { 1 },
        mtime: 1_700_000_000,
        attributs: 0,
        lecture_seule: false,
        ..Default::default()
    }
}

fn carte(elements: &[(&str, bool)]) -> BTreeMap<String, Entree> {
    elements
        .iter()
        .map(|(r, d)| (r.to_lowercase(), entree(r, *d)))
        .collect()
}

fn vus(elements: &[(&str, bool)]) -> Etat {
    let mut e = Etat {
        gauche: PathBuf::from("g"),
        droite: PathBuf::from("d"),
        fichiers_vus: BTreeMap::new(),
    };
    for (r, d) in elements {
        e.fichiers_vus.insert(
            r.to_lowercase(),
            FichierVu {
                est_dossier: *d,
                taille: if *d { 0 } else { 1 },
                mtime: 1_700_000_000,
            },
        );
    }
    e
}

fn supprime_droite(actions: &[Action], chemin: &str) -> bool {
    actions
        .iter()
        .any(|a| matches!(a, Action::SupprimerDroite(c) if c == chemin))
}

#[test]
fn fichier_ecarte_par_attributs_d_un_seul_cote_n_est_pas_vu_comme_supprime() {
    let p = Profil::nouveau("t", "g", "d", Mode::Synchro);
    let base = vus(&[("f.txt", false), ("autre.txt", false)]);
    // `f.txt` a pris un attribut ignoré à gauche : le scan gauche ne le contient pas.
    let g = carte(&[("autre.txt", false)]);
    let d = carte(&[("f.txt", false), ("autre.txt", false)]);
    // Avant correction : la copie de droite serait supprimée.
    let plan = planifier(&p, &g, &d, Some(&base));
    assert!(
        supprime_droite(&plan.actions, "f.txt"),
        "{:?}",
        plan.actions
    );
    // Après retrait des éléments écartés des deux cartes : plus rien à faire.
    let (mut g, mut d) = (g, d);
    retirer_ecartes_par_attributs(&mut g, &mut d, &["f.txt".to_string()], &[]);
    assert!(!d.contains_key("f.txt"));
    let plan = planifier(&p, &g, &d, Some(&base));
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
}

#[test]
fn dossier_ecarte_par_attributs_entraine_tout_son_contenu_des_deux_cotes() {
    let p = Profil::nouveau("t", "g", "d", Mode::Synchro);
    let base = vus(&[
        ("Sous", true),
        ("Sous/a.txt", false),
        ("Sous/Plus", true),
        ("Sous/Plus/b.txt", false),
        ("Sous2", true),
        ("Sous2/c.txt", false),
        ("garde.txt", false),
    ]);
    // Côté droit : `Sous` est caché/système, donc non parcouru ; seul `Sous` n'y figure pas.
    let mut g = carte(&[
        ("Sous", true),
        ("Sous/a.txt", false),
        ("Sous/Plus", true),
        ("Sous/Plus/b.txt", false),
        ("Sous2", true),
        ("Sous2/c.txt", false),
        ("garde.txt", false),
    ]);
    let mut d = carte(&[
        ("Sous2", true),
        ("Sous2/c.txt", false),
        ("garde.txt", false),
    ]);
    let plan = planifier(&p, &g, &d, Some(&base));
    assert!(
        plan.actions
            .iter()
            .any(|a| matches!(a, Action::SupprimerGauche(c) if c == "Sous/a.txt")),
        "{:?}",
        plan.actions
    );
    retirer_ecartes_par_attributs(&mut g, &mut d, &[], &["sous".to_string()]);
    assert_eq!(
        g.keys().cloned().collect::<Vec<_>>(),
        vec!["garde.txt", "sous2", "sous2/c.txt"]
    );
    let plan = planifier(&p, &g, &d, Some(&base));
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
}
