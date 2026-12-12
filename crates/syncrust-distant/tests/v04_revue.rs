//! Correctifs de la relecture indépendante de la v0.4 : moteur complet avec la
//! vraie fabrique, contre les serveurs de test (FTP et SFTP).

#![allow(dead_code, unused_imports)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use syncrust_core::{
    calculer_plan, lancer_avec_options, Coffre, Mode, OptionsDistant, OptionsLancement, Profil,
    Rapport, Secret,
};
use syncrust_distant::Fabrique;
use syncrust_serveurs_test::{InfosServeurs, OptionsServeurs, Pannes, Protocoles, Serveurs};

const T: u64 = 1_700_000_000;

/// Protocole d'un côté.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum P {
    Ftp,
    Sftp,
}

struct Banc {
    t: tempfile::TempDir,
    serveurs: Serveurs,
    infos: InfosServeurs,
    coffre: Arc<Coffre>,
}

impl Banc {
    fn nouveau() -> Banc {
        let t = tempfile::tempdir().unwrap();
        let serveurs =
            Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().join("srv"))).unwrap();
        let infos = serveurs.infos();
        let mut coffre = Coffre::en_memoire();
        for c in &infos.comptes {
            let id = match (c.protocole, c.utilisateur.as_str()) {
                ("ftp", _) => "ftp",
                (_, "sftptest") => "sftp",
                _ => continue,
            };
            coffre
                .definir(id, Secret::nouveau(&c.utilisateur, &c.mot_de_passe))
                .unwrap();
        }
        fs::create_dir_all(t.path().join("local")).unwrap();
        Banc {
            t,
            serveurs,
            infos,
            coffre: Arc::new(coffre),
        }
    }

    fn url(&self, p: P, chemin: &str) -> String {
        match p {
            P::Ftp => format!("ftp://127.0.0.1:{}/{chemin}", self.infos.ftp),
            P::Sftp => format!("sftp://127.0.0.1:{}/{chemin}", self.infos.sftp),
        }
    }

    fn racine(&self, p: P) -> &Path {
        match p {
            P::Ftp => &self.infos.racine_ftp,
            P::Sftp => &self.infos.racine_sftp,
        }
    }

    fn serveur(&self, p: P, rel: &str) -> PathBuf {
        self.racine(p).join(rel)
    }

    fn local(&self, rel: &str) -> PathBuf {
        self.t.path().join("local").join(rel)
    }

    fn options(&self, p: P) -> OptionsDistant {
        OptionsDistant {
            identifiant: match p {
                P::Ftp => "ftp".into(),
                P::Sftp => "sftp".into(),
            },
            delai_operation_s: 3,
            delai_connexion_s: 10,
            pause_s: 0,
            ..Default::default()
        }
    }

    /// Profil distant (`g`, `chemin_g`) vers distant (`d`, `chemin_d`).
    fn profil_distants(&self, mode: Mode, g: P, chemin_g: &str, d: P, chemin_d: &str) -> Profil {
        let mut p = Profil::nouveau("essai", self.url(g, chemin_g), self.url(d, chemin_d), mode);
        p.dossier_etat = Some(self.t.path().join("etat"));
        p.distant.gauche = Some(self.options(g));
        p.distant.droite = Some(self.options(d));
        p
    }

    /// Profil local (gauche) vers distant (droite).
    fn profil_envoi(&self, mode: Mode, d: P, chemin: &str) -> Profil {
        let mut p = Profil::nouveau(
            "essai",
            self.local("").to_str().unwrap(),
            self.url(d, chemin),
            mode,
        );
        p.dossier_etat = Some(self.t.path().join("etat"));
        p.distant.droite = Some(self.options(d));
        p
    }

    /// Profil distant (gauche) vers local (droite).
    fn profil_reception(&self, mode: Mode, g: P, chemin: &str) -> Profil {
        let mut p = Profil::nouveau(
            "essai",
            self.url(g, chemin),
            self.local("").to_str().unwrap(),
            mode,
        );
        p.dossier_etat = Some(self.t.path().join("etat"));
        p.distant.gauche = Some(self.options(g));
        p
    }

    fn lancement(&self) -> OptionsLancement {
        OptionsLancement {
            coffre: Some(self.coffre.clone()),
            distant: Some(Arc::new(Fabrique)),
            dossier_donnees: Some(self.t.path().join("data")),
            verbeux: true,
            ..Default::default()
        }
    }

    fn essayer(&self, p: &Profil, simulation: bool) -> syncrust_core::Result<Rapport> {
        lancer_avec_options(
            p,
            simulation,
            &self.t.path().join("journaux"),
            &self.lancement(),
        )
    }

    fn lancer(&self, p: &Profil) -> Rapport {
        let r = self.essayer(p, false).unwrap();
        assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
        assert!(r.abandon.is_none(), "{:?}", r.abandon);
        r
    }

    fn texte_journaux(&self) -> String {
        let mut t = String::new();
        if let Ok(l) = fs::read_dir(self.t.path().join("journaux")) {
            for e in l.flatten() {
                t.push_str(&fs::read_to_string(e.path()).unwrap_or_default());
            }
        }
        t
    }

    fn configurer(&self, p: P, pannes: Pannes) {
        let pr = match p {
            P::Ftp => Protocoles::Ftp,
            P::Sftp => Protocoles::Sftp,
        };
        self.serveurs.configurer(pr, pannes);
    }
}

fn ecrire(chemin: &Path, contenu: &[u8], mtime: u64) {
    fs::create_dir_all(chemin.parent().unwrap()).unwrap();
    fs::write(chemin, contenu).unwrap();
    fs::File::options()
        .write(true)
        .open(chemin)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .unwrap();
}

/// Contenu non périodique, assez gros pour remplir plusieurs pipelines.
fn contenu(n: usize) -> Vec<u8> {
    let mut x: u32 = 0x9e37_79b9;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

// ------------------------------------------------------------------ 1. distant vers distant

/// Copie d'un serveur à l'autre (deux côtés distants), dans les deux sens de
/// la synchro : aucune panique, contenu identique.
fn distant_vers_distant(g: P, d: P) {
    let b = Banc::nouveau();
    let gros = contenu(1_500_000);
    ecrire(&b.serveur(g, "src/gros.bin"), &gros, T);
    ecrire(&b.serveur(g, "src/sous/petit.txt"), b"petit", T + 1);
    let p = b.profil_distants(Mode::Synchro, g, "src", d, "dst");
    let r = b.lancer(&p);
    assert_eq!(r.copies, 2, "{g:?} -> {d:?} : {r:?}");
    assert_eq!(fs::read(b.serveur(d, "dst/gros.bin")).unwrap(), gros);
    assert_eq!(
        fs::read(b.serveur(d, "dst/sous/petit.txt")).unwrap(),
        b"petit"
    );
    // Retour : un fichier créé à droite remonte à gauche.
    ecrire(&b.serveur(d, "dst/retour.bin"), &contenu(300_000), T + 5);
    let r = b.lancer(&p);
    assert_eq!(r.copies, 1, "{d:?} -> {g:?} : {r:?}");
    assert_eq!(
        fs::read(b.serveur(g, "src/retour.bin")).unwrap(),
        contenu(300_000)
    );
}

#[test]
fn sftp_vers_sftp_sans_panique() {
    distant_vers_distant(P::Sftp, P::Sftp);
}

#[test]
fn ftp_vers_sftp() {
    distant_vers_distant(P::Ftp, P::Sftp);
}

#[test]
fn sftp_vers_ftp() {
    distant_vers_distant(P::Sftp, P::Ftp);
}

#[test]
fn ftp_vers_ftp() {
    distant_vers_distant(P::Ftp, P::Ftp);
}

// ------------------------------------------------------------------ 2. racine distante absente

fn gauche_absente_refusee(g: P) {
    let b = Banc::nouveau();
    ecrire(&b.local("a.txt"), b"precieux", T);
    let p = b.profil_reception(Mode::Miroir, g, "absent");
    let attendu = format!("le dossier de gauche n'existe pas : {}", {
        let u = b.url(g, "absent");
        let (schema, reste) = u.split_once("://").unwrap();
        format!("{schema}://{reste}")
    });
    for simulation in [true, false] {
        let e = b.essayer(&p, simulation).unwrap_err().to_string();
        assert!(e.contains(&attendu), "{g:?} : {e}");
    }
    let e = calculer_plan(&p, &b.lancement()).unwrap_err().to_string();
    assert!(e.contains(&attendu), "{g:?} (plan) : {e}");
    assert_eq!(fs::read(b.local("a.txt")).unwrap(), b"precieux");
    // Le message ne contient aucun identifiant.
    assert!(!e.contains("ftptest") && !e.contains("sftptest"), "{e}");
}

#[test]
fn gauche_sftp_absente_refusee_au_plan_et_a_l_execution() {
    gauche_absente_refusee(P::Sftp);
}

#[test]
fn gauche_ftp_absente_refusee_au_plan_et_a_l_execution() {
    gauche_absente_refusee(P::Ftp);
}

#[test]
fn droite_absente_creee_et_droite_absente_en_synchro_avec_base_refusee() {
    for d in [P::Sftp, P::Ftp] {
        let b = Banc::nouveau();
        ecrire(&b.local("a.txt"), b"precieux", T);
        // Miroir : droite absente créée à la première écriture.
        let p = b.profil_envoi(Mode::Miroir, d, "neuf/sous");
        let r = b.lancer(&p);
        assert_eq!(r.copies, 1, "{d:?}");
        assert_eq!(
            fs::read(b.serveur(d, "neuf/sous/a.txt")).unwrap(),
            b"precieux"
        );
        // Synchro : première exécution (pas d'état de base), droite créée.
        let p = b.profil_envoi(Mode::Synchro, d, "synchro");
        b.lancer(&p);
        assert!(b.serveur(d, "synchro/a.txt").exists());
        // La droite disparaît : avec un état de base, refus (sinon le fichier
        // local serait supprimé comme « supprimé à droite »).
        fs::remove_dir_all(b.serveur(d, "synchro")).unwrap();
        for simulation in [true, false] {
            let e = b.essayer(&p, simulation).unwrap_err().to_string();
            assert!(
                e.contains("le dossier de droite n'existe pas"),
                "{d:?} : {e}"
            );
        }
        let e = calculer_plan(&p, &b.lancement()).unwrap_err().to_string();
        assert!(
            e.contains("le dossier de droite n'existe pas"),
            "{d:?} : {e}"
        );
        assert_eq!(fs::read(b.local("a.txt")).unwrap(), b"precieux");
    }
}

// ------------------------------------------------------------------ 13. 550 et autres refus FTP

#[test]
fn ftp_restauration_jamais_vers_un_fichier_dont_l_absence_n_est_pas_prouvee() {
    let b = Banc::nouveau();
    // Local et serveur identiques : aucune action. Sur le serveur, une mise
    // de côté d'une exécution interrompue, à côté du fichier en place.
    ecrire(&b.local("x.txt"), b"nouveau", T);
    ecrire(&b.serveur(P::Ftp, "dst/x.txt"), b"nouveau", T);
    ecrire(
        &b.serveur(P::Ftp, "dst/x.txt.ancien.syncrust.tmp"),
        b"ancien contenu",
        T - 100,
    );
    let p = b.profil_envoi(Mode::Miroir, P::Ftp, "dst");
    // SIZE refusé (502) : l'existence de x.txt n'est pas prouvée absente.
    b.configurer(
        P::Ftp,
        Pannes {
            refuser_size: true,
            ..Pannes::default()
        },
    );
    let _ = b.essayer(&p, false);
    assert_eq!(
        fs::read(b.serveur(P::Ftp, "dst/x.txt")).unwrap(),
        b"nouveau",
        "x.txt écrasé par la mise de côté :\n{}",
        b.texte_journaux()
    );
}

#[test]
fn ftp_size_refuse_n_est_pas_une_absence() {
    let b = Banc::nouveau();
    ecrire(&b.serveur(P::Ftp, "dst/a.txt"), b"serveur", T);
    let mut e = ouvrir(&b, P::Ftp, "dst", &b.options(P::Ftp));
    assert_eq!(e.taille("a.txt").unwrap(), Some(7));
    assert_eq!(e.taille("absent.txt").unwrap(), None);
    b.configurer(
        P::Ftp,
        Pannes {
            refuser_size: true,
            ..Pannes::default()
        },
    );
    assert!(e.taille("a.txt").is_err());
    assert!(e.taille("absent.txt").is_err());
}

// ------------------------------------------------------------------ 3. reconnexions SFTP bornées

/// Emplacement ouvert directement par la fabrique.
fn ouvrir(
    b: &Banc,
    p: P,
    chemin: &str,
    options: &OptionsDistant,
) -> Box<dyn syncrust_core::Emplacement> {
    ouvrir_url(&b.url(p, chemin), &b.coffre, options)
}

fn ouvrir_url(
    url: &str,
    coffre: &Coffre,
    options: &OptionsDistant,
) -> Box<dyn syncrust_core::Emplacement> {
    let cible = syncrust_core::analyser_url(url).unwrap().unwrap();
    let ctx = syncrust_core::distant::ContexteDistant {
        simulation: false,
        plan_seul: false,
        coffre: Some(coffre),
        dossier_donnees: None,
        confinement: None,
    };
    use syncrust_core::FabriqueDistant;
    Fabrique
        .ouvrir(&cible, options, &ctx, &mut syncrust_core::Journal::new())
        .unwrap()
        .emplacement
}

#[test]
fn sftp_delai_depasse_permanent_fin_en_temps_borne() {
    let b = Banc::nouveau();
    ecrire(&b.serveur(P::Sftp, "dst/a.txt"), b"un", T);
    let mut o = b.options(P::Sftp);
    o.essais = 1;
    o.delai_operation_s = 1;
    o.delai_connexion_s = 5;
    let (tx, rx) = std::sync::mpsc::channel();
    let (pret_tx, pret_rx) = std::sync::mpsc::channel();
    let (url, coffre) = (b.url(P::Sftp, "dst"), b.coffre.clone());
    let debut = Instant::now();
    // Fil détaché : avant le correctif, il bouclait sans fin.
    std::thread::spawn(move || {
        let mut e = ouvrir_url(&url, &coffre, &o);
        pret_tx.send(()).unwrap();
        // Laisse le temps au fil principal de poser la latence.
        std::thread::sleep(Duration::from_millis(300));
        let liste = e.lister_dossier("").map(|_| ());
        let taille = e.taille("a.txt").map(|_| ());
        let _ = tx.send((liste, taille));
    });
    pret_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    // Ouvert sans panne ; désormais chaque requête dépasse le délai.
    b.configurer(
        P::Sftp,
        Pannes {
            latence_ms: 2_500,
            ..Pannes::default()
        },
    );
    let (liste, taille) = rx
        .recv_timeout(Duration::from_secs(90))
        .expect("reconnexions sans fin");
    b.configurer(P::Sftp, Pannes::default());
    let liste = liste.unwrap_err();
    assert!(liste.fatale, "{liste:?}");
    let taille = taille.unwrap_err();
    assert!(taille.fatale, "{taille:?}");
    assert!(debut.elapsed() < Duration::from_secs(90));
}

// ------------------------------------------------------------------ 4. versions

#[test]
fn versions_comptees_seulement_pour_un_remplacement() {
    for d in [P::Sftp, P::Ftp] {
        let b = Banc::nouveau();
        ecrire(&b.local("a.txt"), b"v1", T);
        let mut p = b.profil_envoi(Mode::Miroir, d, "dst");
        p.versions.droite = true;
        let r = b.lancer(&p);
        assert_eq!((r.copies, r.versions_creees), (1, 0), "{d:?} : {r:?}");
        assert!(!b.serveur(d, "dst/$SRV$").exists(), "{d:?}");
        ecrire(&b.local("a.txt"), b"v2 plus long", T + 100);
        let r = b.lancer(&p);
        assert_eq!((r.copies, r.versions_creees), (1, 1), "{d:?} : {r:?}");
        let versions: Vec<_> = fs::read_dir(b.serveur(d, "dst/$SRV$"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(versions.len(), 1, "{d:?}");
        assert_eq!(fs::read(versions[0].path()).unwrap(), b"v1");
    }
}

// ------------------------------------------------------------------ 5. lignes de liste FTP

#[test]
fn ftp_list_mois_allemands_aucune_suppression_en_synchro() {
    let b = Banc::nouveau();
    let fichiers = [
        ("m03.txt", 1_678_838_400u64),
        ("m05.txt", 1_684_108_800),
        ("m10.txt", 1_697_328_000),
        ("m12.txt", 1_702_598_400),
    ];
    for (nom, t) in fichiers {
        ecrire(&b.local(nom), nom.as_bytes(), t);
    }
    let p = b.profil_envoi(Mode::Synchro, P::Ftp, "dst");
    b.lancer(&p);
    b.configurer(
        P::Ftp,
        Pannes {
            sans_mlsd: true,
            list_mois_allemands: true,
            ..Pannes::default()
        },
    );
    let r = b.lancer(&p);
    assert_eq!(r.suppressions, 0, "{r:?}");
    for (nom, _) in fichiers {
        assert!(b.local(nom).exists(), "{nom} supprimé en local");
        assert!(b.serveur(P::Ftp, &format!("dst/{nom}")).exists());
    }
}

#[test]
fn ftp_ligne_illisible_dossier_ecarte_des_deux_cotes() {
    for sans_mlsd in [false, true] {
        let b = Banc::nouveau();
        ecrire(&b.local("a.txt"), b"a", T);
        ecrire(&b.local("sous/x_illisible.txt"), b"x", T);
        ecrire(&b.local("sous/b.txt"), b"b", T);
        let p = b.profil_envoi(Mode::Synchro, P::Ftp, "dst");
        b.lancer(&p);
        assert!(b.serveur(P::Ftp, "dst/sous/x_illisible.txt").exists());
        b.configurer(
            P::Ftp,
            Pannes {
                sans_mlsd,
                lignes_illisibles: true,
                ..Pannes::default()
            },
        );
        ecrire(&b.local("a.txt"), b"a modifie", T + 100);
        let r = b.essayer(&p, false).unwrap();
        assert_eq!(r.suppressions, 0, "LIST={sans_mlsd} : {r:?}");
        assert_eq!(r.copies, 1, "LIST={sans_mlsd} : {r:?}");
        assert!(
            r.avertissements
                .iter()
                .any(|a| a.contains("ligne non reconnue")),
            "{:?}",
            r.avertissements
        );
        assert!(b.local("sous/x_illisible.txt").exists());
        assert!(b.local("sous/b.txt").exists());
        assert!(b.serveur(P::Ftp, "dst/sous/x_illisible.txt").exists());
        // À la racine : scan impossible, rien n'est fait.
        ecrire(&b.local("y_illisible.txt"), b"y", T);
        let p2 = b.profil_envoi(Mode::Synchro, P::Ftp, "dst");
        b.configurer(P::Ftp, Pannes::default());
        b.lancer(&p2);
        b.configurer(
            P::Ftp,
            Pannes {
                sans_mlsd,
                lignes_illisibles: true,
                ..Pannes::default()
            },
        );
        let e = b.essayer(&p2, false);
        assert!(e.is_err(), "LIST={sans_mlsd} : {e:?}");
        assert!(b.local("y_illisible.txt").exists());
    }
}

// ------------------------------------------------------------------ 6. SFTP sans bits de type

#[test]
fn sftp_mode_sans_bits_de_type_vu_comme_fichier() {
    let b = Banc::nouveau();
    ecrire(&b.local("a.txt"), b"un", T);
    let p = b.profil_envoi(Mode::Synchro, P::Sftp, "dst");
    b.lancer(&p);
    b.configurer(
        P::Sftp,
        Pannes {
            fichiers_sans_type: true,
            ..Pannes::default()
        },
    );
    let r = b.lancer(&p);
    assert_eq!((r.copies, r.suppressions), (0, 0), "{r:?}");
    assert!(r.avertissements.is_empty(), "{:?}", r.avertissements);
    assert!(b.local("a.txt").exists());
    // Remplacement d'un fichier existant sans bits de type.
    ecrire(&b.local("a.txt"), b"deux", T + 100);
    let r = b.lancer(&p);
    assert_eq!(r.copies, 1, "{r:?}");
    assert_eq!(fs::read(b.serveur(P::Sftp, "dst/a.txt")).unwrap(), b"deux");
}

// ------------------------------------------------------------------ 9. noms non transposables

#[test]
fn nom_local_non_transposable_et_son_equivalent_serveur_ecartes() {
    for d in [P::Sftp, P::Ftp] {
        let b = Banc::nouveau();
        ecrire(&b.local("100%.txt"), b"local", T);
        ecrire(&b.local("ok.txt"), b"ok", T);
        // Sur le serveur, le fichier au nom brut (listé « 100%25.txt »).
        ecrire(&b.serveur(d, "dst/100%.txt"), b"serveur", T);
        let p = b.profil_envoi(Mode::Miroir, d, "dst");
        let r = b.lancer(&p);
        assert_eq!((r.copies, r.suppressions), (1, 0), "{d:?} : {r:?}");
        assert!(
            r.avertissements
                .iter()
                .any(|a| a.contains("100%.txt") && a.contains("non transposable")),
            "{d:?} : {:?}",
            r.avertissements
        );
        assert_eq!(
            fs::read(b.serveur(d, "dst/100%.txt")).unwrap(),
            b"serveur",
            "{d:?}"
        );
        assert_eq!(fs::read(b.local("100%.txt")).unwrap(), b"local");
    }
}

// ------------------------------------------------------------------ 11. FTP : CR, LF, NUL

#[test]
fn ftp_chemin_avec_cr_lf_ou_nul_refuse() {
    let b = Banc::nouveau();
    ecrire(&b.serveur(P::Ftp, "dst/b.txt"), b"b", T);
    // Sans traduction des noms (qui refuserait déjà certains de ces noms).
    let mut o = b.options(P::Ftp);
    o.traduire_noms = false;
    let mut e = ouvrir(&b, P::Ftp, "dst", &o);
    for chemin in [
        "a\r\nDELE /dst/b.txt",
        "a\nDELE /dst/b.txt",
        "a\0b",
        "x/../b.txt",
    ] {
        assert!(e.taille(chemin).is_err(), "{chemin:?}");
        assert!(e.supprimer(chemin, false).is_err(), "{chemin:?}");
        assert!(e.creer_dossier(chemin).is_err(), "{chemin:?}");
    }
    assert!(b.serveur(P::Ftp, "dst/b.txt").exists());
    assert_eq!(e.taille("b.txt").unwrap(), Some(1));
}

// ------------------------------------------------------------------ 12. SFTP en simulation

#[test]
fn sftp_simulation_refuse_toute_ecriture() {
    let b = Banc::nouveau();
    ecrire(&b.serveur(P::Sftp, "dst/a.txt"), b"a", T);
    let cible = syncrust_core::analyser_url(&b.url(P::Sftp, "dst"))
        .unwrap()
        .unwrap();
    for (simulation, plan_seul) in [(true, false), (false, true)] {
        let ctx = syncrust_core::distant::ContexteDistant {
            simulation,
            plan_seul,
            coffre: Some(&b.coffre),
            dossier_donnees: None,
            confinement: None,
        };
        use syncrust_core::FabriqueDistant;
        let mut e = Fabrique
            .ouvrir(
                &cible,
                &b.options(P::Sftp),
                &ctx,
                &mut syncrust_core::Journal::new(),
            )
            .unwrap()
            .emplacement;
        let meta = syncrust_core::MetaSource {
            taille: 3,
            mtime: UNIX_EPOCH + Duration::from_secs(T),
        };
        let mut source = std::io::Cursor::new(b"abc".to_vec());
        assert!(e
            .ecrire_fichier("neuf.txt", &mut source, &meta, &Default::default())
            .is_err());
        assert!(e.creer_dossier("d").is_err());
        assert!(e.supprimer("a.txt", false).is_err());
        assert!(e.renommer("a.txt", "b.txt").is_err());
        assert!(e
            .poser_date("a.txt", UNIX_EPOCH + Duration::from_secs(T + 5))
            .is_err());
        // Lecture permise.
        assert_eq!(e.taille("a.txt").unwrap(), Some(1));
    }
    let mut restants: Vec<String> = fs::read_dir(b.serveur(P::Sftp, "dst"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    restants.sort();
    assert_eq!(restants, vec!["a.txt"]);
}

// ------------------------------------------------------------------ 14. posix-rename et reconnexion

#[test]
fn sftp_posix_rename_fait_avant_une_coupure_considere_reussi() {
    let b = Banc::nouveau();
    ecrire(&b.local("a.txt"), b"v1", T);
    let p = b.profil_envoi(Mode::Miroir, P::Sftp, "dst");
    b.lancer(&p);
    ecrire(&b.local("a.txt"), b"version 2", T + 100);
    b.configurer(
        P::Sftp,
        Pannes {
            couper_apres_renommage: true,
            ..Pannes::default()
        },
    );
    let r = b.lancer(&p);
    assert_eq!(r.copies, 1, "{r:?}");
    assert!(r.reconnexions >= 1, "{r:?}");
    assert_eq!(
        fs::read(b.serveur(P::Sftp, "dst/a.txt")).unwrap(),
        b"version 2"
    );
    let restes: Vec<_> = fs::read_dir(b.serveur(P::Sftp, "dst"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(restes, vec!["a.txt"]);
}
