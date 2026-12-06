//! Scénarios de bout en bout du lot B : décisions, comparaison par contenu,
//! résolution des conflits et garde-fous optionnels.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_core::profil::{DecisionDeuxCotes, DecisionUnCote, ResolutionConflit};
use syncrust_core::{
    lancer, planifier, scanner, scanner_profil, Action, Attributs, Filtre, Mode, Profil, Rapport,
};
use tempfile::TempDir;

const T0: i64 = 1_700_000_000;
const JOUR: i64 = 86_400;

struct Banc {
    _tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    etat: PathBuf,
    journaux: PathBuf,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    let d = tmp.path().join("droite");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    Banc {
        etat: tmp.path().join("etat"),
        journaux: tmp.path().join("journaux"),
        g,
        d,
        _tmp: tmp,
    }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("essai", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.etat.clone());
        p
    }
    fn lancer(&self, p: &Profil) -> Rapport {
        lancer(p, false, &self.journaux).unwrap()
    }
}

fn fixer_mtime(p: &Path, secs: i64) {
    let t = UNIX_EPOCH + Duration::from_secs(secs as u64);
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn mtime_secs(m: &fs::Metadata) -> i64 {
    match m.modified().unwrap().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fixer_mtime(&p, mtime);
}

fn lire(racine: &Path, rel: &str) -> String {
    fs::read_to_string(racine.join(rel)).unwrap()
}

fn existe(racine: &Path, rel: &str) -> bool {
    racine.join(rel).exists()
}

fn maintenant() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Liste triée de tous les éléments d'un arbre avec taille et date.
fn instantane(racine: &Path) -> Vec<(String, u64, i64)> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<(String, u64, i64)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, m.len(), mtime_secs(&m)));
            if m.is_dir() {
                rec(base, &e.path(), out);
            }
        }
    }
    let mut v = Vec::new();
    rec(racine, racine, &mut v);
    v.sort();
    v
}

/// Lance une sauvegarde avec la décision `deux_cotes` sur un fichier `f`
/// (gauche : contenu et date ; droite : contenu et date) et rend (gauche, droite).
fn deux_cotes(
    decision: DecisionDeuxCotes,
    mode: Mode,
    g: (&str, i64),
    d: (&str, i64),
) -> (String, String) {
    let b = banc();
    ecrire(&b.g, "f.txt", g.0, g.1);
    ecrire(&b.d, "f.txt", d.0, d.1);
    let mut p = b.profil(mode);
    p.decisions.deux_cotes = Some(decision);
    let r = b.lancer(&p);
    assert!(r.abandon.is_none() && r.erreurs.is_empty());
    (lire(&b.g, "f.txt"), lire(&b.d, "f.txt"))
}

fn paire(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

// ---------------------------------------------------------------- deux_cotes

#[test]
fn deux_cotes_gauche_ecrase() {
    use DecisionDeuxCotes::GaucheEcrase;
    // même si la droite est plus récente
    assert_eq!(
        deux_cotes(
            GaucheEcrase,
            Mode::Sauvegarde,
            ("gg", T0),
            ("dddd", T0 + 500)
        ),
        paire("gg", "gg")
    );
}

#[test]
fn deux_cotes_droite_ecrase() {
    use DecisionDeuxCotes::DroiteEcrase;
    assert_eq!(
        deux_cotes(
            DroiteEcrase,
            Mode::Sauvegarde,
            ("gg", T0 + 500),
            ("dddd", T0)
        ),
        paire("dddd", "dddd")
    );
}

#[test]
fn deux_cotes_plus_recent() {
    use DecisionDeuxCotes::PlusRecent;
    let m = Mode::Sauvegarde;
    assert_eq!(
        deux_cotes(PlusRecent, m, ("gg", T0 + 500), ("dddd", T0)),
        paire("gg", "gg")
    );
    assert_eq!(
        deux_cotes(PlusRecent, m, ("gg", T0), ("dddd", T0 + 500)),
        paire("dddd", "dddd")
    );
    // dates égales à la tolérance près : rien
    assert_eq!(
        deux_cotes(PlusRecent, m, ("gg", T0), ("dddd", T0 + 1)),
        paire("gg", "dddd")
    );
}

#[test]
fn deux_cotes_plus_ancien() {
    use DecisionDeuxCotes::PlusAncien;
    let m = Mode::Sauvegarde;
    assert_eq!(
        deux_cotes(PlusAncien, m, ("gg", T0 + 500), ("dddd", T0)),
        paire("dddd", "dddd")
    );
    assert_eq!(
        deux_cotes(PlusAncien, m, ("gg", T0), ("dddd", T0 + 500)),
        paire("gg", "gg")
    );
    assert_eq!(
        deux_cotes(PlusAncien, m, ("gg", T0), ("dddd", T0 + 2)),
        paire("gg", "dddd")
    );
}

#[test]
fn deux_cotes_plus_grand() {
    use DecisionDeuxCotes::PlusGrand;
    let m = Mode::Sauvegarde;
    assert_eq!(
        deux_cotes(PlusGrand, m, ("gggg", T0), ("dd", T0 + 500)),
        paire("gggg", "gggg")
    );
    assert_eq!(
        deux_cotes(PlusGrand, m, ("gg", T0 + 500), ("dddd", T0)),
        paire("dddd", "dddd")
    );
    // tailles égales, dates différentes : rien
    assert_eq!(
        deux_cotes(PlusGrand, m, ("gg", T0), ("dd", T0 + 500)),
        paire("gg", "dd")
    );
}

#[test]
fn deux_cotes_plus_petit() {
    use DecisionDeuxCotes::PlusPetit;
    let m = Mode::Sauvegarde;
    assert_eq!(
        deux_cotes(PlusPetit, m, ("gggg", T0), ("dd", T0 + 500)),
        paire("dd", "dd")
    );
    assert_eq!(
        deux_cotes(PlusPetit, m, ("gg", T0 + 500), ("dddd", T0)),
        paire("gg", "gg")
    );
    assert_eq!(
        deux_cotes(PlusPetit, m, ("gg", T0), ("dd", T0 + 500)),
        paire("gg", "dd")
    );
}

#[test]
fn deux_cotes_rien() {
    assert_eq!(
        deux_cotes(
            DecisionDeuxCotes::Rien,
            Mode::Sauvegarde,
            ("gg", T0),
            ("dddd", T0 + 500)
        ),
        paire("gg", "dddd")
    );
}

#[test]
fn deux_cotes_valable_aussi_en_miroir() {
    assert_eq!(
        deux_cotes(
            DecisionDeuxCotes::PlusRecent,
            Mode::Miroir,
            ("gg", T0),
            ("dddd", T0 + 500)
        ),
        paire("dddd", "dddd")
    );
}

// ------------------------------------------------- seulement_gauche / droite

#[test]
fn seulement_gauche_copier_est_le_defaut_et_cree_les_dossiers() {
    let b = banc();
    ecrire(&b.g, "a/b/c.txt", "x", T0);
    fs::create_dir_all(b.g.join("vide")).unwrap();
    let p = b.profil(Mode::Sauvegarde);
    b.lancer(&p);
    assert_eq!(lire(&b.d, "a/b/c.txt"), "x");
    assert!(b.d.join("vide").is_dir());
}

#[test]
fn seulement_gauche_supprimer() {
    let b = banc();
    ecrire(&b.g, "seul.txt", "x", T0);
    ecrire(&b.g, "commun.txt", "c", T0);
    ecrire(&b.d, "commun.txt", "c", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_gauche = Some(DecisionUnCote::Supprimer);
    let r = b.lancer(&p);
    assert!(!existe(&b.g, "seul.txt"));
    assert!(!existe(&b.d, "seul.txt"));
    assert!(existe(&b.g, "commun.txt"));
    assert_eq!(r.suppressions, 1);
}

#[test]
fn seulement_gauche_rien() {
    let b = banc();
    ecrire(&b.g, "seul.txt", "x", T0);
    ecrire(&b.g, "rep/f.txt", "y", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_gauche = Some(DecisionUnCote::Rien);
    b.lancer(&p);
    assert!(instantane(&b.d).is_empty());
    assert!(existe(&b.g, "seul.txt"));
}

#[test]
fn seulement_droite_copier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    ecrire(&b.d, "rep/f.txt", "f", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_droite = Some(DecisionUnCote::Copier);
    b.lancer(&p);
    assert_eq!(lire(&b.g, "orphelin.txt"), "o");
    assert_eq!(lire(&b.g, "rep/f.txt"), "f");
}

#[test]
fn seulement_droite_supprimer_en_sauvegarde() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    ecrire(&b.d, "rep/f.txt", "f", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_droite = Some(DecisionUnCote::Supprimer);
    let r = b.lancer(&p);
    assert!(!existe(&b.d, "orphelin.txt"));
    assert!(!existe(&b.d, "rep"));
    assert_eq!(r.suppressions, 3);
}

#[test]
fn seulement_droite_rien_en_miroir() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    let mut p = b.profil(Mode::Miroir);
    p.decisions.seulement_droite = Some(DecisionUnCote::Rien);
    let r = b.lancer(&p);
    assert_eq!(lire(&b.d, "orphelin.txt"), "o");
    assert_eq!(r.suppressions, 0);
}

#[test]
fn seulement_droite_defauts_sauvegarde_rien_miroir_supprimer() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    b.lancer(&b.profil(Mode::Sauvegarde));
    assert!(existe(&b.d, "orphelin.txt"));
    b.lancer(&b.profil(Mode::Miroir));
    assert!(!existe(&b.d, "orphelin.txt"));
}

// ----------------------------------------------------- delai_suppression_jours

#[test]
fn delai_suppression_fichier_recent_garde_ancien_supprime() {
    let b = banc();
    let now = maintenant();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "vieux.txt", "v", now - 40 * JOUR);
    ecrire(&b.d, "recent.txt", "r", now - 5 * JOUR);
    let mut p = b.profil(Mode::Miroir);
    p.decisions.delai_suppression_jours = 30;
    let r = b.lancer(&p);
    assert!(!existe(&b.d, "vieux.txt"));
    assert_eq!(lire(&b.d, "recent.txt"), "r");
    assert_eq!(r.suppressions, 1);
}

#[test]
fn delai_suppression_zero_est_immediat() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "tout_neuf.txt", "n", maintenant());
    b.lancer(&b.profil(Mode::Miroir));
    assert!(!existe(&b.d, "tout_neuf.txt"));
}

#[test]
fn delai_suppression_dossier_supprime_seulement_sil_est_vide_apres_plan() {
    let b = banc();
    let now = maintenant();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    // tout est ancien : le dossier disparaît
    ecrire(&b.d, "ancien/x.txt", "x", now - 40 * JOUR);
    ecrire(&b.d, "ancien/sous/y.txt", "y", now - 40 * JOUR);
    // un fichier récent retient le dossier et ses parents
    ecrire(&b.d, "mixte/vieux.txt", "v", now - 40 * JOUR);
    ecrire(&b.d, "mixte/profond/recent.txt", "r", now - JOUR);
    let mut p = b.profil(Mode::Miroir);
    p.decisions.delai_suppression_jours = 30;
    let r = b.lancer(&p);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(!existe(&b.d, "ancien"));
    assert!(!existe(&b.d, "mixte/vieux.txt"));
    assert!(existe(&b.d, "mixte/profond/recent.txt"));
    assert!(b.d.join("mixte/profond").is_dir());
}

#[test]
fn delai_suppression_sans_effet_sur_la_gauche_via_decision_supprimer() {
    let b = banc();
    let now = maintenant();
    ecrire(&b.g, "ancien.txt", "a", now - 60 * JOUR);
    ecrire(&b.g, "recent.txt", "r", now - 2 * JOUR);
    ecrire(&b.g, "commun.txt", "c", T0);
    ecrire(&b.d, "commun.txt", "c", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_gauche = Some(DecisionUnCote::Supprimer);
    p.decisions.delai_suppression_jours = 30;
    b.lancer(&p);
    assert!(!existe(&b.g, "ancien.txt"));
    assert!(existe(&b.g, "recent.txt"));
}

// ------------------------------------------------- ne_pas_remplacer_par_vide

#[test]
fn ne_pas_remplacer_par_vide_en_sauvegarde() {
    let b = banc();
    ecrire(&b.g, "f.txt", "", T0 + 500);
    ecrire(&b.d, "f.txt", "précieux", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.ne_pas_remplacer_par_vide = true;
    let r = b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "précieux");
    assert_eq!(r.copies, 0);
    // sans l'option, le vide écrase
    p.decisions.ne_pas_remplacer_par_vide = false;
    b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "");
}

#[test]
fn ne_pas_remplacer_par_vide_en_miroir() {
    let b = banc();
    ecrire(&b.g, "f.txt", "", T0 + 500);
    ecrire(&b.d, "f.txt", "précieux", T0);
    let mut p = b.profil(Mode::Miroir);
    p.decisions.ne_pas_remplacer_par_vide = true;
    b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "précieux");
}

#[test]
fn ne_pas_remplacer_par_vide_en_synchro_dans_les_deux_sens() {
    let b = banc();
    // gauche vide plus récente ; droite vide plus récente
    ecrire(&b.g, "a.txt", "", T0 + 500);
    ecrire(&b.d, "a.txt", "contenu a", T0);
    ecrire(&b.g, "b.txt", "contenu b", T0);
    ecrire(&b.d, "b.txt", "", T0 + 500);
    let mut p = b.profil(Mode::Synchro);
    p.decisions.ne_pas_remplacer_par_vide = true;
    b.lancer(&p);
    assert_eq!(lire(&b.d, "a.txt"), "contenu a");
    assert_eq!(lire(&b.g, "a.txt"), "");
    assert_eq!(lire(&b.g, "b.txt"), "contenu b");
    assert_eq!(lire(&b.d, "b.txt"), "");
}

#[test]
fn ne_pas_remplacer_par_vide_avertit_dans_le_plan_et_laisse_creer_un_vide() {
    let b = banc();
    ecrire(&b.g, "f.txt", "", T0 + 500);
    ecrire(&b.d, "f.txt", "x", T0);
    ecrire(&b.g, "nouveau_vide.txt", "", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.ne_pas_remplacer_par_vide = true;
    let (g, d) = scanner_profil(&p).unwrap();
    let plan = planifier(&p, &g, &d, None);
    assert_eq!(
        plan.actions,
        vec![Action::CopierGaucheVersDroite("nouveau_vide.txt".into())]
    );
    assert_eq!(plan.avertissements.len(), 1);
    assert!(plan.avertissements[0].contains("f.txt"));
}

#[test]
fn ne_pas_remplacer_par_vide_vaut_aussi_pour_un_conflit_resolu() {
    let b = banc();
    ecrire(&b.g, "f.txt", "", T0 + 500);
    ecrire(&b.d, "f.txt", "x", T0);
    let mut p = b.profil(Mode::Synchro);
    p.decisions.ne_pas_remplacer_par_vide = true;
    p.decisions.conflit = ResolutionConflit::Gauche;
    b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "x");
}

// -------------------------------------------------------------- methode_lente

fn banc_contenu_different() -> Banc {
    let b = banc();
    ecrire(&b.g, "f.txt", "abcdef", T0);
    ecrire(&b.d, "f.txt", "abcdeg", T0);
    b
}

#[test]
fn methode_lente_absente_ne_voit_pas_la_difference() {
    let b = banc_contenu_different();
    let r = b.lancer(&b.profil(Mode::Sauvegarde));
    assert_eq!(lire(&b.d, "f.txt"), "abcdeg");
    assert_eq!(r.copies, 0);
}

#[test]
fn methode_lente_detecte_et_copie_en_sauvegarde() {
    let b = banc_contenu_different();
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.methode_lente = true;
    let r = b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "abcdef");
    assert_eq!(r.copies, 1);
}

#[test]
fn methode_lente_identique_ne_copie_rien() {
    let b = banc();
    ecrire(&b.g, "f.txt", "abcdef", T0);
    ecrire(&b.d, "f.txt", "abcdef", T0 + 1);
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.methode_lente = true;
    assert_eq!(b.lancer(&p).copies, 0);
}

#[test]
fn methode_lente_dates_egales_donc_plus_recent_ne_fait_rien() {
    let b = banc_contenu_different();
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.methode_lente = true;
    p.decisions.deux_cotes = Some(DecisionDeuxCotes::PlusRecent);
    b.lancer(&p);
    assert_eq!(lire(&b.d, "f.txt"), "abcdeg");
}

#[test]
fn methode_lente_en_synchro_est_un_conflit() {
    let b = banc_contenu_different();
    let mut p = b.profil(Mode::Synchro);
    p.decisions.methode_lente = true;
    let r = b.lancer(&p);
    assert_eq!(r.conflits.len(), 1);
    assert!(r.conflits[0].contains("Contenu différent"));
    assert_eq!(lire(&b.g, "f.txt"), "abcdef");
    assert_eq!(lire(&b.d, "f.txt"), "abcdeg");
}

#[test]
fn methode_lente_en_synchro_sans_option_aucun_conflit() {
    let b = banc_contenu_different();
    let r = b.lancer(&b.profil(Mode::Synchro));
    assert!(r.conflits.is_empty());
}

#[test]
fn methode_lente_fichier_illisible_considere_identique_avec_avertissement() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.methode_lente = true;
    // Entrées issues d'un autre dossier : les racines du profil sont vides,
    // donc le contenu des fichiers est illisible.
    let ailleurs = tempfile::tempdir().unwrap();
    ecrire(ailleurs.path(), "f.txt", "x", T0);
    let g = scanner(ailleurs.path(), &Filtre::aucun(), &Attributs::default()).unwrap();
    let d = g.clone();
    let plan = planifier(&p, &g, &d, None);
    assert!(plan.actions.is_empty());
    assert_eq!(plan.avertissements.len(), 1);
}

// ------------------------------------------------------------ decisions.conflit

fn banc_conflit_taille() -> Banc {
    let b = banc();
    ecrire(&b.g, "f.txt", "gauche", T0);
    ecrire(&b.d, "f.txt", "droite!!", T0 + 1);
    b
}

#[test]
fn conflit_signaler_par_defaut() {
    let b = banc_conflit_taille();
    let r = b.lancer(&b.profil(Mode::Synchro));
    assert_eq!(r.conflits.len(), 1);
    assert_eq!(lire(&b.g, "f.txt"), "gauche");
    assert_eq!(lire(&b.d, "f.txt"), "droite!!");
}

#[test]
fn conflit_gauche() {
    let b = banc_conflit_taille();
    let mut p = b.profil(Mode::Synchro);
    p.decisions.conflit = ResolutionConflit::Gauche;
    let r = b.lancer(&p);
    assert!(r.conflits.is_empty());
    assert_eq!(lire(&b.d, "f.txt"), "gauche");
}

#[test]
fn conflit_droite() {
    let b = banc_conflit_taille();
    let mut p = b.profil(Mode::Synchro);
    p.decisions.conflit = ResolutionConflit::Droite;
    let r = b.lancer(&p);
    assert!(r.conflits.is_empty());
    assert_eq!(lire(&b.g, "f.txt"), "droite!!");
}

#[test]
fn conflit_plus_recent_dates_egales_reste_un_conflit() {
    let b = banc_conflit_taille();
    let mut p = b.profil(Mode::Synchro);
    p.decisions.conflit = ResolutionConflit::PlusRecent;
    let r = b.lancer(&p);
    assert_eq!(r.conflits.len(), 1);
    assert_eq!(lire(&b.g, "f.txt"), "gauche");
}

#[test]
fn conflit_plus_recent_modifie_des_deux_cotes() {
    let b = banc();
    ecrire(&b.g, "f.txt", "v0", T0);
    ecrire(&b.d, "f.txt", "v0", T0);
    let mut p = b.profil(Mode::Synchro);
    p.decisions.conflit = ResolutionConflit::PlusRecent;
    b.lancer(&p); // établit l'état de base
    ecrire(&b.g, "f.txt", "version gauche", T0 + 1000);
    ecrire(&b.d, "f.txt", "version droite plus longue", T0 + 2000);
    let r = b.lancer(&p);
    assert!(r.conflits.is_empty(), "{:?}", r.conflits);
    assert_eq!(lire(&b.g, "f.txt"), "version droite plus longue");
    // même scénario sans résolution : conflit
    ecrire(&b.g, "f.txt", "encore autre", T0 + 3000);
    ecrire(&b.d, "f.txt", "et encore une autre", T0 + 4000);
    p.decisions.conflit = ResolutionConflit::Signaler;
    assert_eq!(b.lancer(&p).conflits.len(), 1);
}

#[test]
fn conflit_fichier_contre_dossier_jamais_resolu() {
    let b = banc();
    ecrire(&b.g, "x", "fichier", T0);
    fs::create_dir_all(b.d.join("x")).unwrap();
    let mut p = b.profil(Mode::Synchro);
    p.decisions.conflit = ResolutionConflit::Gauche;
    let r = b.lancer(&p);
    assert_eq!(r.conflits.len(), 1);
    assert!(b.d.join("x").is_dir());
}

// ------------------------------------------------------- garde-fous optionnels

/// Lance et vérifie qu'il y a abandon, que le message contient `attendu` et
/// que rien n'a changé sur le disque.
fn assert_abandon(b: &Banc, p: &Profil, attendu: &str) {
    let avant = (instantane(&b.g), instantane(&b.d));
    let r = b.lancer(p);
    let msg = r.abandon.clone().expect("abandon attendu");
    assert!(msg.contains(attendu), "{msg}");
    assert_eq!(r.copies + r.suppressions + r.dossiers_crees, 0);
    assert_eq!((instantane(&b.g), instantane(&b.d)), avant);
}

#[test]
fn garde_suppression_gauche() {
    let b = banc();
    for n in ["s1", "s2"] {
        ecrire(&b.g, n, "x", T0);
    }
    for n in ["c1", "c2"] {
        ecrire(&b.g, n, "x", T0);
        ecrire(&b.d, n, "x", T0);
    }
    let mut p = b.profil(Mode::Sauvegarde);
    p.decisions.seulement_gauche = Some(DecisionUnCote::Supprimer);
    p.garde.suppression_gauche_pct = Some(40);
    assert_abandon(&b, &p, "supprimés à gauche (2 sur 4, seuil 40 %)");
    // 50 % exactement : toléré
    p.garde.suppression_gauche_pct = Some(50);
    let r = b.lancer(&p);
    assert!(r.abandon.is_none());
    assert_eq!(r.suppressions, 2);
}

#[test]
fn garde_suppression_droite() {
    let b = banc();
    ecrire(&b.g, "c", "x", T0);
    ecrire(&b.d, "c", "x", T0);
    for n in ["o1", "o2", "o3"] {
        ecrire(&b.d, n, "x", T0);
    }
    let mut p = b.profil(Mode::Miroir);
    p.garde.suppression_droite_pct = Some(50);
    assert_abandon(&b, &p, "supprimés à droite (3 sur 4, seuil 50 %)");
}

fn banc_quatre_communs_trois_differents(gauche_recente: bool) -> Banc {
    let b = banc();
    for (i, n) in ["a", "b", "c", "d"].iter().enumerate() {
        ecrire(&b.g, n, "meme", T0);
        ecrire(&b.d, n, "meme", T0);
        if i < 3 {
            let (tg, td) = if gauche_recente {
                (T0 + 500, T0)
            } else {
                (T0, T0 + 500)
            };
            ecrire(&b.g, n, "gauche", tg);
            ecrire(&b.d, n, "droite!", td);
        }
    }
    b
}

#[test]
fn garde_remplacement_droite() {
    let b = banc_quatre_communs_trois_differents(true);
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.remplacement_droite_pct = Some(50);
    assert_abandon(&b, &p, "remplacés à droite (3 sur 4, seuil 50 %)");
    p.garde.remplacement_droite_pct = Some(75);
    assert!(b.lancer(&p).abandon.is_none());
}

#[test]
fn garde_remplacement_gauche() {
    let b = banc_quatre_communs_trois_differents(false);
    let mut p = b.profil(Mode::Synchro);
    p.garde.remplacement_gauche_pct = Some(50);
    assert_abandon(&b, &p, "remplacés à gauche (3 sur 4, seuil 50 %)");
}

#[test]
fn garde_copie() {
    let b = banc();
    for n in ["a", "b", "c", "d"] {
        ecrire(&b.g, n, "x", T0);
    }
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.copie_pct = Some(100);
    assert_abandon(&b, &p, "copiés (4 sur 4, seuil 100 %)");
    // un fichier déjà présent des deux côtés fait passer sous 100 %
    ecrire(&b.d, "a", "x", T0);
    assert!(b.lancer(&p).abandon.is_none());
}

#[test]
fn garde_zero_alerte_des_le_premier_cas() {
    let b = banc();
    ecrire(&b.g, "a", "x", T0);
    ecrire(&b.g, "b", "x", T0);
    ecrire(&b.g, "c", "x", T0);
    ecrire(&b.d, "b", "x", T0);
    ecrire(&b.d, "c", "x", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.copie_pct = Some(0);
    assert_abandon(&b, &p, "seuil 0 %");
    // rien à copier : pas d'alerte
    ecrire(&b.d, "a", "x", T0);
    assert!(b.lancer(&p).abandon.is_none());
}

#[test]
fn garde_principal_inchange() {
    let b = banc();
    ecrire(&b.d, "a", "x", T0);
    let r = b.lancer(&b.profil(Mode::Miroir));
    assert!(r
        .abandon
        .unwrap()
        .contains("Trop de fichiers seront supprimés (1 sur 1, seuil 100 %)"));
    assert!(existe(&b.d, "a"));
}

// ---------------------------------------------------------------- simulation

#[test]
fn simulation_n_ecrit_rien_avec_toutes_les_decisions() {
    let b = banc();
    ecrire(&b.g, "a.txt", "gauche", T0);
    ecrire(&b.d, "a.txt", "droite!", T0 + 500);
    ecrire(&b.g, "rep/b.txt", "b", T0);
    ecrire(&b.d, "orphelin.txt", "o", T0);
    ecrire(&b.d, "vide_g.txt", "plein", T0);
    ecrire(&b.g, "vide_g.txt", "", T0 + 9);
    let mut p = b.profil(Mode::Miroir);
    p.decisions.deux_cotes = Some(DecisionDeuxCotes::PlusRecent);
    p.decisions.methode_lente = true;
    p.decisions.ne_pas_remplacer_par_vide = true;
    let avant = (instantane(&b.g), instantane(&b.d));
    let r = lancer(&p, true, &b.journaux).unwrap();
    assert!(r.simulation);
    assert!(r.copies >= 1);
    assert_eq!((instantane(&b.g), instantane(&b.d)), avant);
    assert!(!b.etat.exists());
}
