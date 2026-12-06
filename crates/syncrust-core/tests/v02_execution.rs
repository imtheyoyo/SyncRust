//! Lot C v0.2 : vérification après copie, versions, programmes avant/après, max_erreurs.

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::executer::executer_avec_copieur;
use syncrust_core::profil::{EmplacementVersions, QuandApres, QuandVersionner};
use syncrust_core::{code_retour, lancer, Action, Journal, Mode, Plan, Profil, Programme, Rapport};
use tempfile::TempDir;

const T0: i64 = 1_700_000_000;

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
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer(p, simulation, &self.journaux).unwrap()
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

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fixer_mtime(&p, mtime);
}

fn lire(racine: &Path, rel: &str) -> String {
    fs::read_to_string(racine.join(rel)).unwrap()
}

/// Noms des éléments d'un dossier, triés (vide s'il n'existe pas).
fn noms(dossier: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dossier)
        .map(|l| {
            l.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Tous les fichiers (chemins relatifs, contenu) d'un arbre, `.syncrust.tmp` compris.
fn arbre(racine: &Path) -> Vec<(String, String)> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if e.path().is_dir() {
                out.push((format!("{rel}/"), String::new()));
                rec(base, &e.path(), out);
            } else {
                out.push((rel, fs::read_to_string(e.path()).unwrap_or_default()));
            }
        }
    }
    let mut v = Vec::new();
    rec(racine, racine, &mut v);
    v.sort();
    v
}

fn est_version_de(nom: &str, radical: &str, ext: &str) -> bool {
    nom.starts_with(&format!("{radical} [")) && nom.ends_with(&format!("s]{ext}"))
}

/// Copieur qui copie puis altère la destination pour les `n` premiers appels
/// (`None` : toujours).
fn copieur_corrompu(
    n: Option<usize>,
    appels: &Cell<usize>,
) -> impl Fn(&Path, &Path) -> io::Result<u64> + '_ {
    move |src, dst| {
        let octets = fs::copy(src, dst)?;
        let rang = appels.get();
        appels.set(rang + 1);
        if n.is_none() || n.is_some_and(|n| rang < n) {
            fs::write(dst, b"CORROMPU")?;
        }
        Ok(octets)
    }
}

fn plan_copies(chemins: &[&str]) -> Plan {
    Plan {
        actions: chemins
            .iter()
            .map(|c| Action::CopierGaucheVersDroite(c.to_string()))
            .collect(),
        ..Plan::default()
    }
}

// ---------------------------------------------------------------- vérification

#[test]
fn verification_fichier_correct_est_copie_sans_reste() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu correct", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.copie.verifier = true;
    p.copie.pause_s = 0;
    let r = b.lancer(&p, false);
    assert_eq!(lire(&b.d, "a.txt"), "contenu correct");
    assert_eq!(r.copies, 1);
    assert_eq!(r.verifications_echouees, 0);
    assert_eq!(code_retour(&r), 0);
    assert_eq!(noms(&b.d), vec!["a.txt"]);
}

#[test]
fn verification_corruption_persistante_reessaie_puis_erreur() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau contenu", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.copie.verifier = true;
    p.copie.essais = 2;
    p.copie.pause_s = 0;
    let appels = Cell::new(0);
    let copieur = copieur_corrompu(None, &appels);
    let r = executer_avec_copieur(
        &p,
        &plan_copies(&["a.txt"]),
        false,
        &mut Journal::new(),
        &copieur,
    );
    assert_eq!(appels.get(), 3, "1 copie + 2 nouvelles tentatives");
    assert_eq!(r.copies, 0);
    assert_eq!(r.verifications_echouees, 1);
    assert_eq!(r.erreurs.len(), 1);
    assert_eq!(code_retour(&r), 2);
    // Destination d'origine intacte, aucun temporaire.
    assert_eq!(lire(&b.d, "a.txt"), "ancien");
    assert_eq!(noms(&b.d), vec!["a.txt"]);
}

#[test]
fn verification_corruption_transitoire_reussit_au_second_essai() {
    let b = banc();
    ecrire(&b.g, "a.txt", "bon contenu", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.copie.verifier = true;
    p.copie.essais = 1;
    p.copie.pause_s = 0;
    let appels = Cell::new(0);
    let copieur = copieur_corrompu(Some(1), &appels);
    let r = executer_avec_copieur(
        &p,
        &plan_copies(&["a.txt"]),
        false,
        &mut Journal::new(),
        &copieur,
    );
    assert_eq!(appels.get(), 2);
    assert_eq!(r.copies, 1);
    assert_eq!(r.verifications_echouees, 0);
    assert!(r.erreurs.is_empty());
    assert_eq!(lire(&b.d, "a.txt"), "bon contenu");
    assert_eq!(noms(&b.d), vec!["a.txt"]);
}

#[test]
fn sans_verification_la_corruption_n_est_pas_detectee() {
    let b = banc();
    ecrire(&b.g, "a.txt", "bon contenu", T0);
    let p = b.profil(Mode::Sauvegarde);
    let appels = Cell::new(0);
    let copieur = copieur_corrompu(None, &appels);
    let r = executer_avec_copieur(
        &p,
        &plan_copies(&["a.txt"]),
        false,
        &mut Journal::new(),
        &copieur,
    );
    assert_eq!(appels.get(), 1);
    assert_eq!(r.copies, 1);
}

#[test]
fn verification_echouee_sur_remplacement_conserve_destination_et_aucune_version() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau contenu", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.copie.verifier = true;
    p.copie.essais = 0;
    p.copie.pause_s = 0;
    p.versions.droite = true;
    let appels = Cell::new(0);
    let copieur = copieur_corrompu(None, &appels);
    let r = executer_avec_copieur(
        &p,
        &plan_copies(&["a.txt"]),
        false,
        &mut Journal::new(),
        &copieur,
    );
    assert_eq!(r.verifications_echouees, 1);
    assert_eq!(lire(&b.d, "a.txt"), "ancien");
    assert_eq!(noms(&b.d), vec!["a.txt"], "ni temporaire ni $SRV$");
    assert_eq!(r.versions_creees, 0);
}

// -------------------------------------------------------------------- versions

#[test]
fn remplacement_cree_une_version_par_dossier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau contenu", T0);
    ecrire(&b.g, "sous/b.txt", "autre nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien A", T0 - 100);
    ecrire(&b.d, "sous/b.txt", "ancien B", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.droite = true;
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 2);
    assert_eq!(r.versions_creees, 2);
    assert!(r.erreurs.is_empty());
    assert_eq!(lire(&b.d, "a.txt"), "nouveau contenu");
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 1);
    assert!(est_version_de(&v[0], "a", ".txt"), "{v:?}");
    assert_eq!(lire(&b.d.join("$SRV$"), &v[0]), "ancien A");
    let vs = noms(&b.d.join("sous").join("$SRV$"));
    assert_eq!(vs.len(), 1);
    assert_eq!(lire(&b.d.join("sous").join("$SRV$"), &vs[0]), "ancien B");
    // Rien du côté gauche (non versionné).
    assert!(!b.g.join("$SRV$").exists());
}

#[test]
fn remplacement_cree_une_version_a_la_racine() {
    let b = banc();
    ecrire(&b.g, "sous/dossier/b.txt", "nouveau", T0);
    ecrire(&b.g, "c", "nouveau sans extension", T0);
    ecrire(&b.d, "sous/dossier/b.txt", "ancien B", T0 - 100);
    ecrire(&b.d, "c", "ancien C", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.droite = true;
    p.versions.emplacement = EmplacementVersions::Racine;
    let r = b.lancer(&p, false);
    assert_eq!(r.versions_creees, 2);
    let dossier = b.d.join("$SRV$").join("sous").join("dossier");
    let v = noms(&dossier);
    assert_eq!(v.len(), 1);
    assert!(est_version_de(&v[0], "b", ".txt"), "{v:?}");
    assert_eq!(lire(&dossier, &v[0]), "ancien B");
    let racine = noms(&b.d.join("$SRV$"));
    assert!(
        racine.iter().any(|n| est_version_de(n, "c", "")),
        "{racine:?}"
    );
    // Pas de $SRV$ dans les sous-dossiers en mode racine.
    assert!(!b.d.join("sous").join("$SRV$").exists());
}

#[test]
fn deux_versions_dans_la_meme_seconde_ont_un_suffixe() {
    let b = banc();
    let cfg = syncrust_core::Versions::default();
    let t = chrono_fixe();
    ecrire(&b.d, "a.txt", "1", T0);
    let v1 = syncrust_core::versions::creer_version(&b.d, "a.txt", &cfg, t).unwrap();
    ecrire(&b.d, "a.txt", "2", T0);
    let v2 = syncrust_core::versions::creer_version(&b.d, "a.txt", &cfg, t).unwrap();
    ecrire(&b.d, "a.txt", "3", T0);
    let v3 = syncrust_core::versions::creer_version(&b.d, "a.txt", &cfg, t).unwrap();
    assert!(v1.ends_with("a [2026-03-04 05h06m07s].txt"));
    assert!(v2.ends_with("a [2026-03-04 05h06m07s] (2).txt"));
    assert!(v3.ends_with("a [2026-03-04 05h06m07s] (3).txt"));
    assert_eq!(fs::read_to_string(v1).unwrap(), "1");
    assert_eq!(fs::read_to_string(v3).unwrap(), "3");
}

fn chrono_fixe() -> chrono::NaiveDateTime {
    chrono::NaiveDate::from_ymd_opt(2026, 3, 4)
        .unwrap()
        .and_hms_opt(5, 6, 7)
        .unwrap()
}

#[test]
fn suppression_miroir_cree_une_version_et_garde_le_dossier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.d, "a.txt", "a", T0);
    ecrire(&b.d, "orphelin.txt", "orphelin", T0);
    ecrire(&b.d, "vieux/dossier/y.txt", "y", T0);
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(code_retour(&r), 0);
    assert!(!b.d.join("orphelin.txt").exists());
    assert!(!b.d.join("vieux/dossier/y.txt").exists());
    assert_eq!(r.versions_creees, 2);
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 1);
    assert_eq!(lire(&b.d.join("$SRV$"), &v[0]), "orphelin");
    let vy = noms(&b.d.join("vieux/dossier/$SRV$"));
    assert_eq!(vy.len(), 1);
    assert!(est_version_de(&vy[0], "y", ".txt"));
    assert_eq!(lire(&b.d.join("vieux/dossier/$SRV$"), &vy[0]), "y");
}

#[test]
fn quand_remplace_ne_versionne_pas_les_suppressions() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    ecrire(&b.d, "orphelin.txt", "orphelin", T0);
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    p.versions.quand = QuandVersionner::Remplace;
    let r = b.lancer(&p, false);
    assert_eq!(r.versions_creees, 1);
    assert!(!b.d.join("orphelin.txt").exists());
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 1);
    assert!(est_version_de(&v[0], "a", ".txt"));
}

#[test]
fn quand_supprime_ne_versionne_pas_les_remplacements() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    ecrire(&b.d, "orphelin.txt", "orphelin", T0);
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    p.versions.quand = QuandVersionner::Supprime;
    let r = b.lancer(&p, false);
    assert_eq!(r.versions_creees, 1);
    assert_eq!(lire(&b.d, "a.txt"), "nouveau");
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 1);
    assert!(est_version_de(&v[0], "orphelin", ".txt"));
}

#[test]
fn exclusions_de_versions_respectees() {
    let b = banc();
    ecrire(&b.g, "a.tmp", "nouveau", T0);
    ecrire(&b.g, "b.txt", "nouveau", T0);
    ecrire(&b.d, "a.tmp", "ancien", T0 - 100);
    ecrire(&b.d, "b.txt", "ancien", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.droite = true;
    p.versions.exclusions = vec!["*.TMP".to_string()];
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 2);
    assert_eq!(r.versions_creees, 1);
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 1);
    assert!(est_version_de(&v[0], "b", ".txt"));
}

#[test]
fn cote_non_versionne_remplace_sans_version() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.gauche = true; // la destination est à droite : non versionnée
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert_eq!(r.versions_creees, 0);
    assert_eq!(noms(&b.d), vec!["a.txt"]);
}

#[test]
fn simulation_ne_deplace_rien() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    ecrire(&b.d, "orphelin.txt", "orphelin", T0);
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    let avant_g = arbre(&b.g);
    let avant_d = arbre(&b.d);
    let r = b.lancer(&p, true);
    assert!(r.simulation);
    assert_eq!(arbre(&b.g), avant_g);
    assert_eq!(arbre(&b.d), avant_d);
    // Compteur prévisionnel documenté : une version par fichier concerné.
    assert_eq!(r.versions_creees, 2);
}

#[test]
fn echec_de_mise_en_version_laisse_la_destination_intacte() {
    let b = banc();
    ecrire(&b.g, "a.txt", "nouveau", T0);
    ecrire(&b.g, "orphelin_g.txt", "x", T0);
    ecrire(&b.d, "a.txt", "ancien", T0 - 100);
    ecrire(&b.d, "orphelin.txt", "orphelin", T0);
    // Un fichier nommé $SRV$ empêche de créer le dossier de versions.
    ecrire(&b.d, "$SRV$", "bloque", T0);
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    let r = b.lancer(&p, false);
    assert!(!r.erreurs.is_empty());
    assert_eq!(lire(&b.d, "a.txt"), "ancien");
    assert_eq!(lire(&b.d, "orphelin.txt"), "orphelin");
    assert!(
        !noms(&b.d).iter().any(|n| n.ends_with(".syncrust.tmp")),
        "{:?}",
        noms(&b.d)
    );
}

#[test]
fn purge_max_versions_puis_max_jours() {
    use chrono::{Duration, NaiveDate};
    use syncrust_core::versions::{lister_versions, purger};
    let b = banc();
    let mut cfg = syncrust_core::Versions::default();
    let dossier = b.d.join("$SRV$");
    fs::create_dir_all(&dossier).unwrap();
    let maintenant = NaiveDate::from_ymd_opt(2026, 6, 30)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    // Cinq versions de a.txt, âgées de 1, 2, 3, 10 et 20 jours, + un intrus.
    for jours in [1, 2, 3, 10, 20] {
        let t = maintenant - Duration::days(jours);
        let nom = format!("a [{}].txt", t.format("%Y-%m-%d %Hh%Mm%Ss"));
        fs::write(dossier.join(nom), format!("{jours}")).unwrap();
    }
    fs::write(dossier.join("autre [2020-01-01 00h00m00s].txt"), "x").unwrap();
    fs::write(dossier.join("a.txt"), "pas une version").unwrap();

    // Illimité : rien de supprimé.
    assert_eq!(purger(&b.d, "a.txt", &cfg, maintenant).unwrap(), 0);
    assert_eq!(lister_versions(&b.d, "a.txt", &cfg).unwrap().len(), 5);

    // max_versions = 4 : la plus ancienne (20 jours) disparaît.
    cfg.max_versions = 4;
    assert_eq!(purger(&b.d, "a.txt", &cfg, maintenant).unwrap(), 1);
    // + max_jours = 5 : celle de 10 jours aussi ; on garde 1, 2 et 3 jours.
    cfg.max_jours = 5;
    assert_eq!(purger(&b.d, "a.txt", &cfg, maintenant).unwrap(), 1);
    let restantes = lister_versions(&b.d, "a.txt", &cfg).unwrap();
    assert_eq!(restantes.len(), 3);
    assert_eq!(restantes[0].date, maintenant - Duration::days(1));

    // max_versions = 1 : seule la plus récente reste.
    cfg.max_versions = 1;
    assert_eq!(purger(&b.d, "a.txt", &cfg, maintenant).unwrap(), 2);
    let restantes = lister_versions(&b.d, "a.txt", &cfg).unwrap();
    assert_eq!(restantes.len(), 1);
    assert_eq!(fs::read_to_string(&restantes[0].chemin).unwrap(), "1");
    // Les fichiers étrangers sont intacts.
    assert!(dossier.join("autre [2020-01-01 00h00m00s].txt").exists());
    assert!(dossier.join("a.txt").exists());
}

#[test]
fn execution_purge_les_versions_selon_max_versions() {
    let b = banc();
    let mut p = b.profil(Mode::Sauvegarde);
    p.versions.droite = true;
    p.versions.max_versions = 2;
    // Quatre remplacements successifs : au plus 2 versions conservées.
    ecrire(&b.d, "a.txt", "v0", T0 - 1000);
    for i in 1..=4 {
        ecrire(&b.g, "a.txt", &format!("version numero {i}"), T0 + i * 100);
        let r = b.lancer(&p, false);
        assert_eq!(r.versions_creees, 1);
        // Garantit des noms distincts même si les exécutions vont vite.
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    let v = noms(&b.d.join("$SRV$"));
    assert_eq!(v.len(), 2, "{v:?}");
}

// ------------------------------------------------------------------- programmes

fn prog_sortie(code: i32) -> Programme {
    #[cfg(windows)]
    let (commande, arguments) = ("cmd", vec!["/C".to_string(), format!("exit {code}")]);
    #[cfg(not(windows))]
    let (commande, arguments) = ("sh", vec!["-c".to_string(), format!("exit {code}")]);
    Programme {
        commande: commande.to_string(),
        arguments,
        ..Programme::default()
    }
}

/// Programme qui écrit « RUNRESULT PROFILEFAILED » dans `marqueur`.
fn prog_marqueur(marqueur: &Path) -> Programme {
    let m = marqueur.to_string_lossy().into_owned();
    #[cfg(windows)]
    let (commande, arguments) = (
        "cmd",
        vec![
            "/C".to_string(),
            // Espace avant `>` : sinon cmd lit « 1> » comme une redirection.
            format!("echo %SYNCRUST_RUNRESULT% %SYNCRUST_PROFILEFAILED% > {m}"),
        ],
    );
    #[cfg(not(windows))]
    let (commande, arguments) = (
        "sh",
        vec![
            "-c".to_string(),
            "echo \"$SYNCRUST_RUNRESULT $SYNCRUST_PROFILEFAILED\" > \"$0\"".to_string(),
            m,
        ],
    );
    Programme {
        commande: commande.to_string(),
        arguments,
        ..Programme::default()
    }
}

#[test]
fn avant_bloquant_abandonne_sans_rien_copier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    let mut avant = prog_sortie(3);
    avant.codes_acceptes = "0, 1, 10-50".to_string();
    p.programme_avant = Some(avant);
    let r = b.lancer(&p, false);
    assert!(r.abandon.is_some());
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.copies, 0);
    assert!(noms(&b.d).is_empty());
    assert!(r.journal.is_some_and(|j| j.exists()), "journal écrit");
}

#[test]
fn avant_code_accepte_continue() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    let mut avant = prog_sortie(3);
    avant.codes_acceptes = "0, 1, 3".to_string();
    p.programme_avant = Some(avant);
    let r = b.lancer(&p, false);
    assert_eq!(r.abandon, None);
    assert_eq!(r.copies, 1);
}

#[test]
fn avant_qui_ne_demarre_pas_abandonne_seulement_si_demande() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    p.programme_avant = Some(Programme {
        commande: "syncrust-programme-inexistant-xyz".to_string(),
        ..Programme::default()
    });
    let r = b.lancer(&p, false);
    assert_eq!(r.abandon, None);
    assert_eq!(r.copies, 1);
    assert_eq!(code_retour(&r), 1, "avertissement");
    assert!(!r.avertissements.is_empty());

    p.programme_avant.as_mut().unwrap().abandonner_si_echec = true;
    let b2 = banc();
    ecrire(&b2.g, "a.txt", "a", T0);
    let mut p2 = p.clone();
    p2.gauche = b2.g.clone();
    p2.droite = b2.d.clone();
    let r = b2.lancer(&p2, false);
    assert_eq!(code_retour(&r), 3);
    assert!(noms(&b2.d).is_empty());
}

#[test]
fn avant_delai_depasse_abandonne() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    #[cfg(windows)]
    let (commande, arguments) = (
        "ping",
        vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
    );
    #[cfg(not(windows))]
    let (commande, arguments) = ("sleep", vec!["30".to_string()]);
    p.programme_avant = Some(Programme {
        commande: commande.to_string(),
        arguments,
        delai_max_s: 1,
        ..Programme::default()
    });
    let debut = std::time::Instant::now();
    let r = b.lancer(&p, false);
    assert!(debut.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(code_retour(&r), 3);
    assert!(r.abandon.unwrap().contains("délai"));
    assert!(noms(&b.d).is_empty());
}

#[test]
fn programmes_non_executes_en_simulation_par_defaut() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let marqueur = b.tmp.path().join("marqueur.txt");
    let mut p = b.profil(Mode::Sauvegarde);
    let mut avant = prog_sortie(3);
    avant.codes_acceptes = "0".to_string();
    p.programme_avant = Some(avant);
    let mut apres = prog_marqueur(&marqueur);
    apres.quand = QuandApres::Toujours;
    p.programme_apres = Some(apres);

    let r = b.lancer(&p, true);
    assert_eq!(r.abandon, None, "« avant » ignoré en simulation");
    assert!(!marqueur.exists(), "« après » ignoré en simulation");

    // executer_en_simulation : l'avant bloque, l'après s'exécute.
    p.programme_avant.as_mut().unwrap().executer_en_simulation = true;
    p.programme_apres.as_mut().unwrap().executer_en_simulation = true;
    let r = b.lancer(&p, true);
    assert_eq!(code_retour(&r), 3);
    let contenu = String::from_utf8_lossy(&fs::read(&marqueur).unwrap()).into_owned();
    assert!(contenu.contains("Abandon"), "{contenu}");
    assert!(contenu.contains('1'), "{contenu}");
}

#[test]
fn apres_selon_quand() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let m_succes = b.tmp.path().join("succes.txt");
    let m_echec = b.tmp.path().join("echec.txt");

    // Exécution réussie : « succes » se lance, « echec » non.
    let mut p = b.profil(Mode::Sauvegarde);
    p.programme_apres = Some(prog_marqueur(&m_succes));
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0);
    let contenu = String::from_utf8_lossy(&fs::read(&m_succes).unwrap()).into_owned();
    assert!(
        contenu.contains("Succ") && contenu.contains('0'),
        "{contenu}"
    );

    let mut p = b.profil(Mode::Sauvegarde);
    let mut apres = prog_marqueur(&m_echec);
    apres.quand = QuandApres::Echec;
    p.programme_apres = Some(apres);
    b.lancer(&p, false);
    assert!(!m_echec.exists());

    // Abandon : « echec » se lance (variables Abandon / 1), pas « succes ».
    fs::remove_file(&m_succes).unwrap();
    let mut p = b.profil(Mode::Sauvegarde);
    let mut avant = prog_sortie(9);
    avant.codes_acceptes = "0".to_string();
    p.programme_avant = Some(avant);
    let mut apres = prog_marqueur(&m_echec);
    apres.quand = QuandApres::Echec;
    p.programme_apres = Some(apres);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 3);
    let contenu = String::from_utf8_lossy(&fs::read(&m_echec).unwrap()).into_owned();
    assert!(
        contenu.contains("Abandon") && contenu.contains('1'),
        "{contenu}"
    );

    let mut p = b.profil(Mode::Sauvegarde);
    let mut avant = prog_sortie(9);
    avant.codes_acceptes = "0".to_string();
    p.programme_avant = Some(avant);
    p.programme_apres = Some(prog_marqueur(&m_succes));
    b.lancer(&p, false);
    assert!(!m_succes.exists());
}

#[test]
fn echec_du_programme_apres_est_un_avertissement() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    let mut apres = prog_sortie(5);
    apres.quand = QuandApres::Toujours;
    p.programme_apres = Some(apres);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert_eq!(code_retour(&r), 1);
    assert!(r.avertissements.iter().any(|a| a.contains("après")));

    // Code accepté : plus d'avertissement.
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde);
    let mut apres = prog_sortie(5);
    apres.quand = QuandApres::Toujours;
    apres.codes_acceptes = "0-5".to_string();
    p.programme_apres = Some(apres);
    assert_eq!(code_retour(&b.lancer(&p, false)), 0);
}

// ------------------------------------------------------------------ max_erreurs

fn banc_erreurs(n: usize) -> (Banc, Plan) {
    let b = banc();
    let noms: Vec<String> = (0..n).map(|i| format!("f{i}.txt")).collect();
    for nom in &noms {
        ecrire(&b.g, nom, "x", T0);
    }
    let refs: Vec<&str> = noms.iter().map(String::as_str).collect();
    let plan = plan_copies(&refs);
    (b, plan)
}

fn copieur_en_echec(appels: &Cell<usize>) -> impl Fn(&Path, &Path) -> io::Result<u64> + '_ {
    move |_, _| {
        appels.set(appels.get() + 1);
        Err(io::Error::other("échec simulé"))
    }
}

#[test]
fn max_erreurs_abandonne_au_dela_de_n() {
    let (b, plan) = banc_erreurs(5);
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.max_erreurs = Some(2);
    let appels = Cell::new(0);
    let copieur = copieur_en_echec(&appels);
    let r = executer_avec_copieur(&p, &plan, false, &mut Journal::new(), &copieur);
    assert_eq!(appels.get(), 3, "abandon dès que 3 erreurs > 2");
    assert_eq!(r.erreurs.len(), 3);
    assert_eq!(
        r.abandon.as_deref(),
        Some("Trop d'erreurs (2) : exécution interrompue")
    );
    assert_eq!(code_retour(&r), 3);
}

#[test]
fn max_erreurs_zero_abandonne_a_la_premiere() {
    let (b, plan) = banc_erreurs(4);
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.max_erreurs = Some(0);
    let appels = Cell::new(0);
    let copieur = copieur_en_echec(&appels);
    let r = executer_avec_copieur(&p, &plan, false, &mut Journal::new(), &copieur);
    assert_eq!(appels.get(), 1);
    assert_eq!(code_retour(&r), 3);
}

#[test]
fn sans_max_erreurs_toutes_les_actions_sont_tentees() {
    let (b, plan) = banc_erreurs(4);
    let p = b.profil(Mode::Sauvegarde);
    let appels = Cell::new(0);
    let copieur = copieur_en_echec(&appels);
    let r = executer_avec_copieur(&p, &plan, false, &mut Journal::new(), &copieur);
    assert_eq!(appels.get(), 4);
    assert_eq!(r.abandon, None);
    assert_eq!(code_retour(&r), 2);
}

#[test]
fn max_erreurs_non_atteint_ne_fait_rien() {
    let (b, plan) = banc_erreurs(2);
    let mut p = b.profil(Mode::Sauvegarde);
    p.garde.max_erreurs = Some(2);
    let appels = Cell::new(0);
    let copieur = copieur_en_echec(&appels);
    let r = executer_avec_copieur(&p, &plan, false, &mut Journal::new(), &copieur);
    assert_eq!(r.erreurs.len(), 2);
    assert_eq!(r.abandon, None);
    assert_eq!(code_retour(&r), 2);
}
