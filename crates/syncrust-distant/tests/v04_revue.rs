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
