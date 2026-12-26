//! Lot D : compression et chiffrement de la destination (archives ZIP), de bout
//! en bout par le moteur. Les archives sont relues avec la crate `zip`, comme le
//! ferait un outil tiers.

use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::compression::{lire_marqueur, lister_archive};
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Chiffrement, Coffre, Erreur, Mode,
    ModeCompression, OptionsLancement, Profil, Rapport, Secret,
};
use tempfile::TempDir;
use zip::ZipArchive;

const T0: i64 = 1_700_000_000;
const MDP: &str = "mot de passe d'essai ✓";

struct Banc {
    tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    journaux: PathBuf,
    options: OptionsLancement,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    let d = tmp.path().join("droite");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    let mut coffre = Coffre::en_memoire();
    coffre.definir("cle", Secret::nouveau("u", MDP)).unwrap();
    Banc {
        journaux: tmp.path().join("journaux"),
        options: OptionsLancement {
            coffre: Some(Arc::new(coffre)),
            ..OptionsLancement::default()
        },
        g,
        d,
        tmp,
    }
}

impl Banc {
    fn profil(&self, mode: Mode, compression: ModeCompression) -> Profil {
        let mut p = Profil::nouveau("essai", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p.compression.mode = compression;
        p
    }
    fn chiffre(&self, mut p: Profil) -> Profil {
        p.compression.chiffrement = Chiffrement::Aes256;
        p.compression.mot_de_passe = "cle".into();
        p
    }
    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer_avec_options(p, simulation, &self.journaux, &self.options).unwrap()
    }
    fn archive(&self) -> PathBuf {
        self.d.join("essai.zip")
    }
}

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, contenu).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime as u64))
        .unwrap();
}

/// Contenu d'une entrée d'une archive (déchiffrée avec `mdp` si fourni).
fn lire_entree(zip: &Path, nom: &str, mdp: Option<&str>) -> String {
    let mut a = ZipArchive::new(BufReader::new(fs::File::open(zip).unwrap())).unwrap();
    let mut s = String::new();
    match mdp {
        Some(m) => a
            .by_name_decrypt(nom, m.as_bytes())
            .unwrap()
            .read_to_string(&mut s),
        None => a.by_name(nom).unwrap().read_to_string(&mut s),
    }
    .unwrap();
    s
}

fn noms(zip: &Path) -> Vec<String> {
    let mut v: Vec<String> = lister_archive(zip, None, None, false)
        .unwrap()
        .into_iter()
        .map(|e| e.nom)
        .collect();
    v.sort();
    v
}

/// Photographie d'un dossier : chemins, tailles et contenus.
fn photo(racine: &Path) -> Vec<(String, Vec<u8>)> {
    fn rec(base: &Path, dossier: &Path, v: &mut Vec<(String, Vec<u8>)>) {
        if let Ok(l) = fs::read_dir(dossier) {
            for e in l {
                let e = e.unwrap();
                let rel = e
                    .path()
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if e.path().is_dir() {
                    v.push((format!("{rel}/"), Vec::new()));
                    rec(base, &e.path(), v);
                } else {
                    v.push((rel, fs::read(e.path()).unwrap()));
                }
            }
        }
    }
    let mut v = Vec::new();
    rec(racine, racine, &mut v);
    v.sort();
    v
}

// ======================================================================
// par_fichier
// ======================================================================

#[test]
fn par_fichier_un_zip_par_fichier_et_second_passage_vide() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu de a", T0);
    ecrire(&b.g, "sous/b.txt", "contenu de b", T0 + 5);
    ecrire(&b.g, "photo.png", "pas vraiment une image", T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::ParFichier);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.copies, r.dossiers_crees), (3, 1));
    for (zip, nom, contenu) in [
        ("a.txt.zip", "a.txt", "contenu de a"),
        ("sous/b.txt.zip", "b.txt", "contenu de b"),
        ("photo.png.zip", "photo.png", "pas vraiment une image"),
    ] {
        let z = b.d.join(zip);
        assert_eq!(noms(&z), [nom], "une seule entrée dans {zip}");
        assert_eq!(lire_entree(&z, nom, None), contenu);
        assert!(lire_marqueur(&z)
            .unwrap()
            .unwrap()
            .starts_with("syncrust:par_fichier:"));
    }
    assert!(!b.d.join("a.txt").exists(), "aucun fichier non compressé");
    // La date d'origine est stockée exactement.
    let e = &lister_archive(&b.d.join("sous/b.txt.zip"), None, None, false).unwrap()[0];
    assert_eq!((e.mtime, e.taille), (T0 + 5, 12));

    // Deuxième passage : rien à faire, archives non réécrites.
    let avant = photo(&b.d);
    let r2 = b.lancer(&p, false);
    assert_eq!(code_retour(&r2), 0, "{r2:?}");
    assert_eq!((r2.copies, r2.suppressions, r2.dossiers_crees), (0, 0, 0));
    assert_eq!(photo(&b.d), avant);
}

#[test]
fn par_fichier_fichier_modifie_remplace() {
    let b = banc();
    ecrire(&b.g, "a.txt", "version 1", T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::ParFichier);
    b.lancer(&p, false);
    ecrire(&b.g, "a.txt", "version 2, plus longue", T0 + 60);
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.erreurs.len()), (1, 0), "{r:?}");
    assert_eq!(
        lire_entree(&b.d.join("a.txt.zip"), "a.txt", None),
        "version 2, plus longue"
    );
    assert!(!photo(&b.d)
        .iter()
        .any(|(n, _)| n.ends_with(".syncrust.tmp")));
}

#[test]
fn par_fichier_miroir_supprime_le_zip_orphelin_et_son_dossier() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "sous/b.txt", "b", T0);
    let p = b.profil(Mode::Miroir, ModeCompression::ParFichier);
    b.lancer(&p, false);
    assert!(b.d.join("sous/b.txt.zip").exists());
    fs::remove_dir_all(b.g.join("sous")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(r.suppressions, 2, "le zip puis son dossier");
    assert!(!b.d.join("sous").exists());
    assert!(b.d.join("a.txt.zip").exists());
}

#[test]
fn par_fichier_etrangers_intacts_et_signales() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "faux", "contenu source", T0);
    // Dans la destination : un fichier non zip, une archive sans marqueur, qui
    // porte précisément le nom qu'écrirait SyncRust pour « faux ».
    fs::write(b.d.join("notes.txt"), b"mes notes").unwrap();
    let faux_zip = {
        let mut zw = zip::ZipWriter::new(fs::File::create(b.d.join("faux.zip")).unwrap());
        zw.start_file("perso.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zw, b"archive de l'utilisateur").unwrap();
        zw.finish().unwrap();
        fs::read(b.d.join("faux.zip")).unwrap()
    };
    let p = b.profil(Mode::Miroir, ModeCompression::ParFichier);
    let (plan, avertissements) = calculer_plan(&p, &b.options).unwrap();
    assert!(
        avertissements.iter().any(|a| a.contains("notes.txt")),
        "{avertissements:?}"
    );
    assert!(
        avertissements.iter().any(|a| a.contains("faux.zip")),
        "{avertissements:?}"
    );
    assert!(plan
        .actions
        .iter()
        .all(|a| !format!("{a:?}").contains("notes")));
    let r = b.lancer(&p, false);
    // « faux » ne peut pas être écrit : erreur, l'archive de l'utilisateur est intacte.
    assert_eq!(r.erreurs.len(), 1, "{r:?}");
    assert!(r.erreurs[0].contains("faux.zip") && r.erreurs[0].contains("jamais remplacée"));
    assert_eq!(code_retour(&r), 2);
    assert_eq!(fs::read(b.d.join("faux.zip")).unwrap(), faux_zip);
    assert_eq!(fs::read(b.d.join("notes.txt")).unwrap(), b"mes notes");
    assert!(b.d.join("a.txt.zip").exists());
    // Le miroir ne supprime pas non plus les étrangers quand « faux » disparaît.
    fs::remove_file(b.g.join("faux")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(fs::read(b.d.join("faux.zip")).unwrap(), faux_zip);
    assert_eq!(fs::read(b.d.join("notes.txt")).unwrap(), b"mes notes");
}

#[test]
fn par_fichier_versions_dans_srv() {
    let b = banc();
    ecrire(&b.g, "a.txt", "v1", T0);
    let mut p = b.profil(Mode::Sauvegarde, ModeCompression::ParFichier);
    p.versions.droite = true;
    b.lancer(&p, false);
    ecrire(&b.g, "a.txt", "v2", T0 + 30);
    let r = b.lancer(&p, false);
    assert_eq!(
        (r.copies, r.versions_creees, r.erreurs.len()),
        (1, 1, 0),
        "{r:?}"
    );
    let srv = b.d.join("$SRV$");
    let versions: Vec<_> = fs::read_dir(&srv)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(versions.len(), 1);
    let nom = versions[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        nom.starts_with("a.txt [") && nom.ends_with("].zip"),
        "{nom}"
    );
    assert_eq!(lire_entree(&versions[0], "a.txt", None), "v1");
    assert_eq!(lire_entree(&b.d.join("a.txt.zip"), "a.txt", None), "v2");
    // La version n'est pas vue comme un fichier de la destination.
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.suppressions), (0, 0), "{r:?}");
}

#[test]
fn par_fichier_chiffre_aes() {
    let b = banc();
    ecrire(&b.g, "secret.txt", "très confidentiel", T0);
    let mut p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::ParFichier));
    p.copie.verifier = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let z = b.d.join("secret.txt.zip");
    assert_eq!(
        lire_entree(&z, "secret.txt", Some(MDP)),
        "très confidentiel"
    );
    assert!(
        lister_archive(&z, None, None, true).is_err(),
        "sans mot de passe"
    );
    let e = lister_archive(&z, None, Some("faux"), true).unwrap_err();
    assert!(
        matches!(e, Erreur::Archive(_)) && e.to_string().contains("mot de passe"),
        "{e}"
    );
    // Le chiffrement ne se voit pas dans les octets de l'archive.
    assert!(!fs::read(&z)
        .unwrap()
        .windows(10)
        .any(|w| w == b"confidenti".as_slice()));
    // Le mot de passe n'apparaît nulle part dans le journal.
    let journal = syncrust_core::journal::lire_texte(&r.journal.unwrap()).unwrap();
    assert!(
        !journal.contains(MDP) && journal.contains("AES-256"),
        "{journal}"
    );
    // Deuxième passage : rien.
    assert_eq!(b.lancer(&p, false).copies, 0);
}

// ======================================================================
// unique
// ======================================================================

#[test]
fn unique_creation_puis_second_passage_sans_reecriture() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu de a", T0);
    ecrire(&b.g, "sous/b.txt", "contenu de b", T0 + 5);
    ecrire(&b.g, "vide/.garde", "", T0);
    fs::create_dir_all(b.g.join("dossier vide")).unwrap();
    ecrire(&b.g, "Éléphant/日本語.txt", "unicode", T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let z = b.archive();
    assert_eq!(
        noms(&z),
        [
            "a.txt",
            "dossier vide/",
            "sous/",
            "sous/b.txt",
            "vide/",
            "vide/.garde",
            "Éléphant/",
            "Éléphant/日本語.txt"
        ]
    );
    assert_eq!(lire_entree(&z, "Éléphant/日本語.txt", None), "unicode");
    assert_eq!(
        lire_marqueur(&z).unwrap().as_deref(),
        Some("syncrust:unique:1")
    );
    let es = lister_archive(&z, None, None, true).unwrap();
    assert_eq!(
        es.iter().find(|e| e.nom == "sous/b.txt").unwrap().mtime,
        T0 + 5
    );
    assert_eq!(photo(&b.d).len(), 1, "seule l'archive est à destination");

    // Deuxième passage : aucune réécriture (octets et date identiques).
    let octets = fs::read(&z).unwrap();
    let date = fs::metadata(&z).unwrap().modified().unwrap();
    let r2 = b.lancer(&p, false);
    assert_eq!(code_retour(&r2), 0, "{r2:?}");
    assert_eq!((r2.copies, r2.suppressions, r2.dossiers_crees), (0, 0, 0));
    assert_eq!(fs::read(&z).unwrap(), octets);
    assert_eq!(fs::metadata(&z).unwrap().modified().unwrap(), date);
}

#[test]
fn unique_modification_ajout_et_miroir_retire_une_entree() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a v1", T0);
    ecrire(&b.g, "b.txt", "b v1", T0);
    ecrire(&b.g, "sous/c.txt", "c v1", T0);
    let p = b.profil(Mode::Miroir, ModeCompression::Unique);
    b.lancer(&p, false);
    ecrire(&b.g, "a.txt", "a v2 modifié", T0 + 100);
    ecrire(&b.g, "nouveau.txt", "tout neuf", T0 + 100);
    fs::remove_file(b.g.join("b.txt")).unwrap();
    fs::remove_dir_all(b.g.join("sous")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.copies, r.suppressions), (2, 3), "{r:?}");
    let z = b.archive();
    assert_eq!(noms(&z), ["a.txt", "nouveau.txt"]);
    assert_eq!(lire_entree(&z, "a.txt", None), "a v2 modifié");
    assert_eq!(lire_entree(&z, "nouveau.txt", None), "tout neuf");
    assert!(!photo(&b.d).iter().any(|(n, _)| n.contains("syncrust.tmp")));
    // Converge : plus rien au passage suivant.
    let octets = fs::read(&z).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.suppressions), (0, 0));
    assert_eq!(fs::read(&z).unwrap(), octets);
}

#[test]
fn unique_sauvegarde_ne_supprime_rien_de_l_archive() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    ecrire(&b.g, "b.txt", "b", T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    b.lancer(&p, false);
    fs::remove_file(b.g.join("b.txt")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.suppressions), (0, 0), "{r:?}");
    assert_eq!(noms(&b.archive()), ["a.txt", "b.txt"]);
}

#[test]
fn unique_aes_entrees_inchangees_recopiees_brutes() {
    let b = banc();
    ecrire(&b.g, "a.txt", "contenu a", T0);
    ecrire(&b.g, "b.txt", "contenu b", T0);
    let mut p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::Unique));
    p.copie.verifier = true;
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    let z = b.archive();
    assert_eq!(lire_entree(&z, "a.txt", Some(MDP)), "contenu a");
    let es = lister_archive(&z, Some(&b.options.coffre.clone().unwrap()), None, true).unwrap();
    assert!(es.iter().all(|e| e.chiffree));
    // Relecture avec le bon mot de passe passe, avec un mauvais elle échoue.
    assert!(lister_archive(&z, None, Some(MDP), true).is_ok());
    let e = lister_archive(&z, None, Some("mauvais"), true).unwrap_err();
    assert!(
        e.to_string().contains("mot de passe") && !e.to_string().contains("mauvais"),
        "{e}"
    );
    // Octets bruts de b.txt avant la modification de a.txt.
    let brut = |zip: &Path, nom: &str| {
        let mut a = ZipArchive::new(BufReader::new(fs::File::open(zip).unwrap())).unwrap();
        let mut f = a.by_name_raw(nom.as_bytes()).unwrap();
        let mut v = Vec::new();
        f.read_to_end(&mut v).unwrap();
        v
    };
    let avant = brut(&z, "b.txt");
    ecrire(&b.g, "a.txt", "contenu a modifié", T0 + 50);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(
        brut(&z, "b.txt"),
        avant,
        "b.txt recopié brut, sans déchiffrement"
    );
    assert_eq!(lire_entree(&z, "a.txt", Some(MDP)), "contenu a modifié");
    assert_eq!(lire_entree(&z, "b.txt", Some(MDP)), "contenu b");
}

#[test]
fn unique_interruption_laisse_l_ancienne_archive_intacte() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a v1", T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    b.lancer(&p, false);
    let z = b.archive();
    let avant = fs::read(&z).unwrap();
    // Le temporaire ne peut pas être créé (un dossier porte son nom) : chaque
    // écriture échoue, `max_erreurs` interrompt l'exécution.
    fs::create_dir(b.d.join("essai.zip.syncrust.tmp")).unwrap();
    ecrire(&b.g, "a.txt", "a v2", T0 + 10);
    ecrire(&b.g, "b.txt", "b", T0);
    ecrire(&b.g, "c.txt", "c", T0);
    let mut p2 = p.clone();
    p2.garde.max_erreurs = Some(0);
    let r = b.lancer(&p2, false);
    assert!(r.abandon.is_some(), "{r:?}");
    assert_eq!(code_retour(&r), 3);
    assert_eq!(fs::read(&z).unwrap(), avant);
    // Sans `max_erreurs` : erreurs signalées, archive toujours intacte.
    let r = b.lancer(&p, false);
    assert!(!r.erreurs.is_empty(), "{r:?}");
    assert_eq!(code_retour(&r), 2);
    assert_eq!(fs::read(&z).unwrap(), avant);
}

#[test]
fn unique_un_reste_de_temporaire_est_remplace() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    fs::write(b.d.join("essai.zip.syncrust.tmp"), b"reste d'un plantage").unwrap();
    let p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(noms(&b.archive()), ["a.txt"]);
    assert!(!b.d.join("essai.zip.syncrust.tmp").exists());
}

#[test]
fn unique_garde_fou_miroir_source_videe_abandonne() {
    let b = banc();
    for i in 0..5 {
        ecrire(&b.g, &format!("f{i}.txt"), "x", T0);
    }
    let mut p = b.profil(Mode::Miroir, ModeCompression::Unique);
    b.lancer(&p, false);
    let z = b.archive();
    let avant = fs::read(&z).unwrap();
    for i in 0..5 {
        fs::remove_file(b.g.join(format!("f{i}.txt"))).unwrap();
    }
    p.garde_suppression_pct = 50;
    let r = b.lancer(&p, false);
    assert!(r.abandon.is_some(), "{r:?}");
    assert_eq!(code_retour(&r), 3);
    assert_eq!(fs::read(&z).unwrap(), avant, "archive intacte");
    assert!(!b.d.join("essai.zip.syncrust.tmp").exists());
}

#[test]
fn unique_archive_sans_marqueur_jamais_remplacee() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let z = b.archive();
    let mut zw = zip::ZipWriter::new(fs::File::create(&z).unwrap());
    zw.start_file("perso.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(&mut zw, b"a moi").unwrap();
    zw.finish().unwrap();
    let avant = fs::read(&z).unwrap();
    for mode in [Mode::Sauvegarde, Mode::Miroir] {
        let p = b.profil(mode, ModeCompression::Unique);
        let e = calculer_plan(&p, &b.options).unwrap_err();
        assert!(matches!(e, Erreur::Archive(_)), "{e}");
        let e = lancer_avec_options(&p, false, &b.journaux, &b.options).unwrap_err();
        assert!(e.to_string().contains("marqueur"), "{e}");
        assert_eq!(fs::read(&z).unwrap(), avant);
    }
}

#[test]
fn unique_non_compresses_et_niveau_zero_stockes() {
    let b = banc();
    let gros = "abcdefgh".repeat(2000);
    ecrire(&b.g, "photo.PNG", &gros, T0);
    ecrire(&b.g, "texte.txt", &gros, T0);
    let p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    b.lancer(&p, false);
    let es = lister_archive(&b.archive(), None, None, false).unwrap();
    let t = |n: &str| es.iter().find(|e| e.nom == n).unwrap().clone();
    assert_eq!(t("photo.PNG").taille_compressee, 16_000, "stocké");
    assert!(t("texte.txt").taille_compressee < 1_000, "compressé");
    // Niveau 0 : tout est stocké.
    let b2 = banc();
    ecrire(&b2.g, "texte.txt", &gros, T0);
    let mut p = b2.profil(Mode::Sauvegarde, ModeCompression::Unique);
    p.compression.niveau = 0;
    b2.lancer(&p, false);
    let es = lister_archive(&b2.archive(), None, None, false).unwrap();
    assert_eq!(es[0].taille_compressee, 16_000);
}

// ======================================================================
// Transverse : simulation, cohérence, nom d'archive
// ======================================================================

#[test]
fn simulation_sans_aucune_ecriture() {
    for compression in [ModeCompression::ParFichier, ModeCompression::Unique] {
        let b = banc();
        ecrire(&b.g, "a.txt", "a", T0);
        ecrire(&b.g, "sous/b.txt", "b", T0);
        let p = b.profil(Mode::Miroir, compression);
        // Droite vide : rien n'est créé en simulation.
        let r = b.lancer(&p, true);
        assert_eq!(
            (r.copies, r.dossiers_crees, r.simulation),
            (2, 1, true),
            "{r:?}"
        );
        assert_eq!(photo(&b.d), Vec::new(), "{compression:?}");
        // Droite déjà sauvegardée : modifications et suppressions simulées.
        b.lancer(&p, false);
        ecrire(&b.g, "a.txt", "a modifié", T0 + 20);
        fs::remove_dir_all(b.g.join("sous")).unwrap();
        let avant = photo(&b.d);
        let r = b.lancer(&p, true);
        assert_eq!((r.copies, r.suppressions), (1, 2), "{compression:?} {r:?}");
        assert_eq!(photo(&b.d), avant, "{compression:?}");
    }
}

#[test]
fn simulation_chiffree_sans_ecriture() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::Unique));
    let r = b.lancer(&p, true);
    assert_eq!(r.copies, 1);
    assert!(photo(&b.d).is_empty());
}

#[test]
fn refus_de_coherence() {
    let b = banc();
    let refuse = |p: &Profil, fragment: &str| {
        let e = lancer_avec_options(p, true, &b.journaux, &b.options).unwrap_err();
        assert!(
            matches!(e, Erreur::Profil(_)) && e.to_string().contains(fragment),
            "{e}"
        );
        let e = calculer_plan(p, &b.options).unwrap_err();
        assert!(e.to_string().contains(fragment), "{e}");
    };
    // Synchro + compression.
    refuse(&b.profil(Mode::Synchro, ModeCompression::Unique), "synchro");
    refuse(
        &b.profil(Mode::Synchro, ModeCompression::ParFichier),
        "synchro",
    );
    // Versions + archive unique.
    let mut p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    p.versions.droite = true;
    refuse(&p, "versions");
    // Nom d'archive invalide.
    for nom in ["", "a/b.zip", "a\\b.zip", "c:x.zip", ".."] {
        let mut p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
        p.compression.nom_archive = nom.into();
        refuse(&p, "nom_archive");
    }
    // AES sans mot de passe.
    let mut p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    p.compression.chiffrement = Chiffrement::Aes256;
    refuse(&p, "mot_de_passe");
}

#[test]
fn secret_introuvable_message_clair_sans_fuite() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::Unique));
    p.compression.mot_de_passe = "inconnu".into();
    let e = lancer_avec_options(&p, false, &b.journaux, &b.options).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e}");
    assert!(e.to_string().contains("inconnu") && !e.to_string().contains(MDP));
    assert!(photo(&b.d).is_empty());
    // Sans coffre du tout.
    let sans = OptionsLancement::default();
    let p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::Unique));
    let e = lancer_avec_options(&p, false, &b.journaux, &sans).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e}");
}

#[test]
fn secret_introuvable_ne_cree_pas_le_dossier_destination() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    fs::remove_dir(&b.d).unwrap();
    let mut p = b.chiffre(b.profil(Mode::Sauvegarde, ModeCompression::Unique));
    p.compression.mot_de_passe = "inexistant".into();
    let e = lancer_avec_options(&p, false, &b.journaux, &b.options).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e}");
    assert!(!b.d.exists(), "le dossier destination ne doit pas exister");
}

#[test]
fn nom_d_archive_personnalise_et_variables() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    let mut p = b.profil(Mode::Sauvegarde, ModeCompression::Unique);
    p.compression.nom_archive = "sauvegarde_%PROFILENAME%.zip".into();
    b.lancer(&p, false);
    assert!(
        b.d.join("sauvegarde_essai.zip").exists(),
        "{:?}",
        photo(&b.d)
    );
}

#[test]
fn les_autres_fichiers_de_la_destination_sont_ignores_en_mode_unique() {
    let b = banc();
    ecrire(&b.g, "a.txt", "a", T0);
    fs::write(b.d.join("autre.txt"), b"a moi").unwrap();
    let p = b.profil(Mode::Miroir, ModeCompression::Unique);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!(fs::read(b.d.join("autre.txt")).unwrap(), b"a moi");
}

#[test]
fn le_profil_se_relit_avec_ses_champs_de_compression() {
    // Aller-retour TOML d'un profil compressé et chiffré (exemple B du plan).
    let texte = r#"
nom = "Projets chiffrés"
gauche = "g"
droite = "d"
mode = "sauvegarde"

[compression]
mode = "unique"
nom_archive = "projets_%AUTOINC%.zip"
niveau = 6
chiffrement = "aes256"
mot_de_passe = "archive-projets"
non_compresses = ["jpg", "png"]
"#;
    let p: Profil = toml::from_str(texte).unwrap();
    assert_eq!(p.compression.mode, ModeCompression::Unique);
    assert_eq!(p.compression.chiffrement, Chiffrement::Aes256);
    p.verifier_coherence().unwrap();
}
