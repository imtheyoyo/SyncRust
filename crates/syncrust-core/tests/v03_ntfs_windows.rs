//! Lot A v0.3 : jonctions et sécurité NTFS sur un vrai volume Windows
//! (exécutés par la CI Windows ; ignorés ailleurs).
//!
//! La copie du propriétaire exige une session élevée : ces vérifications ne
//! tournent que si la variable `SYNCRUST_CI_ADMIN` vaut `1`.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use syncrust_core::liens::{creer_lien, lire_lien};
use syncrust_core::scan::NatureLien;
use syncrust_core::securite::{self, Composants};
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Action, Mode, OptionsLancement, Profil,
    Rapport, TraitementLien,
};
use tempfile::TempDir;

struct Banc {
    tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    ext: PathBuf,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let g = base.join("gauche");
    let d = base.join("droite");
    let ext = base.join("externe");
    for r in [&g, &d, &ext] {
        fs::create_dir_all(r).unwrap();
    }
    Banc { tmp, g, d, ext }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("ntfs", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p
    }
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        let o = OptionsLancement {
            autoriser_vss: true,
            ..OptionsLancement::default()
        };
        lancer_avec_options(p, simulation, &self.tmp.path().join("journaux"), &o).unwrap()
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, contenu).unwrap();
}

fn texte(chemin: &Path) -> String {
    chemin.to_string_lossy().into_owned()
}

fn admin_ci() -> bool {
    std::env::var("SYNCRUST_CI_ADMIN").is_ok_and(|v| v == "1")
}

fn dacl_seule() -> Composants {
    Composants {
        dacl: true,
        ..Composants::default()
    }
}

// ------------------------------------------------------------------ jonctions

#[test]
fn jonction_creee_puis_relue() {
    let b = banc();
    let j = b.g.join("jonction");
    creer_lien(&texte(&b.ext), &j, NatureLien::Jonction).unwrap();
    let lien = lire_lien(&j).unwrap().expect("la jonction est un lien");
    assert_eq!(lien.nature, NatureLien::Jonction);
    assert!(
        lien.cible.to_lowercase().ends_with("externe"),
        "{}",
        lien.cible
    );
}

#[test]
fn jonction_ignoree_par_defaut() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.ext, "x.txt", "x");
    creer_lien(&texte(&b.ext), &b.g.join("j"), NatureLien::Jonction).unwrap();
    let (plan, _) =
        calculer_plan(&b.profil(Mode::Sauvegarde), &OptionsLancement::default()).unwrap();
    assert_eq!(
        plan.actions,
        vec![Action::CopierGaucheVersDroite("a.txt".into())]
    );
}

#[test]
fn jonction_suivie_copie_le_contenu_de_la_cible() {
    let b = banc();
    ecrire(&b.ext, "x.txt", "x");
    creer_lien(&texte(&b.ext), &b.g.join("j"), NatureLien::Jonction).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::Suivre;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(
        fs::read_to_string(b.d.join("j").join("x.txt")).unwrap(),
        "x"
    );
    // Le résultat est un vrai dossier, pas une jonction.
    assert!(lire_lien(&b.d.join("j")).unwrap().is_none());
}

#[test]
fn jonction_copiee_comme_lien_et_cible_absolue_corrigee() {
    let b = banc();
    ecrire(&b.g, "reel/x.txt", "x");
    creer_lien(
        &texte(&b.g.join("reel")),
        &b.g.join("j"),
        NatureLien::Jonction,
    )
    .unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.liens.dossiers = TraitementLien::CopierLien;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let lien = lire_lien(&b.d.join("j"))
        .unwrap()
        .expect("jonction recréée");
    assert_eq!(lien.nature, NatureLien::Jonction);
    // Cible sous la racine gauche : réécrite vers la racine droite.
    // Les préfixes `\??\` (jonction) et `\\?\` (racine canonique) sont ignorés.
    let sans_prefixe = |s: &str| {
        s.to_lowercase()
            .trim_start_matches(r"\??\")
            .trim_start_matches(r"\\?\")
            .to_string()
    };
    assert_eq!(
        sans_prefixe(&lien.cible),
        sans_prefixe(&texte(&b.d.join("reel")))
    );
    // Deuxième passage : rien à faire.
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(
        !plan
            .actions
            .iter()
            .any(|a| matches!(a, Action::CopierLienGaucheVersDroite(_))),
        "{:?}",
        plan.actions
    );
}

#[test]
fn miroir_supprime_la_jonction_sans_toucher_a_la_cible() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.g, "b.txt", "b");
    ecrire(&b.ext, "x.txt", "x");
    creer_lien(&texte(&b.ext), &b.d.join("orpheline"), NatureLien::Jonction).unwrap();
    let mut p = b.profil(Mode::Miroir);
    p.liens.dossiers = TraitementLien::CopierLien;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert!(!b.d.join("orpheline").exists());
    assert_eq!(fs::read_to_string(b.ext.join("x.txt")).unwrap(), "x");
}

// ------------------------------------------------------------------- sécurité

#[test]
fn sddl_normalise_stable_sur_un_fichier_neuf() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let s = securite::lire_sddl(&b.g.join("a.txt")).unwrap();
    assert!(s.contains("D:"), "{s}");
    let e1 = securite::empreinte(&b.g.join("a.txt"), dacl_seule()).unwrap();
    let e2 = securite::empreinte(&b.g.join("a.txt"), dacl_seule()).unwrap();
    assert_eq!(e1, e2);
}

#[test]
fn dacl_copiee_avec_le_fichier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    // DACL protégée : seul le groupe « Utilisateurs » lit, l'utilisateur courant garde le contrôle.
    securite::definir_dacl(&b.g.join("a.txt"), "D:PAI(A;;FA;;;BA)(A;;FR;;;BU)").unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    p.securite.copier = true;
    p.securite.proprietaire = false;
    p.securite.groupe = false;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let eg = securite::empreinte(&b.g.join("a.txt"), dacl_seule()).unwrap();
    let ed = securite::empreinte(&b.d.join("a.txt"), dacl_seule()).unwrap();
    assert_eq!(eg, ed, "la DACL doit être identique après copie");
}

#[test]
fn comparer_detecte_une_dacl_seule_modifiee_puis_converge() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let mut p = b.profil(Mode::Sauvegarde);
    p.securite.copier = true;
    p.securite.comparer = true;
    p.securite.proprietaire = false;
    p.securite.groupe = false;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // Seule la sécurité de la source change (contenu et date inchangés).
    securite::definir_dacl(&b.g.join("a.txt"), "D:PAI(A;;FA;;;BA)(A;;FR;;;BU)").unwrap();
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert_eq!(
        plan.actions,
        vec![Action::CopierSecuriteGaucheVersDroite("a.txt".into())]
    );
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.securites_copiees, 1, "{r:?}");
    let (plan, _) = calculer_plan(&p, &OptionsLancement::default()).unwrap();
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
}

#[test]
fn simulation_de_securite_n_ecrit_rien() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.d, "a.txt", "a");
    let mut p = b.profil(Mode::Sauvegarde);
    p.securite.copier = true;
    p.securite.comparer = true;
    p.securite.proprietaire = false;
    p.securite.groupe = false;
    securite::definir_dacl(&b.g.join("a.txt"), "D:PAI(A;;FA;;;BA)(A;;FR;;;BU)").unwrap();
    let avant = securite::empreinte(&b.d.join("a.txt"), dacl_seule()).unwrap();
    let r = b.lancer(&p, true);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let apres = securite::empreinte(&b.d.join("a.txt"), dacl_seule()).unwrap();
    assert_eq!(avant, apres);
}

#[test]
fn sacl_sans_privilege_donne_un_seul_avertissement() {
    // Sous élévation, le privilège existe : cas non concerné. La variable de CI
    // ne suffit pas (le workflow de release ne la définit pas) : on teste aussi
    // le jeton du processus.
    if admin_ci() || syncrust_core::privileges::est_eleve() {
        return;
    }
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    ecrire(&b.g, "b.txt", "b");
    let mut p = b.profil(Mode::Sauvegarde);
    p.securite.copier = true;
    p.securite.sacl = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let n = r
        .avertissements
        .iter()
        .filter(|a| a.to_lowercase().contains("audit") || a.to_lowercase().contains("sacl"))
        .count();
    assert_eq!(
        n, 1,
        "un seul avertissement attendu : {:?}",
        r.avertissements
    );
    assert!(b.d.join("a.txt").exists() && b.d.join("b.txt").exists());
}

#[test]
fn proprietaire_copie_sous_elevation() {
    if !admin_ci() {
        return;
    }
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let mut p = b.profil(Mode::Sauvegarde);
    p.securite.copier = true;
    p.securite.comparer = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let tout = Composants {
        proprietaire: true,
        groupe: true,
        dacl: true,
        sacl: false,
    };
    let eg = securite::empreinte(&b.g.join("a.txt"), tout).unwrap();
    let ed = securite::empreinte(&b.d.join("a.txt"), tout).unwrap();
    assert_eq!(eg, ed);
}

#[test]
fn attribut_lecture_seule_lu_et_modifie() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a");
    let f = b.g.join("a.txt");
    let avant = securite::lire_attributs(&f).unwrap();
    assert_eq!(avant & securite::ATTRIBUT_LECTURE_SEULE, 0);
    let apres = securite::modifier_attributs(&f, securite::ATTRIBUT_LECTURE_SEULE, 0).unwrap();
    assert_ne!(apres & securite::ATTRIBUT_LECTURE_SEULE, 0);
    securite::modifier_attributs(&f, 0, securite::ATTRIBUT_LECTURE_SEULE).unwrap();
    assert_eq!(
        securite::lire_attributs(&f).unwrap() & securite::ATTRIBUT_LECTURE_SEULE,
        0
    );
}

// ------------------------------------------------------ liens symboliques

/// Une cible relative écrite avec `/` (`../externe`) doit être résolue :
/// Windows n'accepte que `\` dans la cible stockée.
#[test]
fn lien_symbolique_relatif_avec_barre_oblique_est_resolu() {
    if !admin_ci() {
        return;
    }
    let b = banc();
    ecrire(&b.ext, "x.txt", "x");
    let ld = b.g.join("ld");
    creer_lien("../externe", &ld, NatureLien::SymboliqueDossier).unwrap();
    assert_eq!(fs::read_to_string(ld.join("x.txt")).unwrap(), "x");
    ecrire(&b.g, "a.txt", "a");
    let lf = b.g.join("lf");
    creer_lien("./a.txt", &lf, NatureLien::SymboliqueFichier).unwrap();
    assert_eq!(fs::read_to_string(&lf).unwrap(), "a");
}
