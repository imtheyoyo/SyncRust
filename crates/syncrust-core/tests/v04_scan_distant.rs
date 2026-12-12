//! Lot A v0.4 : scan d'un emplacement distant (`EmplacementMemoire`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use syncrust_core::distant::memoire::{
    EmplacementMemoire, FabriqueMemoire, PannesMemoire, SUFFIXE_MISE_DE_COTE, SUFFIXE_TEMPORAIRE,
};
use syncrust_core::distant::scan::{self, parcourir_arborescence};
use syncrust_core::profil::{Attributs, TypeFiltre};
use syncrust_core::scan::{combiner_scans, scanner_detaille, Entree, ResultatScan};
use syncrust_core::{
    calculer_plan, planifier, Action, Capacites, ElementDistant, Emplacement, Erreur,
    ErreurEmplacement, Filtre, Mode, OptionsLancement, Profil,
};

const T: i64 = 1_700_000_000;

fn filtre(inclusions: &[&str], exclusions: &[&str]) -> Filtre {
    let i: Vec<String> = inclusions.iter().map(|s| s.to_string()).collect();
    let e: Vec<String> = exclusions.iter().map(|s| s.to_string()).collect();
    Filtre::nouveau(TypeFiltre::Dos, &i, &e).unwrap()
}

fn cles(r: &ResultatScan) -> Vec<String> {
    r.entrees.keys().cloned().collect()
}

// ---------------------------------------------------------------- parité

/// Arborescence de test : `(chemin, Some(contenu))` pour un fichier, `None`
/// pour un dossier.
type Arbre = Vec<(&'static str, Option<&'static str>)>;

fn arbres() -> Vec<(Arbre, Filtre)> {
    let tout = || filtre(&[], &[]);
    vec![
        // 1. Simple.
        (
            vec![("a.txt", Some("abc")), ("d", None), ("d/b.txt", Some("de"))],
            tout(),
        ),
        // 2. Casse mélangée, clés en minuscules.
        (
            vec![
                ("Sous", None),
                ("Sous/Plus", None),
                ("Sous/Plus/Fichier.TXT", Some("abc")),
                ("MAJ.DOC", Some("x")),
            ],
            tout(),
        ),
        // 3. Unicode.
        (
            vec![
                ("é", None),
                ("é/À la plage.txt", Some("sable")),
                ("日本語", None),
                ("日本語/ファイル.txt", Some("x")),
                ("Straße.txt", Some("ss")),
                ("İstanbul.txt", Some("i")),
            ],
            tout(),
        ),
        // 4. Exclusion de fichiers.
        (
            vec![
                ("base.db-wal", Some("x")),
                ("a.TMP", Some("x")),
                ("ok.txt", Some("x")),
            ],
            filtre(&[], &["*.db-shm", "*.db-wal", "*.tmp"]),
        ),
        // 5. Dossier exclu non parcouru.
        (
            vec![
                ("tmp", None),
                ("tmp/x.txt", Some("x")),
                ("y.txt", Some("y")),
            ],
            filtre(&[], &["\\tmp\\"]),
        ),
        // 6. Inclusion.
        (
            vec![
                ("a.jpg", Some("1")),
                ("b.txt", Some("2")),
                ("photos", None),
                ("photos/c.jpg", Some("3")),
                ("photos/d.txt", Some("4")),
            ],
            filtre(&["*.jpg"], &[]),
        ),
        // 7. Noms réservés : copies en cours et versions jamais scannés.
        (
            vec![
                ("$SRV$", None),
                ("$SRV$/v.txt", Some("x")),
                ("a", None),
                ("a/$srv$", None),
                ("a/$srv$/w.txt", Some("x")),
                ("a/b.txt.syncrust.tmp", Some("x")),
                ("a/C.SYNCRUST.TMP", Some("x")),
                ("a/ok.txt", Some("x")),
            ],
            tout(),
        ),
        // 8. Dossiers vides et profonds.
        (
            vec![
                ("v", None),
                ("p", None),
                ("p/q", None),
                ("p/q/r", None),
                ("p/q/r/s.bin", Some("0123456789")),
            ],
            tout(),
        ),
        // 9. Fichiers vides, espaces et ponctuation.
        (
            vec![
                ("vide", Some("")),
                ("avec espace.txt", Some("x")),
                ("a+b=c (1).txt", Some("x")),
                ("%41.txt", Some("x")),
                ("dossier x", None),
                ("dossier x/y z", Some("x")),
            ],
            tout(),
        ),
        // 10. Exclusion de dossier imbriqué et de fichier par chemin.
        (
            vec![
                ("src", None),
                ("src/main.rs", Some("fn main(){}")),
                ("src/cible", None),
                ("src/cible/obj.o", Some("x")),
                ("doc", None),
                ("doc/lisez.md", Some("x")),
            ],
            filtre(&[], &["\\src\\cible\\", "\\doc\\lisez.md"]),
        ),
    ]
}

fn construire_disque(racine: &Path, arbre: &Arbre) {
    for (chemin, contenu) in arbre {
        let p = racine.join(chemin);
        match contenu {
            None => fs::create_dir_all(&p).unwrap(),
            Some(c) => {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, c).unwrap();
                let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
                f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T as u64))
                    .unwrap();
            }
        }
    }
}

fn construire_memoire(arbre: &Arbre) -> EmplacementMemoire {
    let m = EmplacementMemoire::nouveau("parite");
    for (chemin, contenu) in arbre {
        match contenu {
            None => m.ajouter_dossier(chemin),
            Some(c) => m.ajouter_fichier(chemin, c.as_bytes(), T),
        }
    }
    m
}

/// Les champs qu'un scan distant doit reproduire (la date d'un dossier et les
/// attributs Windows n'existent pas à distance).
fn vue(e: &BTreeMap<String, Entree>) -> Vec<(String, String, bool, u64, i64, bool)> {
    e.iter()
        .map(|(k, e)| {
            (
                k.clone(),
                e.chemin_relatif.clone(),
                e.est_dossier,
                e.taille,
                if e.est_dossier { 0 } else { e.mtime },
                e.contient_ecartes,
            )
        })
        .collect()
}

#[test]
fn parite_avec_le_scan_disque_sur_dix_arborescences() {
    let cas = arbres();
    assert_eq!(cas.len(), 10);
    for (n, (arbre, f)) in cas.iter().enumerate() {
        let disque = tempfile::tempdir().unwrap();
        construire_disque(disque.path(), arbre);
        let attendu = scanner_detaille(disque.path(), f, &Attributs::default(), true).unwrap();
        let mut m = construire_memoire(arbre);
        let obtenu = parcourir_arborescence(&mut m, f).unwrap();
        assert_eq!(
            vue(&obtenu.entrees),
            vue(&attendu.entrees),
            "arborescence n°{}",
            n + 1
        );
        // Mêmes éléments réservés signalés (ordre indifférent).
        let (mut r1, mut r2) = (obtenu.reserves.clone(), attendu.reserves.clone());
        r1.sort();
        r2.sort();
        assert_eq!(r1, r2, "réservés de l'arborescence n°{}", n + 1);
        assert!(
            obtenu.avertissements.is_empty(),
            "{:?}",
            obtenu.avertissements
        );
        // Un emplacement dont les dates sont fiables ne marque rien d'approximatif.
        assert!(obtenu.entrees.values().all(|e| !e.date_approx));
    }
}

#[test]
fn les_constantes_de_noms_reserves_sont_celles_de_l_emplacement_memoire() {
    assert_eq!(scan::SUFFIXE_TEMPORAIRE, SUFFIXE_TEMPORAIRE);
    assert_eq!(scan::SUFFIXE_MISE_DE_COTE, SUFFIXE_MISE_DE_COTE);
}

// ---------------------------------------------------------------- racine, pannes

#[test]
fn racine_absente_donne_un_scan_vide() {
    let mut m = EmplacementMemoire::nouveau("vide");
    m.etat().racine_existe = false;
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees.is_empty() && r.avertissements.is_empty());
    assert_eq!(m.appels().modifications(), 0);
}

#[test]
fn connexion_perdue_interrompt_le_scan_sans_liste_partielle() {
    let mut m = EmplacementMemoire::nouveau("coupe");
    m.ajouter_fichier("a.txt", b"x", T);
    m.configurer(PannesMemoire {
        connexion_perdue: true,
        ..Default::default()
    });
    let e = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap_err();
    assert!(
        matches!(&e, Erreur::Distant(msg) if msg.contains("connexion perdue")),
        "{e}"
    );
}

/// Emplacement en mémoire dont un dossier ne peut pas être listé.
struct DossierEnPanne {
    interne: EmplacementMemoire,
    dossier: &'static str,
    fatale: bool,
}

impl Emplacement for DossierEnPanne {
    fn description(&self) -> String {
        self.interne.description()
    }
    fn lister(&mut self, filtre: &Filtre) -> syncrust_core::Result<ResultatScan> {
        parcourir_arborescence(self, filtre)
    }
    fn creer_dossier(&mut self, c: &str) -> Result<(), ErreurEmplacement> {
        self.interne.creer_dossier(c)
    }
    fn ecrire_fichier(
        &mut self,
        c: &str,
        s: &mut dyn syncrust_core::Source,
        m: &syncrust_core::MetaSource,
        o: &syncrust_core::OptionsEcriture,
    ) -> Result<syncrust_core::Ecriture, ErreurEmplacement> {
        self.interne.ecrire_fichier(c, s, m, o)
    }
    fn supprimer(
        &mut self,
        c: &str,
        d: bool,
    ) -> Result<Option<std::path::PathBuf>, ErreurEmplacement> {
        self.interne.supprimer(c, d)
    }
    fn finaliser(&mut self, j: &mut syncrust_core::Journal) -> Result<(), String> {
        self.interne.finaliser(j)
    }
    fn abandonner(&mut self) {}
    fn capacites(&self) -> Capacites {
        self.interne.capacites()
    }
    fn lister_dossier(&mut self, c: &str) -> Result<Vec<ElementDistant>, ErreurEmplacement> {
        if c == self.dossier {
            return Err(if self.fatale {
                ErreurEmplacement::fatale("connexion perdue pendant la liste")
            } else {
                ErreurEmplacement::simple("permission refusée")
            });
        }
        self.interne.lister_dossier(c)
    }
}

fn arbre_avec_dossier_illisible() -> EmplacementMemoire {
    let m = EmplacementMemoire::nouveau("illisible");
    m.ajouter_fichier("ok.txt", b"x", T);
    m.ajouter_fichier("prive/secret.txt", b"x", T);
    m.ajouter_fichier("autre/libre.txt", b"x", T);
    m
}

#[test]
fn erreur_fatale_au_milieu_du_scan_interrompt_tout() {
    let mut e = DossierEnPanne {
        interne: arbre_avec_dossier_illisible(),
        dossier: "prive",
        fatale: true,
    };
    let err = parcourir_arborescence(&mut e, &Filtre::aucun()).unwrap_err();
    assert!(
        matches!(&err, Erreur::Distant(m) if m.contains("connexion perdue pendant la liste")),
        "{err}"
    );
}

#[test]
fn dossier_illisible_est_ecarte_des_deux_cotes_jamais_pris_pour_vide() {
    let mut distant = DossierEnPanne {
        interne: arbre_avec_dossier_illisible(),
        dossier: "prive",
        fatale: false,
    };
    let sd = parcourir_arborescence(&mut distant, &Filtre::aucun()).unwrap();
    assert!(
        sd.avertissements.iter().any(|a| a.contains("prive")),
        "{:?}",
        sd.avertissements
    );
    assert!(sd.ecartes_attributs.contains(&"prive".to_string()));
    assert!(sd.entrees.contains_key("autre/libre.txt"));

    // Miroir : le dossier « prive » du côté gauche n'est ni copié ni vu comme
    // seul à gauche ; en miroir inversé, rien du distant n'est supprimé.
    let mut sg = ResultatScan::default();
    for (k, taille) in [("ok.txt", 1), ("prive", 0), ("prive/secret.txt", 1)] {
        sg.entrees.insert(
            k.to_string(),
            Entree {
                chemin_relatif: k.to_string(),
                est_dossier: taille == 0,
                taille,
                mtime: T,
                ..Entree::default()
            },
        );
    }
    let p = Profil::nouveau("t", "g", "d", Mode::Synchro);
    let (g, d, _) = combiner_scans(&p, sg, sd);
    assert!(!g.contains_key("prive") && !g.contains_key("prive/secret.txt"));
    let plan = planifier(&p, &g, &d, None);
    assert!(
        plan.actions
            .iter()
            .all(|a| !format!("{a:?}").contains("prive")),
        "{:?}",
        plan.actions
    );
}

// ---------------------------------------------------------------- noms

#[test]
fn collision_de_casse_ignore_les_deux_et_ne_supprime_rien() {
    let mut m = EmplacementMemoire::nouveau("casse");
    m.ajouter_fichier("rep/A.txt", b"un", T);
    m.ajouter_fichier("rep/a.txt", b"deux", T);
    m.ajouter_fichier("rep/ok.txt", b"ok", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert_eq!(cles(&r), vec!["rep", "rep/ok.txt"]);
    assert!(r.entrees["rep"].contient_ecartes, "parent conservé");
    assert_eq!(r.avertissements.len(), 1);
    assert!(
        r.avertissements[0].contains("rep/A.txt") && r.avertissements[0].contains("rep/a.txt"),
        "{:?}",
        r.avertissements
    );

    // Miroir avec une gauche vide : le distant est la destination. Rien n'est
    // supprimé de ce qui est en collision, et le dossier parent reste.
    let p = Profil::nouveau("t", "g", "d", Mode::Miroir);
    let (g, d, _) = combiner_scans(&p, ResultatScan::default(), r);
    let plan = planifier(&p, &g, &d, None);
    let supprimes: Vec<_> = plan
        .actions
        .iter()
        .filter(|a| matches!(a, Action::SupprimerDroite(_)))
        .collect();
    assert!(
        supprimes
            .iter()
            .all(|a| !format!("{a:?}").to_lowercase().contains("a.txt")),
        "{supprimes:?}"
    );
    assert!(
        !plan
            .actions
            .contains(&Action::SupprimerDroite("rep".into())),
        "le dossier contenant des éléments écartés n'est jamais supprimé"
    );
    // Contenu distant intact (le scan ne modifie rien).
    assert_eq!(m.contenu("rep/A.txt").unwrap(), b"un");
    assert_eq!(m.contenu("rep/a.txt").unwrap(), b"deux");
    assert_eq!(m.appels().modifications(), 0);
}

#[test]
fn collision_ecarte_aussi_le_fichier_local_de_meme_nom() {
    // Le local `a.txt` ne doit pas être copié par-dessus un fichier distant que
    // le scan n'a pas pu comparer.
    let mut m = EmplacementMemoire::nouveau("casse");
    m.ajouter_fichier("A.txt", b"un", T);
    m.ajouter_fichier("a.txt", b"deux", T);
    let sd = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    let mut sg = ResultatScan::default();
    sg.entrees.insert(
        "a.txt".into(),
        Entree {
            chemin_relatif: "a.txt".into(),
            taille: 7,
            mtime: T + 100,
            ..Entree::default()
        },
    );
    for mode in [Mode::Sauvegarde, Mode::Miroir, Mode::Synchro] {
        let p = Profil::nouveau("t", "g", "d", mode);
        let g = ResultatScan {
            entrees: sg.entrees.clone(),
            ..Default::default()
        };
        let d = ResultatScan {
            entrees: sd.entrees.clone(),
            ecartes_attributs: sd.ecartes_attributs.clone(),
            ..Default::default()
        };
        let (g, d, _) = combiner_scans(&p, g, d);
        assert!(planifier(&p, &g, &d, None).actions.is_empty(), "{mode:?}");
    }
}

#[test]
fn collision_entre_un_fichier_et_un_dossier_de_casse_differente() {
    let mut m = EmplacementMemoire::nouveau("casse");
    m.ajouter_fichier("Photos", b"x", T);
    m.ajouter_fichier("photos/a.jpg", b"x", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees.is_empty(), "{:?}", cles(&r));
    assert_eq!(r.avertissements.len(), 1);
}

#[test]
fn collision_dans_un_dossier_exclu_est_silencieuse() {
    let mut m = EmplacementMemoire::nouveau("casse");
    m.ajouter_fichier("A.tmp", b"x", T);
    m.ajouter_fichier("a.tmp", b"x", T);
    m.ajouter_fichier("ok.txt", b"x", T);
    let r = parcourir_arborescence(&mut m, &filtre(&[], &["*.tmp"])).unwrap();
    assert_eq!(cles(&r), vec!["ok.txt"]);
    assert!(r.avertissements.is_empty());
}

#[test]
fn liens_et_noms_invalides_sont_ignores() {
    let mut m = EmplacementMemoire::nouveau("liens");
    m.ajouter_fichier("ok.txt", b"x", T);
    m.ajouter_dossier("d");
    m.ajouter_lien("d/lien", "/etc");
    m.ajouter_lien("racine_lien", "d");
    m.ajouter_fichier("a\\b", b"x", T);
    m.ajouter_fichier("d/..", b"x", T);
    m.ajouter_fichier("d/.", b"x", T);
    m.ajouter_fichier("d/ctrl\u{7}x", b"x", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert_eq!(cles(&r), vec!["d", "ok.txt"]);
    assert_eq!(r.liens_ignores, vec!["d/lien", "racine_lien"]);
    assert!(r.entrees["d"].contient_ecartes);
    let tous = r.avertissements.join("\n");
    assert!(tous.contains("lien distant ignoré : d/lien"), "{tous}");
    assert!(
        tous.contains("a\\\\b"),
        "nom invalide cité sans interprétation : {tous}"
    );
    // Aucun nom invalide ni lien ne devient une entrée ni ne se propage.
    assert!(!r.entrees.contains_key("a\\b"));
}

#[test]
fn lien_au_nom_reserve_est_un_nom_reserve() {
    let mut m = EmplacementMemoire::nouveau("liens");
    m.ajouter_lien("x.syncrust.tmp", "y");
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert_eq!(r.reserves, vec!["x.syncrust.tmp"]);
    assert!(r.liens_ignores.is_empty());
}

#[test]
fn un_lien_ecarte_par_le_filtre_n_est_pas_signale() {
    let mut m = EmplacementMemoire::nouveau("liens");
    m.ajouter_lien("cache.lnk", "y");
    let r = parcourir_arborescence(&mut m, &filtre(&[], &["*.lnk"])).unwrap();
    assert!(r.liens_ignores.is_empty() && r.avertissements.is_empty());
}

#[test]
fn versions_temporaires_et_mises_de_cote() {
    let mut m = EmplacementMemoire::nouveau("res");
    m.ajouter_dossier("$SRV$");
    m.ajouter_fichier("$srv$/v.txt", b"x", T);
    m.ajouter_fichier("d/f.txt.syncrust.tmp", b"x", T);
    // Mise de côté orpheline : l'ancien contenu de d/perdu.txt.
    m.ajouter_fichier("d/perdu.txt.ancien.syncrust.tmp", b"ancien", T + 5);
    // Mise de côté dont le fichier existe : un reste.
    m.ajouter_fichier("d/reste.txt", b"vivant", T);
    m.ajouter_fichier("d/reste.txt.ancien.syncrust.tmp", b"ancien", T);
    m.ajouter_fichier("d/ok.txt", b"ok", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert_eq!(
        cles(&r),
        vec!["d", "d/ok.txt", "d/perdu.txt", "d/reste.txt"]
    );
    assert_eq!(r.reserves, vec!["d/f.txt.syncrust.tmp"]);
    let mut mises = r.mises_de_cote.clone();
    mises.sort();
    assert_eq!(
        mises,
        vec![
            "d/perdu.txt.ancien.syncrust.tmp",
            "d/reste.txt.ancien.syncrust.tmp"
        ]
    );
    // La mise de côté orpheline est vue comme le fichier : son contenu, sa
    // date suspecte (renommage), aucune suppression propagée.
    let p = &r.entrees["d/perdu.txt"];
    assert_eq!((p.taille, p.mtime, p.est_dossier), (6, T + 5, false));
    assert!(p.date_approx);
    // Le reste n'écrase pas le fichier vivant.
    assert_eq!(r.entrees["d/reste.txt"].taille, 6);
    assert_eq!(r.entrees["d/reste.txt"].mtime, T);
    assert!(r.entrees["d"].contient_ecartes);
    assert_eq!(m.appels().modifications(), 0, "le scan n'écrit rien");
}

#[test]
fn mise_de_cote_orpheline_ne_propage_aucune_suppression_en_synchro() {
    let mut m = EmplacementMemoire::nouveau("res");
    m.ajouter_fichier("f.txt.ancien.syncrust.tmp", b"ancien", T);
    let sd = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    let p = Profil::nouveau("t", "g", "d", Mode::Synchro);
    let mut base = syncrust_core::Etat::vide(&p);
    base.fichiers_vus.insert(
        "f.txt".into(),
        syncrust_core::FichierVu {
            est_dossier: false,
            taille: 6,
            mtime: T,
        },
    );
    let mut sg = ResultatScan::default();
    sg.entrees.insert(
        "f.txt".into(),
        Entree {
            chemin_relatif: "f.txt".into(),
            taille: 6,
            mtime: T,
            ..Entree::default()
        },
    );
    let (g, d, _) = combiner_scans(&p, sg, sd);
    let plan = planifier(&p, &g, &d, Some(&base));
    assert_eq!(plan.nb_suppressions(), 0, "{:?}", plan.actions);
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
}

#[test]
fn deux_mises_de_cote_de_casse_differente_se_neutralisent() {
    let mut m = EmplacementMemoire::nouveau("res");
    m.ajouter_fichier("X.ancien.syncrust.tmp", b"1", T);
    m.ajouter_fichier("x.ancien.syncrust.tmp", b"2", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees.is_empty());
    assert_eq!(r.mises_de_cote.len(), 2);
    assert_eq!(r.avertissements.len(), 1);
}

// ---------------------------------------------------------------- dates

#[test]
fn dates_inconnues_approximatives_ou_non_conservees_sont_marquees() {
    // Liste approximative (LIST) : toutes les dates de fichiers.
    let mut m = EmplacementMemoire::nouveau("list");
    m.ajouter_fichier("a.txt", b"x", T + 37);
    m.ajouter_dossier("d");
    m.etat().dates_approx = true;
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees["a.txt"].date_approx);
    assert_eq!(r.entrees["a.txt"].mtime, T + 37 - (T + 37).rem_euclid(60));
    assert!(
        !r.entrees["d"].date_approx,
        "un dossier n'a pas de date utile"
    );

    // Serveur qui ne conserve pas les dates posées.
    let mut m = EmplacementMemoire::nouveau("sans");
    m.ajouter_fichier("a.txt", b"x", T);
    m.etat().capacites.dates_exactes = false;
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees["a.txt"].date_approx);
    assert_eq!(r.entrees["a.txt"].mtime, T);
}

// ---------------------------------------------------------------- noms traduits

#[test]
fn les_noms_deja_traduits_traversent_le_scan_et_le_plan_sans_retraduction() {
    // Les clients traduisent `: * ? " < > |` et l'espace final en `%XX`, et `%`
    // en `%25` : le scan et le plan voient des noms opaques et ne les touchent pas.
    let noms = [
        "a%3Ab.txt",
        "ques%3Ftion.txt",
        "100%25.txt",
        "fin%20",
        "dir%7Cx/f%22.txt",
    ];
    let mut m = EmplacementMemoire::nouveau("traduit");
    for n in noms {
        m.ajouter_fichier(n, n.as_bytes(), T);
    }
    let sd = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    for n in noms {
        let e = sd.entrees.get(&n.to_lowercase()).unwrap_or_else(|| {
            panic!("{n} absent : {:?}", cles(&sd));
        });
        assert_eq!(e.chemin_relatif, n);
    }
    assert!(sd.avertissements.is_empty(), "{:?}", sd.avertissements);

    // Plan : la gauche (déjà traduite aussi) porte les mêmes noms ; rien à faire.
    let mut g = EmplacementMemoire::nouveau("g");
    for n in noms {
        g.ajouter_fichier(n, n.as_bytes(), T);
    }
    let sg = parcourir_arborescence(&mut g, &Filtre::aucun()).unwrap();
    let p = Profil::nouveau("t", "g", "d", Mode::Synchro);
    let (g, d, _) = combiner_scans(&p, sg, sd);
    assert!(planifier(&p, &g, &d, None).actions.is_empty());
}

#[test]
fn les_noms_traduits_qui_ne_different_que_par_la_casse_sont_en_collision() {
    // `%3A` et `%3a` ne sont pas le même nom sur le serveur, mais ils le sont
    // pour le disque Windows où ils seraient écrits.
    let mut m = EmplacementMemoire::nouveau("traduit");
    m.ajouter_fichier("a%3Ab", b"1", T);
    m.ajouter_fichier("a%3ab", b"2", T);
    let r = parcourir_arborescence(&mut m, &Filtre::aucun()).unwrap();
    assert!(r.entrees.is_empty());
    assert_eq!(r.avertissements.len(), 1);
}

// ---------------------------------------------------------------- moteur

#[test]
fn le_plan_d_un_profil_distant_passe_par_le_scan_sans_rien_ecrire() {
    let t = tempfile::tempdir().unwrap();
    let g = EmplacementMemoire::nouveau("g");
    g.ajouter_fichier("a.txt", b"nouveau", T + 10);
    g.ajouter_fichier("Dossier/b.txt", b"b", T);
    let d = EmplacementMemoire::nouveau("d");
    d.ajouter_fichier("a.txt", b"vieux!!", T);
    d.ajouter_fichier("extra.txt", b"x", T);
    d.ajouter_fichier("rep/A.txt", b"1", T);
    d.ajouter_fichier("rep/a.txt", b"2", T);
    let f = Arc::new(FabriqueMemoire::nouvelle());
    f.enregistrer("ftp://a.exemple/src", &g).unwrap();
    f.enregistrer("ftp://b.exemple/dst", &d).unwrap();
    let mut p = Profil::nouveau(
        "p",
        "ftp://a.exemple/src",
        "ftp://b.exemple/dst",
        Mode::Miroir,
    );
    p.dossier_etat = Some(t.path().to_path_buf());
    let o = OptionsLancement {
        distant: Some(f),
        ..Default::default()
    };
    let (plan, avert) = calculer_plan(&p, &o).unwrap();
    assert!(plan
        .actions
        .contains(&Action::CopierGaucheVersDroite("a.txt".into())));
    assert!(plan
        .actions
        .contains(&Action::SupprimerDroite("extra.txt".into())));
    assert!(
        !plan
            .actions
            .iter()
            .any(|a| format!("{a:?}").contains("rep")),
        "{:?}",
        plan.actions
    );
    assert!(
        avert.iter().any(|a| a.contains("collision de casse")),
        "{avert:?}"
    );
    // Un plan ne modifie rien : ni distant, ni état local.
    assert_eq!(g.appels().modifications() + d.appels().modifications(), 0);
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
}
