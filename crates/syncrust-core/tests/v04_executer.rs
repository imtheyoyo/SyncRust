//! Lot B v0.4 : exécuteur générique avec un emplacement en mémoire (pannes
//! injectées), par le moteur complet (`lancer_avec_options` et la fabrique en
//! mémoire) : coupures et reprises, mise de côté, restauration, versions,
//! erreur fatale, simulation étanche, garde-fous, liens distants, dates.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::distant::memoire::{EmplacementMemoire, FabriqueMemoire, PannesMemoire};
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Action, Emplacement, Mode, OptionsLancement,
    Profil, Rapport,
};

const T0: i64 = 1_700_000_000;
const URL: &str = "sftp://nas/sauvegardes";

struct Banc {
    tmp: tempfile::TempDir,
    g: PathBuf,
    distant: EmplacementMemoire,
    fabrique: Arc<FabriqueMemoire>,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    fs::create_dir_all(&g).unwrap();
    let distant = EmplacementMemoire::nouveau("nas");
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    fabrique.enregistrer(URL, &distant).unwrap();
    Banc {
        tmp,
        g,
        distant,
        fabrique,
    }
}

impl Banc {
    fn profil(&self, mode: Mode) -> Profil {
        let mut p = Profil::nouveau("essai", &self.g, URL, mode);
        p.dossier_etat = Some(self.etat());
        p.distant.droite = Some(syncrust_core::OptionsDistant {
            identifiant: "nas".into(),
            ..Default::default()
        });
        p
    }

    fn etat(&self) -> PathBuf {
        self.tmp.path().join("etat")
    }

    fn options(&self) -> OptionsLancement {
        let mut coffre = syncrust_core::Coffre::en_memoire();
        coffre
            .definir("nas", syncrust_core::Secret::nouveau("u", "m"))
            .unwrap();
        OptionsLancement {
            distant: Some(self.fabrique.clone()),
            coffre: Some(Arc::new(coffre)),
            ..Default::default()
        }
    }

    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer_avec_options(
            p,
            simulation,
            &self.tmp.path().join("journaux"),
            &self.options(),
        )
        .unwrap()
    }

    fn ecrire(&self, rel: &str, contenu: &[u8], mtime: i64) {
        let p = self.g.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, contenu).unwrap();
        fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .unwrap();
    }

    /// Chemins de travail (`.syncrust.tmp`) restants côté distant.
    fn temporaires(&self) -> Vec<String> {
        self.distant
            .chemins()
            .into_iter()
            .filter(|c| c.ends_with(".syncrust.tmp"))
            .collect()
    }

    fn pannes(&self, pannes: PannesMemoire) {
        self.distant.configurer(pannes);
    }
}

fn contenu_disque(racine: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    fn marcher(r: &Path, d: &Path, v: &mut Vec<(String, Vec<u8>)>) {
        if let Ok(l) = fs::read_dir(d) {
            for e in l.flatten() {
                let p = e.path();
                let rel = p
                    .strip_prefix(r)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if p.is_dir() {
                    v.push((rel, Vec::new()));
                    marcher(r, &p, v);
                } else {
                    v.push((rel, fs::read(&p).unwrap()));
                }
            }
        }
    }
    marcher(racine, racine, &mut v);
    v.sort();
    v
}

#[test]
fn copie_vers_le_distant_avec_date_et_dossiers() {
    let b = banc();
    b.ecrire("a.txt", b"a", T0);
    b.ecrire("s/t/b.txt", b"bb", T0 + 5);
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.copies, r.dossiers_crees), (2, 2));
    assert_eq!(b.distant.contenu("s/t/b.txt").unwrap(), b"bb");
    assert_eq!(b.distant.mtime("s/t/b.txt"), Some(T0 + 5));
    assert!(b.temporaires().is_empty());
    // Second passage : rien à faire.
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert_eq!((r.copies, r.dossiers_crees), (0, 0), "{r:?}");
}

#[test]
fn coupure_puis_reprise_dans_l_execution() {
    let b = banc();
    let contenu: Vec<u8> = (0..50_000u32).map(|i| (i % 253) as u8).collect();
    b.ecrire("gros.bin", &contenu, T0);
    b.pannes(PannesMemoire {
        couper_apres_octets: Some(20_000),
        une_fois: true,
        ..Default::default()
    });
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.reprises, r.reconnexions), (1, 1));
    assert_eq!(r.octets_repris, 20_000);
    assert_eq!(b.distant.contenu("gros.bin").unwrap(), contenu);
    assert!(b.temporaires().is_empty());
}

#[test]
fn coupure_definitive_final_intact_et_erreur() {
    let b = banc();
    b.distant.ajouter_fichier("a.txt", b"ancien contenu", T0);
    b.ecrire("a.txt", b"nouveau contenu, plus long", T0 + 100);
    b.pannes(PannesMemoire {
        couper_apres_octets: Some(5),
        ..Default::default()
    });
    let r = b.lancer(&b.profil(Mode::Miroir), false);
    assert_eq!(code_retour(&r), 2, "{r:?}");
    assert_eq!(r.copies, 0);
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"ancien contenu");
    // Petit fichier, pas de reprise prévue : le temporaire est supprimé.
    assert!(b.temporaires().is_empty(), "{:?}", b.distant.chemins());
}

#[test]
fn renommage_ecrasant_refuse_remplacement_par_mise_de_cote() {
    let b = banc();
    b.distant.ajouter_fichier("a.txt", b"ancien", T0);
    b.ecrire("a.txt", b"nouveau", T0 + 100);
    b.pannes(PannesMemoire {
        refuser_renommage_ecrasant: true,
        ..Default::default()
    });
    let r = b.lancer(&b.profil(Mode::Miroir), false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"nouveau");
    assert_eq!(b.distant.chemins(), vec!["a.txt"]);
}

#[test]
fn panne_apres_la_mise_de_cote_restauree_sans_suppression_propagee() {
    let b = banc();
    let p = b.profil(Mode::Synchro);
    b.ecrire("a.txt", b"v1", T0);
    b.ecrire("b.txt", b"b", T0);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    // Modification à gauche ; le serveur s'arrête juste après la mise de côté.
    b.ecrire("a.txt", b"v2 plus long", T0 + 100);
    b.pannes(PannesMemoire {
        refuser_renommage_ecrasant: true,
        arret_apres_mise_de_cote: true,
        ..Default::default()
    });
    let etat_avant = fs::read(b.etat().join("essai.etat.json")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 3, "{r:?}");
    assert!(r.abandon.as_deref().unwrap().contains("connexion perdue"));
    assert!(b.distant.contenu("a.txt").is_none());
    assert_eq!(
        b.distant.contenu("a.txt.ancien.syncrust.tmp").unwrap(),
        b"v1"
    );
    assert_eq!(
        fs::read(b.etat().join("essai.etat.json")).unwrap(),
        etat_avant,
        "état de base non enregistré après l'abandon"
    );
    // Serveur revenu : le plan voit la mise de côté comme `a.txt` (aucune
    // suppression propagée à gauche).
    b.pannes(PannesMemoire::default());
    let (plan, _) = calculer_plan(&p, &b.options()).unwrap();
    assert!(
        !plan
            .actions
            .iter()
            .any(|a| matches!(a, Action::SupprimerGauche(_))),
        "{plan:?}"
    );
    // Passage suivant : restauration de l'ancien contenu. La mise de côté
    // étant vue à date non fiable (lot A), la différence de taille donne un
    // conflit en synchro : rien n'est écrasé, rien n'est supprimé.
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 1, "avertissement de restauration : {r:?}");
    assert!(
        r.avertissements.iter().any(|a| a.contains("restauré")),
        "{r:?}"
    );
    assert_eq!(r.suppressions, 0);
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"v1");
    assert_eq!(fs::read(b.g.join("a.txt")).unwrap(), b"v2 plus long");
    assert!(b.g.join("b.txt").exists());
    // Encore un passage : la modification de gauche est copiée.
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, code_retour(&r)), (1, 0), "{r:?}");
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"v2 plus long");
    // Le temporaire laissé par l'arrêt brutal est remplacé par cette écriture.
    assert!(b.temporaires().is_empty(), "{:?}", b.distant.chemins());
}

#[test]
fn version_creee_seulement_apres_un_temporaire_complet() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    b.distant.ajouter_fichier("d/a.txt", b"v1", T0);
    b.ecrire("d/a.txt", b"v2 version suivante", T0 + 100);
    b.pannes(PannesMemoire {
        couper_apres_octets: Some(3),
        ..Default::default()
    });
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 2, "{r:?}");
    assert_eq!(b.distant.contenu("d/a.txt").unwrap(), b"v1");
    assert!(
        !b.distant.chemins().iter().any(|c| c.contains("$SRV$/")),
        "aucune version sans temporaire complet : {:?}",
        b.distant.chemins()
    );
    b.pannes(PannesMemoire::default());
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.versions_creees), (1, 1), "{r:?}");
    let versions: Vec<String> = b
        .distant
        .chemins()
        .into_iter()
        .filter(|c| c.starts_with("d/$SRV$/a ["))
        .collect();
    assert_eq!(versions.len(), 1);
    assert_eq!(b.distant.contenu(&versions[0]).unwrap(), b"v1");
}

#[test]
fn versions_distantes_suppression_et_purge() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    p.versions.max_versions = 1;
    b.ecrire("a.txt", b"v1", T0);
    b.lancer(&p, false);
    for (i, c) in [b"v2", b"v3"].iter().enumerate() {
        b.ecrire("a.txt", *c, T0 + 100 * (i as i64 + 1));
        let r = b.lancer(&p, false);
        assert_eq!((r.copies, r.versions_creees), (1, 1), "{r:?}");
    }
    let versions: Vec<String> = b
        .distant
        .chemins()
        .into_iter()
        .filter(|c| c.starts_with("$SRV$/"))
        .collect();
    assert_eq!(versions.len(), 1, "purge à une version : {versions:?}");
    assert_eq!(b.distant.contenu(&versions[0]).unwrap(), b"v2");
    // Suppression versionnée (orphelin du miroir) : creer_dossier + renommer.
    b.distant.ajouter_fichier("s/orphelin.txt", b"o", T0);
    let r = b.lancer(&p, false);
    assert_eq!((r.suppressions, r.versions_creees), (1, 1), "{r:?}");
    assert!(b
        .distant
        .chemins()
        .iter()
        .any(|c| c.starts_with("s/$SRV$/orphelin [")));
    // Le dossier `s` ne contient plus que `$SRV$` : conservé.
    assert_eq!(b.distant.est_dossier("s"), Some(true));
}

#[test]
fn erreur_fatale_abandon_code_3_etat_des_seules_copies_faites() {
    let b = banc();
    for n in ["a", "b", "c", "d"] {
        b.ecrire(&format!("{n}.txt"), n.as_bytes(), T0);
    }
    b.pannes(PannesMemoire {
        perdre_connexion_apres: Some(2),
        ..Default::default()
    });
    let r = b.lancer(&b.profil(Mode::Synchro), false);
    assert_eq!(code_retour(&r), 3, "{r:?}");
    assert!(r
        .abandon
        .as_deref()
        .unwrap()
        .contains("exécution interrompue"));
    assert!(r.copies < 4);
    // État de base : les copies faites, rien d'autre.
    let etat = fs::read_to_string(b.etat().join("essai.etat.json")).unwrap();
    let etat: serde_json::Value = serde_json::from_str(&etat).unwrap();
    let vus = etat["fichiers_vus"].as_object().unwrap();
    assert_eq!(vus.len(), r.copies, "{vus:?}");
    for k in vus.keys() {
        assert!(b.distant.contenu(k).is_some(), "{k}");
    }
    let journaux = contenu_disque(&b.tmp.path().join("journaux"));
    let texte = String::from_utf8_lossy(&journaux[0].1).into_owned();
    assert!(texte.contains("action(s) non exécutée(s)"), "{texte}");
}

#[test]
fn simulation_aucun_appel_d_ecriture() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    p.copie.verifier = true;
    b.ecrire("a.txt", b"nouveau", T0 + 100);
    b.ecrire("n/b.txt", b"b", T0);
    b.distant.ajouter_fichier("a.txt", b"ancien", T0);
    b.distant.ajouter_fichier("x/y.txt", b"orphelin", T0);
    b.distant
        .ajouter_fichier("z.txt.ancien.syncrust.tmp", b"mise de cote", T0);
    let avant = b.distant.chemins();
    let disque_avant = contenu_disque(b.tmp.path());
    let r = b.lancer(&p, true);
    assert!(r.simulation);
    assert!(
        r.copies >= 2 && r.suppressions >= 2 && r.versions_creees >= 1,
        "{r:?}"
    );
    assert_eq!(
        b.distant.appels().modifications(),
        0,
        "{:?}",
        b.distant.appels()
    );
    assert_eq!(b.distant.chemins(), avant);
    // Rien d'écrit localement hors du journal (ni état, ni table, ni registre).
    let disque_apres: Vec<_> = contenu_disque(b.tmp.path())
        .into_iter()
        .filter(|(c, _)| !c.starts_with("journaux"))
        .collect();
    let disque_avant: Vec<_> = disque_avant
        .into_iter()
        .filter(|(c, _)| !c.starts_with("journaux"))
        .collect();
    assert_eq!(disque_apres, disque_avant);
}

#[test]
fn garde_fou_avant_tout_appel_d_ecriture() {
    let b = banc();
    let p = b.profil(Mode::Miroir);
    for n in ["a", "b", "c"] {
        b.ecrire(&format!("{n}.txt"), n.as_bytes(), T0);
    }
    b.lancer(&p, false);
    let appels = b.distant.appels().modifications();
    for n in ["a", "b", "c"] {
        fs::remove_file(b.g.join(format!("{n}.txt"))).unwrap();
    }
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 3, "{r:?}");
    assert_eq!(
        b.distant.appels().modifications(),
        appels,
        "zéro appel d'écriture"
    );
    assert_eq!(b.distant.chemins().len(), 3);
}

#[test]
fn jamais_d_ecriture_a_travers_un_lien_distant() {
    let b = banc();
    b.distant.ajouter_lien("lien", "/ailleurs");
    b.distant.ajouter_lien("x.txt", "/etc/passwd");
    b.ecrire("lien/a.txt", b"a", T0);
    b.ecrire("x.txt", b"x", T0);
    // Les liens distants sont écartés des deux côtés (correctif de la
    // relecture v0.4) : aucune action, un avertissement, pas d'erreur.
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert_eq!(code_retour(&r), 1, "{r:?}");
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(
        r.avertissements
            .iter()
            .any(|a| a.contains("lien distant ignoré : x.txt")),
        "{:?}",
        r.avertissements
    );
    assert_eq!(b.distant.chemins(), vec!["lien", "x.txt"]);
    assert_eq!(b.distant.appels().ecritures, 0);
}

#[test]
fn dates_non_posables_table_des_dates_et_second_passage_vide() {
    let b = banc();
    b.distant.etat().capacites.dates_exactes = false;
    b.ecrire("a.txt", b"a", T0);
    let p = b.profil(Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.dates_non_posees), (1, 1), "{r:?}");
    assert!(b.etat().join("essai.dates_distantes.json").is_file());
    // Le serveur ne garde pas la date : la table fournit la date de référence.
    assert_ne!(b.distant.mtime("a.txt"), Some(T0));
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 0, "second passage vide : {r:?}");
}

#[test]
fn telechargement_vers_le_local_avec_date() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().join("droite");
    let distant = EmplacementMemoire::nouveau("src");
    distant.ajouter_fichier("s/a.txt", b"distant", T0 + 7);
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    fabrique.enregistrer("ftp://src/x", &distant).unwrap();
    let mut p = Profil::nouveau("dl", "ftp://src/x", &d, Mode::Miroir);
    p.dossier_etat = Some(tmp.path().join("etat"));
    let o = OptionsLancement {
        distant: Some(fabrique),
        ..Default::default()
    };
    let r = lancer_avec_options(&p, false, &tmp.path().join("j"), &o).unwrap();
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let f = d.join("s").join("a.txt");
    assert_eq!(fs::read(&f).unwrap(), b"distant");
    let m = fs::metadata(&f).unwrap().modified().unwrap();
    assert_eq!(m, UNIX_EPOCH + Duration::from_secs((T0 + 7) as u64));
    assert!(!d.join("s").join("a.txt.syncrust.tmp").exists());
    let r = lancer_avec_options(&p, false, &tmp.path().join("j"), &o).unwrap();
    assert_eq!(r.copies, 0, "{r:?}");
    assert_eq!(
        distant.appels().modifications(),
        0,
        "la source n'est jamais modifiée"
    );
}

#[test]
fn verification_apres_copie_vers_le_distant() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.copie.verifier = true;
    b.distant.ajouter_fichier("a.txt", b"ancien", T0);
    b.ecrire("a.txt", b"nouveau", T0 + 100);
    b.ecrire("b.txt", b"b", T0);
    b.pannes(PannesMemoire {
        refuser_renommage_ecrasant: true,
        ..Default::default()
    });
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.copies, 2);
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"nouveau");
    assert_eq!(b.distant.mtime("a.txt"), Some(T0 + 100));
    assert_eq!(b.distant.chemins(), vec!["a.txt", "b.txt"]);
    // La destination est relue : une lecture par fichier écrit.
    assert!(b.distant.appels().lectures >= 2);
}

#[test]
fn synchro_suppression_propagee_vers_le_distant() {
    let b = banc();
    let p = b.profil(Mode::Synchro);
    b.ecrire("a.txt", b"a", T0);
    b.ecrire("s/b.txt", b"b", T0);
    b.distant.ajouter_fichier("c.txt", b"c", T0);
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, code_retour(&r)), (3, 0), "{r:?}");
    assert_eq!(fs::read(b.g.join("c.txt")).unwrap(), b"c");
    fs::remove_dir_all(b.g.join("s")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(r.suppressions, 2, "{r:?}");
    assert!(b.distant.est_dossier("s").is_none());
    // Conflit : modifié des deux côtés.
    b.ecrire("a.txt", b"gauche", T0 + 100);
    b.distant.ajouter_fichier("a.txt", b"droite!", T0 + 200);
    let r = b.lancer(&p, false);
    assert_eq!(r.conflits.len(), 1, "{r:?}");
    assert_eq!(b.distant.contenu("a.txt").unwrap(), b"droite!");
    assert_eq!(fs::read(b.g.join("a.txt")).unwrap(), b"gauche");
}

// ---------- lot F : canal d'avertissements emplacement -> rapport ----------

#[test]
fn avertissement_de_l_emplacement_au_rapport_et_au_journal() {
    let b = banc();
    b.ecrire("a.txt", b"a", T0);
    b.distant
        .signaler("nas : mise de côté a.txt non supprimée : refusée");
    let p = b.profil(Mode::Sauvegarde);
    let r = b.lancer(&p, false);
    let n = |t: &str| r.avertissements.iter().filter(|a| a.contains(t)).count();
    assert_eq!(n("mise de côté a.txt non supprimée"), 1, "{r:?}");
    assert_eq!(code_retour(&r), 1, "{r:?}");
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert_eq!(
        journal.matches("mise de côté a.txt non supprimée").count(),
        1
    );
    // Vidé : le passage suivant n'a plus rien à signaler.
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
}

#[test]
fn dates_non_posees_un_seul_avertissement_agrege() {
    let b = banc();
    b.pannes(PannesMemoire {
        dates_non_posables: true,
        ..Default::default()
    });
    b.ecrire("a.txt", b"a", T0);
    b.ecrire("b.txt", b"b", T0);
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert_eq!(r.dates_non_posees, 2, "{r:?}");
    let dates: Vec<_> = r
        .avertissements
        .iter()
        .filter(|a| a.contains("date"))
        .collect();
    assert_eq!(dates.len(), 1, "agrégé seul au rapport : {dates:?}");
    assert!(dates[0].starts_with("2 date(s) non posée(s)"), "{dates:?}");
}

#[test]
fn collision_de_casse_du_serveur_au_rapport() {
    let b = banc();
    b.ecrire("ok.txt", b"ok", T0);
    b.distant.ajouter_fichier("Dup.txt", b"1", T0);
    b.distant.ajouter_fichier("dup.txt", b"2", T0);
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert!(
        r.avertissements
            .iter()
            .any(|a| a.contains("collision de casse")),
        "{r:?}"
    );
    assert_eq!(code_retour(&r), 1, "{r:?}");
    // Jamais supprimés ni touchés (miroir inclus).
    let r = b.lancer(&b.profil(Mode::Miroir), false);
    assert_eq!(r.suppressions, 0, "{r:?}");
    assert!(b.distant.contenu("Dup.txt").is_some() && b.distant.contenu("dup.txt").is_some());
}

#[test]
fn avertissement_de_scan_d_un_cote_local_reste_au_journal() {
    // Un nom réservé local est ignoré comme pour un profil local : journal seul.
    let b = banc();
    b.ecrire("a.txt", b"a", T0);
    b.ecrire("x.txt.syncrust.tmp", b"reste", T0);
    let r = b.lancer(&b.profil(Mode::Sauvegarde), false);
    assert!(
        !r.avertissements.iter().any(|a| a.contains("réservé")),
        "{r:?}"
    );
}
