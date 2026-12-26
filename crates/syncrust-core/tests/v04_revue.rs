//! Correctifs de la relecture indépendante de la v0.4 : exécuteur générique
//! avec un emplacement en mémoire (pannes injectées), par le moteur complet.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::distant::memoire::{EmplacementMemoire, FabriqueMemoire, PannesMemoire};
use syncrust_core::{lancer_avec_options, Mode, OptionsLancement, Profil, Rapport};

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
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p.distant.droite = Some(syncrust_core::OptionsDistant {
            identifiant: "nas".into(),
            ..Default::default()
        });
        p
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

    fn pannes(&self, pannes: PannesMemoire) {
        self.distant.configurer(pannes);
    }
}

// ------------------------------------------------------------------ 4. version et liste en panne

#[test]
fn version_conservee_meme_si_la_liste_en_direct_echoue() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    b.distant.ajouter_fichier("d/a.txt", b"v1", T0);
    b.ecrire("d/a.txt", b"v2 version suivante", T0 + 100);
    // Sans renommage écrasant : remplacement par mise de côté.
    b.distant.etat().capacites.renommage_ecrasant = false;
    // Le scan liste la racine et « d » ; ensuite, toute liste échoue.
    b.pannes(PannesMemoire {
        refuser_listes_apres: Some(2),
        ..Default::default()
    });
    let r = b.lancer(&p, false);
    assert_eq!(
        b.distant.contenu("d/a.txt").unwrap(),
        b"v2 version suivante"
    );
    let versions: Vec<String> = b
        .distant
        .chemins()
        .into_iter()
        .filter(|c| c.starts_with("d/$SRV$/a ["))
        .collect();
    assert_eq!(versions.len(), 1, "{:?} / {r:?}", b.distant.chemins());
    assert_eq!(b.distant.contenu(&versions[0]).unwrap(), b"v1");
    assert_eq!((r.copies, r.versions_creees), (1, 1), "{r:?}");
}

#[test]
fn nouvelle_copie_versionnee_ne_compte_aucune_version() {
    let b = banc();
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    b.ecrire("d/neuf.txt", b"neuf", T0);
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.versions_creees), (1, 0), "{r:?}");
    assert!(!b.distant.chemins().iter().any(|c| c.contains("$SRV$")));
}

// ------------------------------------------------------------------ 6. liens et éléments spéciaux distants

#[test]
fn lien_ou_element_special_distant_ecarte_des_deux_cotes() {
    let b = banc();
    let p = b.profil(Mode::Synchro);
    b.ecrire("lien.txt", b"local", T0);
    b.ecrire("special.txt", b"local", T0);
    b.ecrire("ok.txt", b"ok", T0);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 3, "{r:?}");
    // Côté serveur, les deux fichiers deviennent un lien et un élément spécial.
    {
        let mut e = b.distant.etat();
        e.noeuds.remove("lien.txt");
        e.noeuds.remove("special.txt");
    }
    b.distant.ajouter_lien("lien.txt", "/ailleurs");
    b.distant.ajouter_special("special.txt");
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{r:?}");
    assert_eq!((r.copies, r.suppressions), (0, 0), "{r:?}");
    assert!(b.g.join("lien.txt").exists(), "fichier local supprimé");
    assert!(b.g.join("special.txt").exists(), "fichier local supprimé");
    // Miroir : rien n'est copié par-dessus le lien ni l'élément spécial.
    b.ecrire("lien.txt", b"local modifie", T0 + 50);
    b.ecrire("special.txt", b"local modifie", T0 + 50);
    let r = b.lancer(&b.profil(Mode::Miroir), false);
    assert!(r.erreurs.is_empty(), "{r:?}");
    assert_eq!(r.copies, 0, "{r:?}");
    assert!(r
        .avertissements
        .iter()
        .any(|a| a.contains("lien distant ignoré")));
    assert!(r
        .avertissements
        .iter()
        .any(|a| a.contains("élément spécial distant ignoré")));
}

// ------------------------------------------------------------------ 7. casse du nom distant

#[test]
fn ecriture_sous_le_nom_distant_existant_dossiers_compris() {
    let b = banc();
    let p = b.profil(Mode::Miroir);
    b.distant
        .ajouter_fichier("Dossier/photo.jpg", b"ancien", T0);
    b.ecrire("dossier/Photo.JPG", b"nouveau contenu", T0 + 100);
    b.ecrire("dossier/Nouveau.txt", b"n", T0);
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{r:?}");
    assert_eq!(r.copies, 2, "{r:?}");
    assert_eq!(
        b.distant.chemins(),
        vec!["Dossier", "Dossier/Nouveau.txt", "Dossier/photo.jpg"]
    );
    assert_eq!(
        b.distant.contenu("Dossier/photo.jpg").unwrap(),
        b"nouveau contenu"
    );
    // Second passage : rien à faire, aucune collision de casse.
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 0, "{r:?}");
    assert!(r.avertissements.is_empty(), "{:?}", r.avertissements);
}

// ------------------------------------------------------------------ 8. nombre de listes

/// Listes faites par une exécution miroir de `n` fichiers dans un dossier :
/// création, puis remplacement versionné, puis suppression, avec ou sans
/// pose des dates.
fn listes_pour(n: usize, dates_exactes: bool) -> [usize; 3] {
    let b = banc();
    b.distant.etat().capacites.dates_exactes = dates_exactes;
    let mut p = b.profil(Mode::Miroir);
    p.versions.droite = true;
    p.garde.remplacement_droite_pct = None;
    p.garde.suppression_droite_pct = None;
    let mut listes = [0; 3];
    for i in 0..n {
        b.ecrire(&format!("d/f{i:03}.txt"), b"v1", T0);
    }
    let avant = b.distant.appels().listes;
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, n, "{r:?}");
    listes[0] = b.distant.appels().listes - avant;
    for i in 0..n {
        b.ecrire(&format!("d/f{i:03}.txt"), b"v2 plus long", T0 + 100);
    }
    let avant = b.distant.appels().listes;
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.versions_creees), (n, n), "{r:?}");
    listes[1] = b.distant.appels().listes - avant;
    for i in 0..n {
        fs::remove_file(b.g.join(format!("d/f{i:03}.txt"))).unwrap();
    }
    b.ecrire("d/garde.txt", b"g", T0);
    let avant = b.distant.appels().listes;
    let r = b.lancer(&p, false);
    assert!(r.erreurs.is_empty(), "{r:?}");
    assert_eq!(r.suppressions, n, "{r:?}");
    listes[2] = b.distant.appels().listes - avant;
    listes
}

#[test]
fn nombre_de_listes_independant_du_nombre_de_fichiers() {
    for dates_exactes in [true, false] {
        let petit = listes_pour(3, dates_exactes);
        let grand = listes_pour(40, dates_exactes);
        assert_eq!(petit, grand, "dates_exactes = {dates_exactes}");
    }
}

// ------------------------------------------------------------------ 18. journal

#[test]
fn connexion_perdue_une_seule_ligne_d_erreur_au_journal() {
    let b = banc();
    b.ecrire("a.txt", b"a", T0);
    b.ecrire("b.txt", b"b", T0);
    b.pannes(PannesMemoire {
        perdre_connexion_apres: Some(0),
        ..Default::default()
    });
    let r = b.lancer(&b.profil(Mode::Miroir), false);
    assert!(r.abandon.is_some(), "{r:?}");
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    let lignes: Vec<&str> = journal
        .lines()
        .filter(|l| l.contains("ERREUR") && l.contains("connexion perdue"))
        .collect();
    assert_eq!(lignes.len(), 1, "{journal}");
    assert_eq!(r.erreurs.len(), 1, "{r:?}");
}
