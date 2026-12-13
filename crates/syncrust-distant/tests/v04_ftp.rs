//! Lot C v0.4 : client FTP / FTPS contre les serveurs de test
//! (`syncrust-serveurs-test`), par le moteur complet et la vraie fabrique.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use syncrust_core::distant::ContexteDistant;
use syncrust_core::{
    analyser_url, code_retour, lancer_avec_options, Coffre, Emplacement, Erreur, FabriqueDistant,
    Journal, Mode, ModeFtp, ModeListe, OptionsDistant, OptionsLancement, PoseDate, Profil, Rapport,
    Secret,
};
use syncrust_distant::Fabrique;
use syncrust_serveurs_test::{InfosServeurs, OptionsServeurs, Pannes, Protocoles, Serveurs};

const T0: i64 = 1_700_000_000;
const SECRET: &str = "test-ftp";

struct Banc {
    tmp: tempfile::TempDir,
    serveurs: Serveurs,
    infos: InfosServeurs,
    mot_de_passe: String,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let serveurs = Serveurs::demarrer(OptionsServeurs::nouvelles(tmp.path().join("srv"))).unwrap();
    let infos = serveurs.infos();
    let mot_de_passe = infos
        .comptes
        .iter()
        .find(|c| c.protocole == "ftp")
        .unwrap()
        .mot_de_passe
        .to_string();
    Banc {
        tmp,
        serveurs,
        infos,
        mot_de_passe,
    }
}

fn date(p: &Path, t: i64) {
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(t as u64))
        .unwrap();
}

fn mtime(p: &Path) -> i64 {
    fs::metadata(p)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn ecrire(p: &Path, contenu: &[u8], t: i64) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, contenu).unwrap();
    date(p, t);
}

/// Contenu non périodique (détecte un décalage de reprise).
fn contenu(n: usize) -> Vec<u8> {
    let mut x: u32 = 0x1234_5678;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

impl Banc {
    fn url(&self, protocole: &str, chemin: &str) -> String {
        let port = if protocole == "ftps" {
            self.infos.ftps_implicite
        } else {
            self.infos.ftp
        };
        format!("{protocole}://127.0.0.1:{port}/{chemin}")
    }

    fn local(&self, rel: &str) -> PathBuf {
        self.tmp.path().join("local").join(rel)
    }

    fn serveur(&self, rel: &str) -> PathBuf {
        self.infos.racine_ftp.join(rel)
    }

    fn options_distant(&self, protocole: &str) -> OptionsDistant {
        OptionsDistant {
            identifiant: SECRET.into(),
            empreinte_certificat: if protocole == "ftp" {
                String::new()
            } else {
                self.infos.empreinte_certificat.clone()
            },
            pause_s: 0,
            ..Default::default()
        }
    }

    /// Profil local (gauche) vers distant (droite).
    fn profil(&self, nom: &str, mode: Mode, protocole: &str, chemin: &str) -> Profil {
        let mut p = Profil::nouveau(nom, self.local(nom), self.url(protocole, chemin), mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p.distant.droite = Some(self.options_distant(protocole));
        p
    }

    /// Profil distant (gauche) vers local (droite).
    fn profil_inverse(&self, nom: &str, mode: Mode, protocole: &str, chemin: &str) -> Profil {
        let mut p = Profil::nouveau(nom, self.url(protocole, chemin), self.local(nom), mode);
        p.dossier_etat = Some(self.tmp.path().join("etat"));
        p.distant.gauche = Some(self.options_distant(protocole));
        p
    }

    fn options(&self, mot_de_passe: &str) -> OptionsLancement {
        let mut coffre = Coffre::en_memoire();
        coffre
            .definir(SECRET, Secret::nouveau("ftptest", mot_de_passe))
            .unwrap();
        OptionsLancement {
            distant: Some(Arc::new(Fabrique)),
            coffre: Some(Arc::new(coffre)),
            dossier_donnees: Some(self.tmp.path().join("data")),
            ..Default::default()
        }
    }

    fn journaux(&self) -> PathBuf {
        self.tmp.path().join("journaux")
    }

    fn essayer(&self, p: &Profil, simulation: bool) -> syncrust_core::Result<Rapport> {
        lancer_avec_options(
            p,
            simulation,
            &self.journaux(),
            &self.options(&self.mot_de_passe),
        )
    }

    fn lancer(&self, p: &Profil, simulation: bool) -> Rapport {
        let r = self.essayer(p, simulation).unwrap();
        assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
        assert!(r.abandon.is_none(), "{:?}", r.abandon);
        r
    }

    fn texte_journaux(&self) -> String {
        let mut t = String::new();
        if let Ok(l) = fs::read_dir(self.journaux()) {
            for e in l.flatten() {
                t.push_str(&fs::read_to_string(e.path()).unwrap_or_default());
            }
        }
        t
    }

    fn configurer(&self, pannes: Pannes) {
        self.serveurs.configurer(Protocoles::Ftp, pannes);
    }

    /// Emplacement ouvert directement par la fabrique.
    fn ouvrir(&self, url: &str, options: &OptionsDistant) -> Box<dyn Emplacement> {
        let mut coffre = Coffre::en_memoire();
        coffre
            .definir(SECRET, Secret::nouveau("ftptest", &self.mot_de_passe))
            .unwrap();
        let ctx = ContexteDistant {
            simulation: false,
            plan_seul: false,
            coffre: Some(&coffre),
            dossier_donnees: None,
            confinement: None,
        };
        let cible = analyser_url(url).unwrap().unwrap();
        Fabrique
            .ouvrir(&cible, options, &ctx, &mut Journal::new())
            .unwrap()
            .emplacement
    }
}

fn restes_temporaires(racine: &Path) -> Vec<String> {
    let mut v = Vec::new();
    let mut pile = vec![racine.to_path_buf()];
    while let Some(d) = pile.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                pile.push(p);
            } else if p.to_string_lossy().ends_with(".syncrust.tmp") {
                v.push(p.display().to_string());
            }
        }
    }
    v
}

#[test]
fn sauvegarde_et_miroir_ftp_ftpes_ftps_passif_et_actif() {
    let b = banc();
    for protocole in ["ftp", "ftpes", "ftps"] {
        for mode_ftp in [ModeFtp::Passif, ModeFtp::Actif] {
            let nom = format!("{protocole}_{mode_ftp:?}");
            ecrire(&b.local(&format!("{nom}/a.txt")), b"alpha", T0);
            ecrire(
                &b.local(&format!("{nom}/sous dossier/été ü.txt")),
                b"accents",
                T0 + 10,
            );
            ecrire(
                &b.local(&format!("{nom}/gros.bin")),
                &contenu(200_000),
                T0 + 20,
            );
            let mut p = b.profil(&nom, Mode::Miroir, protocole, &format!("dest/{nom}"));
            p.distant.droite.as_mut().unwrap().mode_ftp = mode_ftp;
            let r = b.lancer(&p, false);
            assert_eq!(r.copies, 3, "{nom}");
            assert_eq!(r.dates_non_posees, 0, "{nom}");
            let s = |rel: &str| b.serveur(&format!("dest/{nom}/{rel}"));
            assert_eq!(fs::read(s("a.txt")).unwrap(), b"alpha");
            assert_eq!(fs::read(s("sous dossier/été ü.txt")).unwrap(), b"accents");
            assert_eq!(fs::read(s("gros.bin")).unwrap(), contenu(200_000));
            assert_eq!(mtime(&s("sous dossier/été ü.txt")), T0 + 10, "date posée");
            // Deuxième passage : rien à faire.
            let r = b.lancer(&p, false);
            assert_eq!((r.copies, r.suppressions), (0, 0), "{nom}");
            // Miroir : suppression propagée, modification recopiée.
            fs::remove_file(b.local(&format!("{nom}/a.txt"))).unwrap();
            ecrire(&b.local(&format!("{nom}/gros.bin")), &contenu(100), T0 + 30);
            let r = b.lancer(&p, false);
            assert_eq!((r.copies, r.suppressions), (1, 1), "{nom}");
            assert!(!s("a.txt").exists());
            assert_eq!(fs::read(s("gros.bin")).unwrap(), contenu(100));
            assert!(restes_temporaires(&b.infos.racine_ftp).is_empty());
        }
    }
    let j = b.texte_journaux();
    assert!(
        j.contains("identifiants envoyés en clair"),
        "ligne d'information FTP en clair"
    );
    assert!(!j.contains(&b.mot_de_passe));
}

#[test]
fn synchro_et_gauche_distante() {
    let b = banc();
    // Synchro : un fichier nouveau de chaque côté.
    ecrire(&b.local("sync/local.txt"), b"L", T0);
    ecrire(&b.serveur("sync/distant.txt"), b"D", T0 + 5);
    let p = b.profil("sync", Mode::Synchro, "ftpes", "sync");
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 2);
    assert_eq!(fs::read(b.local("sync/distant.txt")).unwrap(), b"D");
    assert_eq!(mtime(&b.local("sync/distant.txt")), T0 + 5);
    assert_eq!(fs::read(b.serveur("sync/local.txt")).unwrap(), b"L");
    // Suppression distante propagée au passage suivant.
    fs::remove_file(b.serveur("sync/local.txt")).unwrap();
    let r = b.lancer(&p, false);
    assert_eq!(r.suppressions, 1, "{r:?}");
    assert!(!b.local("sync/local.txt").exists());

    // Gauche distante (sauvegarde du serveur vers le disque), FTPS implicite.
    ecrire(&b.serveur("site/index.html"), b"<html>", T0 + 100);
    ecrire(&b.serveur("site/css/s.css"), b"body{}", T0 + 200);
    fs::create_dir_all(b.local("inverse")).unwrap();
    let p = b.profil_inverse("inverse", Mode::Sauvegarde, "ftps", "site");
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 2);
    assert_eq!(fs::read(b.local("inverse/css/s.css")).unwrap(), b"body{}");
    assert_eq!(mtime(&b.local("inverse/css/s.css")), T0 + 200);
    assert_eq!(b.lancer(&p, false).copies, 0);
}

#[test]
fn certificats() {
    let b = banc();
    ecrire(&b.local("c/a.txt"), b"x", T0);
    for protocole in ["ftpes", "ftps"] {
        // Certificat auto-signé sans épinglage : refusé, empreinte citée.
        let mut p = b.profil("c", Mode::Sauvegarde, protocole, "c");
        p.distant.droite.as_mut().unwrap().empreinte_certificat = String::new();
        match b.essayer(&p, false) {
            Err(Erreur::Distant(m)) => {
                assert!(m.contains("non approuvé"), "{m}");
                assert!(m.contains(&b.infos.empreinte_certificat), "{m}");
            }
            autre => panic!("{protocole} : {autre:?}"),
        }
        // Empreinte fausse : refusée.
        p.distant.droite.as_mut().unwrap().empreinte_certificat = "ab".repeat(32);
        match b.essayer(&p, false) {
            Err(Erreur::Distant(m)) => assert!(m.contains("différente"), "{m}"),
            autre => panic!("{protocole} : {autre:?}"),
        }
        // Empreinte juste, avec « : » et en majuscules : acceptée.
        let e = b.infos.empreinte_certificat.to_uppercase();
        let avec_deux_points: Vec<&str> = (0..32).map(|i| &e[2 * i..2 * i + 2]).collect();
        p.distant.droite.as_mut().unwrap().empreinte_certificat = avec_deux_points.join(":");
        assert_eq!(b.lancer(&p, false).copies, 1, "{protocole}");
        fs::remove_dir_all(b.serveur("c")).unwrap();
    }
    assert!(!b.serveur("c").exists(), "rien d'écrit après un refus");
}

#[test]
fn tls_exige_jamais_de_repli_en_clair() {
    let b = banc();
    b.configurer(Pannes {
        exiger_tls: true,
        ..Default::default()
    });
    ecrire(&b.local("t/a.txt"), b"x", T0);
    let p = b.profil("t", Mode::Sauvegarde, "ftp", "t");
    match b.essayer(&p, false) {
        Err(Erreur::Distant(m)) => assert!(!m.contains(&b.mot_de_passe), "{m}"),
        autre => panic!("{autre:?}"),
    }
    let p = b.profil("t", Mode::Sauvegarde, "ftpes", "t");
    assert_eq!(b.lancer(&p, false).copies, 1);
}

#[test]
fn mauvais_mot_de_passe_sans_fuite() {
    let b = banc();
    ecrire(&b.local("m/a.txt"), b"x", T0);
    let p = b.profil("m", Mode::Sauvegarde, "ftpes", "m");
    let faux = "MotDePasseFaux-9f8e7d";
    let e = lancer_avec_options(&p, false, &b.journaux(), &b.options(faux)).unwrap_err();
    let m = e.to_string();
    assert!(matches!(e, Erreur::Distant(_)), "{m}");
    assert!(
        m.contains("authentification refusée") && m.contains("ftptest"),
        "{m}"
    );
    assert!(!m.contains(faux) && !format!("{e:?}").contains(faux));
    let j = b.texte_journaux();
    assert!(j.contains("Fin (échec)"), "{j}");
    assert!(!j.contains(faux));
    // Exécution réussie : le vrai mot de passe n'apparaît nulle part non plus.
    let r = b.lancer(&p, false);
    assert!(!format!("{r:?}").contains(&b.mot_de_passe));
    assert!(!b.texte_journaux().contains(&b.mot_de_passe));
}

#[test]
fn reprise_dans_l_execution_envoi_et_telechargement() {
    let b = banc();
    let donnees = contenu(300_000);
    ecrire(&b.local("r/gros.bin"), &donnees, T0);
    b.configurer(Pannes {
        couper_apres_octets: Some(100_000),
        une_fois: true,
        ..Default::default()
    });
    let p = b.profil("r", Mode::Sauvegarde, "ftpes", "r");
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.reprises), (1, 1), "{r:?}");
    assert!(r.reconnexions >= 1 && r.octets_repris > 0, "{r:?}");
    assert_eq!(fs::read(b.serveur("r/gros.bin")).unwrap(), donnees);
    assert!(restes_temporaires(&b.infos.racine_ftp).is_empty());

    // Téléchargement coupé une fois : repris de façon transparente.
    ecrire(&b.serveur("t/gros.bin"), &donnees, T0);
    fs::create_dir_all(b.local("t")).unwrap();
    b.configurer(Pannes {
        couper_apres_octets: Some(100_000),
        une_fois: true,
        ..Default::default()
    });
    let p = b.profil_inverse("t", Mode::Sauvegarde, "ftp", "t");
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert_eq!(fs::read(b.local("t/gros.bin")).unwrap(), donnees);
}

#[test]
fn reprise_d_une_execution_a_l_autre_envoi() {
    let b = banc();
    let donnees = contenu(500_000);
    ecrire(&b.local("x/gros.bin"), &donnees, T0);
    let mut p = b.profil("x", Mode::Sauvegarde, "ftp", "x");
    {
        let o = p.distant.droite.as_mut().unwrap();
        o.essais = 1;
        o.reprise_seuil_mo = 0;
    }
    // Chaque transfert est coupé après 100 000 octets : deux coupures, échec.
    b.configurer(Pannes {
        couper_apres_octets: Some(100_000),
        ..Default::default()
    });
    let r = b.essayer(&p, false).unwrap();
    assert_eq!(r.copies, 0);
    assert_eq!(r.erreurs.len(), 1, "{r:?}");
    assert!(!b.serveur("x/gros.bin").exists(), "final jamais tronqué");
    let tmp = b.serveur("x/gros.bin.syncrust.tmp");
    let deja = fs::metadata(&tmp).unwrap().len();
    assert!(deja >= 100_000, "{deja}");
    // Passage suivant sans panne : reprise du temporaire.
    b.configurer(Pannes::default());
    let r = b.lancer(&p, false);
    assert_eq!(
        (r.copies, r.reprises, r.octets_repris),
        (1, 1, deja),
        "{r:?}"
    );
    assert_eq!(fs::read(b.serveur("x/gros.bin")).unwrap(), donnees);
    assert!(!tmp.exists());
}

#[test]
fn reprise_d_une_execution_a_l_autre_telechargement() {
    let b = banc();
    let donnees = contenu(500_000);
    ecrire(&b.serveur("y/gros.bin"), &donnees, T0);
    fs::create_dir_all(b.local("y")).unwrap();
    let mut p = b.profil_inverse("y", Mode::Sauvegarde, "ftpes", "y");
    {
        let o = p.distant.gauche.as_mut().unwrap();
        o.essais = 1;
        o.reprise_seuil_mo = 0;
    }
    b.configurer(Pannes {
        couper_apres_octets: Some(100_000),
        ..Default::default()
    });
    let r = b.essayer(&p, false).unwrap();
    assert_eq!((r.copies, r.erreurs.len()), (0, 1), "{r:?}");
    assert!(!b.local("y/gros.bin").exists());
    b.configurer(Pannes::default());
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.reprises), (1, 1), "{r:?}");
    assert!(r.octets_repris >= 100_000, "{r:?}");
    assert_eq!(fs::read(b.local("y/gros.bin")).unwrap(), donnees);
}

#[test]
fn connexion_perdue_definitivement_erreur_fatale() {
    let b = banc();
    for i in 0..3 {
        ecrire(&b.local(&format!("f/{i}.bin")), &contenu(50_000), T0);
    }
    b.configurer(Pannes {
        couper_apres_octets: Some(10_000),
        refuser_connexions_apres_coupure: true,
        ..Default::default()
    });
    let mut p = b.profil("f", Mode::Sauvegarde, "ftp", "f");
    p.distant.droite.as_mut().unwrap().essais = 1;
    let r = b.essayer(&p, false).unwrap();
    assert_eq!(code_retour(&r), 3, "{r:?}");
    let abandon = r.abandon.unwrap();
    assert!(
        abandon.contains("connexion perdue avec ftp://127.0.0.1"),
        "{abandon}"
    );
    assert!(abandon.contains("exécution interrompue"), "{abandon}");
    assert!(!abandon.contains(&b.mot_de_passe) && !abandon.contains("ftptest@"));
}

#[test]
fn pose_de_date_chaine_et_repli_sur_la_table() {
    let b = banc();
    // Sans MFMT : SITE UTIME prend le relais.
    b.configurer(Pannes {
        sans_mfmt: true,
        ..Default::default()
    });
    ecrire(&b.local("d1/a.txt"), b"a", T0);
    let p = b.profil("d1", Mode::Sauvegarde, "ftp", "d1");
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.dates_non_posees), (1, 0));
    assert_eq!(mtime(&b.serveur("d1/a.txt")), T0);
    // Ni MFMT, ni SITE UTIME : MDTM en écriture.
    b.configurer(Pannes {
        sans_mfmt: true,
        sans_site_utime: true,
        ..Default::default()
    });
    ecrire(&b.local("d2/a.txt"), b"a", T0);
    let p = b.profil("d2", Mode::Sauvegarde, "ftp", "d2");
    assert_eq!(b.lancer(&p, false).dates_non_posees, 0);
    assert_eq!(mtime(&b.serveur("d2/a.txt")), T0);
    // Aucune méthode : table des dates ; le deuxième passage ne recopie rien,
    // une modification locale (même taille) est vue grâce à la table.
    b.configurer(Pannes {
        sans_mfmt: true,
        sans_site_utime: true,
        sans_mdtm_ecriture: true,
        ..Default::default()
    });
    ecrire(&b.local("d3/a.txt"), b"a", T0);
    ecrire(&b.local("d3/b.txt"), b"bb", T0);
    let p = b.profil("d3", Mode::Sauvegarde, "ftp", "d3");
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.dates_non_posees), (2, 2));
    assert_ne!(mtime(&b.serveur("d3/a.txt")), T0);
    assert_eq!(b.lancer(&p, false).copies, 0);
    ecrire(&b.local("d3/a.txt"), b"z", T0 + 100);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1);
    assert_eq!(fs::read(b.serveur("d3/a.txt")).unwrap(), b"z");
    // pose_date = aucune : idem, sans même essayer.
    b.configurer(Pannes::default());
    ecrire(&b.local("d4/a.txt"), b"a", T0);
    let mut p = b.profil("d4", Mode::Sauvegarde, "ftp", "d4");
    p.distant.droite.as_mut().unwrap().pose_date = PoseDate::Aucune;
    assert_eq!(b.lancer(&p, false).dates_non_posees, 1);
    assert_eq!(b.lancer(&p, false).copies, 0);
}

#[test]
fn mlsd_et_repli_list() {
    let b = banc();
    for (n, pannes, liste) in [
        (
            "l1",
            Pannes {
                sans_mlsd: true,
                ..Default::default()
            },
            ModeListe::Auto,
        ),
        ("l2", Pannes::default(), ModeListe::List),
        ("l3", Pannes::default(), ModeListe::Mlsd),
    ] {
        b.configurer(pannes);
        ecrire(&b.local(&format!("{n}/a b.txt")), b"a", T0);
        ecrire(&b.local(&format!("{n}/d/c.txt")), b"cc", T0 + 7);
        let mut p = b.profil(n, Mode::Miroir, "ftpes", n);
        p.distant.droite.as_mut().unwrap().liste = liste;
        assert_eq!(b.lancer(&p, false).copies, 2, "{n}");
        assert_eq!(b.lancer(&p, false).copies, 0, "{n}");
        fs::remove_file(b.local(&format!("{n}/d/c.txt"))).unwrap();
        assert_eq!(b.lancer(&p, false).suppressions, 1, "{n}");
        assert!(!b.serveur(&format!("{n}/d/c.txt")).exists());
    }
    // LIST sans MDTM par fichier : dates à la minute (ou au jour), tailles
    // égales = identiques, puis table des dates.
    b.configurer(Pannes {
        sans_mlsd: true,
        ..Default::default()
    });
    ecrire(&b.local("l4/a.txt"), b"a", T0);
    let mut p = b.profil("l4", Mode::Miroir, "ftpes", "l4");
    p.distant.droite.as_mut().unwrap().mdtm_par_fichier = false;
    assert_eq!(b.lancer(&p, false).copies, 1);
    assert_eq!(b.lancer(&p, false).copies, 0);
    assert_eq!(b.lancer(&p, false).copies, 0);
}

#[test]
fn decalage_des_dates() {
    let b = banc();
    b.configurer(Pannes {
        decalage_dates_s: 3600,
        ..Default::default()
    });
    ecrire(&b.serveur("h/a.txt"), b"a", T0);
    for (n, decalage, attendu) in [("h1", 0, T0 + 3600), ("h2", 3600, T0)] {
        fs::create_dir_all(b.local(n)).unwrap();
        let mut p = b.profil_inverse(n, Mode::Sauvegarde, "ftp", "h");
        p.distant.gauche.as_mut().unwrap().decalage_dates_s = decalage;
        b.lancer(&p, false);
        assert_eq!(mtime(&b.local(&format!("{n}/a.txt"))), attendu, "{n}");
    }
    // Pose : la date posée tient compte du décalage.
    ecrire(&b.local("h3/b.txt"), b"b", T0);
    let mut p = b.profil("h3", Mode::Sauvegarde, "ftp", "h3");
    p.distant.droite.as_mut().unwrap().decalage_dates_s = 3600;
    assert_eq!(b.lancer(&p, false).dates_non_posees, 0);
    assert_eq!(mtime(&b.serveur("h3/b.txt")), T0);
}

#[cfg(unix)]
#[test]
fn noms_traduits_aller_retour() {
    let b = banc();
    ecrire(&b.serveur("n/a:b?.txt"), b"1", T0);
    ecrire(&b.serveur("n/100%.txt"), b"2", T0);
    ecrire(&b.serveur("n/fin "), b"3", T0);
    fs::create_dir_all(b.local("n")).unwrap();
    let p = b.profil_inverse("n", Mode::Miroir, "ftp", "n");
    assert_eq!(b.lancer(&p, false).copies, 3);
    for nom in ["a%3Ab%3F.txt", "100%25.txt", "fin%20"] {
        assert!(b.local(&format!("n/{nom}")).exists(), "{nom}");
    }
    assert_eq!(b.lancer(&p, false).copies, 0);
    // Retour : les noms traduits reprennent leur forme d'origine.
    let p = b.profil("n", Mode::Miroir, "ftp", "n2");
    assert_eq!(b.lancer(&p, false).copies, 3);
    for nom in ["a:b?.txt", "100%.txt", "fin "] {
        assert!(b.serveur(&format!("n2/{nom}")).exists(), "{nom}");
    }
    assert_eq!(b.lancer(&p, false).copies, 0);
    // Un nom local sans antécédent est écarté des deux côtés (avertissement
    // clair, rien d'écrit).
    ecrire(&b.local("n/brut%.txt"), b"4", T0);
    let r = b.essayer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{r:?}");
    assert!(
        r.avertissements.iter().any(|a| a.contains("traduire_noms")),
        "{:?}",
        r.avertissements
    );
    assert!(!b.serveur("n2/brut%.txt").exists());
    // Traduction désactivée : noms tels quels.
    let mut p = b.profil("n", Mode::Sauvegarde, "ftp", "n3");
    p.distant.droite.as_mut().unwrap().traduire_noms = false;
    assert_eq!(b.lancer(&p, false).copies, 4);
    assert!(b.serveur("n3/brut%.txt").exists() && b.serveur("n3/100%25.txt").exists());
}

#[cfg(unix)]
#[test]
fn conflit_de_casse_sur_le_serveur() {
    let b = banc();
    ecrire(&b.serveur("k/A.txt"), b"majuscule", T0);
    ecrire(&b.serveur("k/a.txt"), b"minuscule", T0);
    ecrire(&b.local("k/autre.txt"), b"x", T0);
    let p = b.profil("k", Mode::Miroir, "ftp", "k");
    let r = b.essayer(&p, false).unwrap();
    assert_eq!(r.suppressions, 0, "{r:?}");
    assert!(
        b.texte_journaux()
            .contains("collision de casse sur le serveur"),
        "avertissement au journal"
    );
    assert_eq!(fs::read(b.serveur("k/A.txt")).unwrap(), b"majuscule");
    assert_eq!(fs::read(b.serveur("k/a.txt")).unwrap(), b"minuscule");
}

#[test]
fn renommage_jamais_ecrasant_et_mise_de_cote() {
    let b = banc();
    ecrire(&b.serveur("w/un.txt"), b"1", T0);
    ecrire(&b.serveur("w/deux.txt"), b"2", T0);
    let mut e = b.ouvrir(&b.url("ftp", "w"), &b.options_distant("ftp"));
    let err = e.renommer("un.txt", "deux.txt").unwrap_err();
    assert!(
        !err.fatale && err.message.contains("existe déjà"),
        "{err:?}"
    );
    assert_eq!(fs::read(b.serveur("w/deux.txt")).unwrap(), b"2");
    e.renommer("un.txt", "trois.txt").unwrap();
    assert!(b.serveur("w/trois.txt").exists() && !b.serveur("w/un.txt").exists());
    // Suppression d'un dossier non vide : erreur non fatale.
    ecrire(&b.serveur("w/plein/x"), b"x", T0);
    let err = e.supprimer("plein", true).unwrap_err();
    assert!(!err.fatale, "{err:?}");
    // Racine absente : liste vide, créée par creer_dossier("").
    let mut e = b.ouvrir(&b.url("ftp", "absent/x"), &b.options_distant("ftp"));
    assert!(e.lister_dossier("").unwrap().is_empty());
    e.creer_dossier("").unwrap();
    assert!(b.serveur("absent/x").is_dir());
    drop(e);

    // Remplacement avec un serveur qui refuse le renommage écrasant, et versions.
    b.configurer(Pannes {
        refuser_renommage_ecrasant: true,
        ..Default::default()
    });
    ecrire(&b.local("v/f.txt"), b"ancien", T0);
    let mut p = b.profil("v", Mode::Sauvegarde, "ftpes", "v");
    assert_eq!(b.lancer(&p, false).copies, 1);
    ecrire(&b.local("v/f.txt"), b"nouveau!", T0 + 60);
    assert_eq!(b.lancer(&p, false).copies, 1);
    assert_eq!(fs::read(b.serveur("v/f.txt")).unwrap(), b"nouveau!");
    p.versions.droite = true;
    ecrire(&b.local("v/f.txt"), b"troisieme", T0 + 120);
    let r = b.lancer(&p, false);
    assert_eq!((r.copies, r.versions_creees), (1, 1), "{r:?}");
    assert_eq!(fs::read(b.serveur("v/f.txt")).unwrap(), b"troisieme");
    assert!(b.serveur("v/$SRV$").is_dir());
    let restes: Vec<_> = fs::read_dir(b.serveur("v"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(restes.is_empty(), "{restes:?}");
}

#[test]
fn simulation_sans_modification() {
    let b = banc();
    ecrire(&b.local("s/a.txt"), b"a", T0);
    ecrire(&b.serveur("s/vieux.txt"), b"v", T0);
    let p = b.profil("s", Mode::Miroir, "ftpes", "s");
    let avant = SystemTime::now();
    let r = b.lancer(&p, true);
    assert!(r.simulation);
    assert_eq!((r.copies, r.suppressions), (1, 1), "{r:?}");
    assert!(!b.serveur("s/a.txt").exists());
    assert!(b.serveur("s/vieux.txt").exists());
    assert!(
        !b.tmp.path().join("etat").exists(),
        "ni état, ni table, ni registre"
    );
    assert!(!b.tmp.path().join("data").exists());
    // Racine distante absente : non créée en simulation.
    let p = b.profil("s", Mode::Sauvegarde, "ftp", "nouvelle/racine");
    b.lancer(&p, true);
    assert!(!b.serveur("nouvelle").exists());
    let _ = avant;
}

#[test]
fn emplacement_ouvert_en_simulation_refuse_les_ecritures() {
    let b = banc();
    let mut coffre = Coffre::en_memoire();
    coffre
        .definir(SECRET, Secret::nouveau("ftptest", &b.mot_de_passe))
        .unwrap();
    let ctx = ContexteDistant {
        simulation: true,
        plan_seul: false,
        coffre: Some(&coffre),
        dossier_donnees: None,
        confinement: None,
    };
    let cible = analyser_url(&b.url("ftp", "z")).unwrap().unwrap();
    let mut e = Fabrique
        .ouvrir(&cible, &b.options_distant("ftp"), &ctx, &mut Journal::new())
        .unwrap()
        .emplacement;
    assert!(e.creer_dossier("").is_err());
    assert!(!b.serveur("z").exists());
}

/// Dates réputées exactes dès l'ouverture (MFMT annoncé, MLSD) : une
/// modification locale de même taille juste après le premier passage est vue.
#[test]
fn modification_de_meme_taille_juste_apres_le_premier_passage() {
    let b = banc();
    ecrire(&b.local("g/a.txt"), b"a", T0);
    let p = b.profil("g", Mode::Sauvegarde, "ftp", "g");
    assert_eq!(b.lancer(&p, false).copies, 1);
    ecrire(&b.local("g/a.txt"), b"b", T0 + 100);
    let r = b.lancer(&p, false);
    assert_eq!(r.copies, 1, "modification de même taille manquée");
}

#[test]
fn dates_exactes_a_l_ouverture_et_bascule() {
    let b = banc();
    ecrire(&b.serveur("e/a.txt"), b"a", T0);
    let o = b.options_distant("ftp");
    // Serveur complet : dates exactes dès l'ouverture, liste non approximative.
    let mut e = b.ouvrir(&b.url("ftp", "e"), &o);
    assert!(e.capacites().dates_exactes);
    let l = e.lister_dossier("").unwrap();
    assert_eq!(l.len(), 1);
    assert!(!l[0].date_approx && l[0].mtime == Some(T0), "{l:?}");
    drop(e);
    // pose_date = aucune : jamais exactes.
    let mut aucune = o.clone();
    aucune.pose_date = PoseDate::Aucune;
    assert!(
        !b.ouvrir(&b.url("ftp", "e"), &aucune)
            .capacites()
            .dates_exactes
    );
    // LIST seul sans MDTM : non exactes.
    let mut list = o.clone();
    list.liste = ModeListe::List;
    list.mdtm_par_fichier = false;
    assert!(
        !b.ouvrir(&b.url("ftp", "e"), &list)
            .capacites()
            .dates_exactes
    );
    // Sans MFMT ni SITE UTIME annoncés : non exactes.
    b.configurer(Pannes {
        sans_mfmt: true,
        sans_site_utime: true,
        ..Default::default()
    });
    assert!(!b.ouvrir(&b.url("ftp", "e"), &o).capacites().dates_exactes);

    // Bascule : la pose échoue après l'ouverture.
    b.configurer(Pannes::default());
    let mut e = b.ouvrir(&b.url("ftp", "e"), &o);
    assert!(e.capacites().dates_exactes);
    b.configurer(Pannes {
        sans_mfmt: true,
        sans_site_utime: true,
        sans_mdtm_ecriture: true,
        ..Default::default()
    });
    let meta = syncrust_core::MetaSource {
        taille: 3,
        mtime: UNIX_EPOCH + Duration::from_secs(T0 as u64),
    };
    let w = e
        .ecrire_fichier(
            "b.txt",
            &mut std::io::Cursor::new(b"bbb".to_vec()),
            &meta,
            &Default::default(),
        )
        .unwrap();
    assert!(!w.date_posee);
    assert!(
        !e.capacites().dates_exactes,
        "bascule pour le reste de la connexion"
    );
    let mut j = Journal::new();
    e.finaliser(&mut j).unwrap();
    assert!(j.contenu().contains("table des dates"), "{}", j.contenu());
    // Par le moteur : dates non posées comptées, table au passage suivant.
    ecrire(&b.local("e2/c.txt"), b"c", T0);
    let p = b.profil("e2", Mode::Sauvegarde, "ftp", "e2");
    let r = b.lancer(&p, false);
    assert_eq!(r.dates_non_posees, 1);
    assert_eq!(b.lancer(&p, false).copies, 0);
}
