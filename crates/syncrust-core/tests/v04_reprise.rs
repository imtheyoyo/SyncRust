//! Lot B v0.4 : reprise d'un transfert d'une exécution à l'autre (registre
//! `<nom>.reprise.json`), en envoi (local → mémoire) et en téléchargement
//! (mémoire → local).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::distant::memoire::{EmplacementMemoire, FabriqueMemoire, PannesMemoire};
use syncrust_core::distant::reprise::RegistreReprise;
use syncrust_core::{
    code_retour, lancer_avec_options, CoteProfil, Mode, OptionsDistant, OptionsLancement, Profil,
    Rapport,
};

const T0: i64 = 1_700_000_000;
const URL: &str = "ftp://nas/x";

fn donnees(n: usize, graine: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(graine))
        .collect()
}

fn ecrire(p: &Path, contenu: &[u8], mtime: i64) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, contenu).unwrap();
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime as u64))
        .unwrap();
}

struct Banc {
    tmp: tempfile::TempDir,
    local: PathBuf,
    distant: EmplacementMemoire,
    o: OptionsLancement,
}

/// `envoi` : gauche locale, droite distante ; sinon l'inverse.
fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    fs::create_dir_all(&local).unwrap();
    let distant = EmplacementMemoire::nouveau("nas");
    // Coupure définitive : aucune reprise dans l'exécution.
    distant.etat().essais = 0;
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    fabrique.enregistrer(URL, &distant).unwrap();
    Banc {
        local,
        distant,
        o: OptionsLancement {
            distant: Some(fabrique),
            ..Default::default()
        },
        tmp,
    }
}

impl Banc {
    fn profil(&self, envoi: bool) -> Profil {
        let options = OptionsDistant {
            reprise_seuil_mo: 0,
            ..Default::default()
        };
        let mut p = if envoi {
            let mut p = Profil::nouveau("rep", &self.local, URL, Mode::Sauvegarde);
            p.distant.droite = Some(options);
            p
        } else {
            let mut p = Profil::nouveau("rep", URL, &self.local, Mode::Sauvegarde);
            p.distant.gauche = Some(options);
            p
        };
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p
    }

    fn registre(&self) -> PathBuf {
        self.tmp.path().join("etat").join("rep.reprise.json")
    }

    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        lancer_avec_options(p, simulation, &self.tmp.path().join("j"), &self.o).unwrap()
    }

    fn couper(&self, n: u64) {
        self.distant.configurer(PannesMemoire {
            couper_apres_octets: Some(n),
            ..Default::default()
        });
    }
}

#[test]
fn envoi_repris_au_passage_suivant() {
    let b = banc();
    let p = b.profil(true);
    let contenu = donnees(100_000, 1);
    ecrire(&b.local.join("gros.bin"), &contenu, T0);
    b.couper(30_000);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 2, "{r:?}");
    assert_eq!(
        b.distant.contenu("gros.bin.syncrust.tmp").unwrap().len(),
        30_000
    );
    let reg = RegistreReprise::charger(&p).unwrap();
    assert!(reg.chercher(CoteProfil::Droite, "gros.bin").is_some());
    // Passage suivant : source inchangée, recouvrement juste : reprise.
    b.distant.configurer(PannesMemoire::default());
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.reprises, r.octets_repris), (1, 30_000));
    assert_eq!(b.distant.contenu("gros.bin").unwrap(), contenu);
    assert_eq!(b.distant.chemins(), vec!["gros.bin"]);
    assert!(!b.registre().exists(), "registre vidé, fichier supprimé");
}

#[test]
fn temporaire_de_reprise_sans_avertissement_de_nom_reserve() {
    let b = banc();
    let p = b.profil(true);
    ecrire(&b.local.join("gros.bin"), &donnees(100_000, 1), T0);
    b.couper(30_000);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 2, "{r:?}");
    // Un temporaire étranger au registre reste signalé.
    b.distant
        .ajouter_fichier("autre.bin.syncrust.tmp", b"reste", T0);
    b.distant.configurer(PannesMemoire::default());
    let r = b.lancer(&p, false);
    assert_eq!(r.reprises, 1, "{r:?}");
    let journal = syncrust_core::journal::lire_texte(r.journal.as_ref().unwrap()).unwrap();
    assert!(
        !journal.contains("gros.bin.syncrust.tmp (côté"),
        "temporaire repris signalé comme ignoré : {journal}"
    );
    assert!(
        journal.contains("élément au nom réservé ignoré : autre.bin.syncrust.tmp (côté droite)"),
        "{journal}"
    );
}

#[test]
fn source_modifiee_reprise_refusee() {
    let b = banc();
    let p = b.profil(true);
    ecrire(&b.local.join("gros.bin"), &donnees(100_000, 1), T0);
    b.couper(30_000);
    b.lancer(&p, false);
    // La source change (même taille, autre date et contenu) : on recommence.
    let nouveau = donnees(100_000, 9);
    ecrire(&b.local.join("gros.bin"), &nouveau, T0 + 100);
    b.distant.configurer(PannesMemoire::default());
    let r = b.lancer(&p, false);
    assert_eq!((code_retour(&r), r.reprises), (0, 0), "{r:?}");
    assert_eq!(b.distant.contenu("gros.bin").unwrap(), nouveau);
}

#[test]
fn recouvrement_faux_recommence_a_zero() {
    let b = banc();
    let p = b.profil(true);
    let contenu = donnees(100_000, 1);
    ecrire(&b.local.join("gros.bin"), &contenu, T0);
    b.couper(30_000);
    b.lancer(&p, false);
    // Le temporaire est altéré sur le serveur entre les deux passages.
    b.distant.configurer(PannesMemoire::default());
    let mut t = b.distant.contenu("gros.bin.syncrust.tmp").unwrap();
    t[29_999] ^= 0xff;
    b.distant.ajouter_fichier("gros.bin.syncrust.tmp", &t, T0);
    let r = b.lancer(&p, false);
    assert_eq!((code_retour(&r), r.reprises), (0, 0), "{r:?}");
    assert_eq!(b.distant.contenu("gros.bin").unwrap(), contenu);
}

#[test]
fn simulation_n_ecrit_jamais_le_registre() {
    let b = banc();
    let p = b.profil(true);
    ecrire(&b.local.join("gros.bin"), &donnees(100_000, 1), T0);
    // Simulation : aucun registre créé.
    b.lancer(&p, true);
    assert!(!b.registre().exists());
    // Registre existant : inchangé par une simulation.
    b.couper(30_000);
    b.lancer(&p, false);
    let avant = fs::read(b.registre()).unwrap();
    b.distant.configurer(PannesMemoire::default());
    let r = b.lancer(&p, true);
    assert_eq!(r.copies, 1);
    assert_eq!(fs::read(b.registre()).unwrap(), avant);
    assert_eq!(
        b.distant.contenu("gros.bin.syncrust.tmp").unwrap().len(),
        30_000
    );
}

#[test]
fn sous_le_seuil_pas_de_registre_et_temporaire_supprime() {
    let b = banc();
    let mut p = b.profil(true);
    p.distant.droite.as_mut().unwrap().reprise_seuil_mo = 8;
    ecrire(&b.local.join("petit.bin"), &donnees(100_000, 1), T0);
    b.couper(30_000);
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 2);
    assert!(!b.registre().exists());
    assert!(b.distant.chemins().is_empty(), "{:?}", b.distant.chemins());
}

#[test]
fn telechargement_repris_au_passage_suivant() {
    let b = banc();
    let p = b.profil(false);
    let contenu = donnees(200_000, 3);
    b.distant.ajouter_fichier("gros.bin", &contenu, T0);
    b.distant.configurer(PannesMemoire {
        couper_lecture_apres_octets: Some(70_000),
        ..Default::default()
    });
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 2, "{r:?}");
    let tmp = b.local.join("gros.bin.syncrust.tmp");
    assert_eq!(fs::metadata(&tmp).unwrap().len(), 70_000);
    assert!(!b.local.join("gros.bin").exists());
    assert!(RegistreReprise::charger(&p)
        .unwrap()
        .chercher(CoteProfil::Droite, "gros.bin")
        .is_some());
    b.distant.configurer(PannesMemoire::default());
    let r = b.lancer(&p, false);
    assert_eq!(code_retour(&r), 0, "{r:?}");
    assert_eq!((r.reprises, r.octets_repris), (1, 70_000));
    assert_eq!(fs::read(b.local.join("gros.bin")).unwrap(), contenu);
    assert!(!tmp.exists());
    assert!(!b.registre().exists());
}
