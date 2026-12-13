//! Client SFTP de bout en bout contre le serveur de test (lot D) : moteur
//! complet (`lancer_avec_options`) avec la vraie fabrique.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use syncrust_core::distant::hotes_connus::HotesConnus;
use syncrust_core::distant::ContexteDistant;
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Coffre, FabriqueDistant, Journal, Mode,
    OptionsDistant, OptionsLancement, PremierContact, Profil, Rapport, Secret,
};
use syncrust_distant::Fabrique;
use syncrust_serveurs_test::{
    InfosServeurs, OptionsServeurs, Pannes, Protocoles, Regeneration, Serveurs,
};

const T: u64 = 1_700_000_000;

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
            Serveurs::demarrer(OptionsServeurs::nouvelles(t.path().to_path_buf())).unwrap();
        let infos = serveurs.infos();
        let mut coffre = Coffre::en_memoire();
        for c in &infos.comptes {
            coffre
                .definir(
                    &format!("mdp-{}", c.utilisateur),
                    Secret::nouveau(&c.utilisateur, &c.mot_de_passe),
                )
                .unwrap();
            // Utilisateur seul (authentification par clé).
            coffre
                .definir(
                    &format!("cle-{}", c.utilisateur),
                    Secret::nouveau(&c.utilisateur, ""),
                )
                .unwrap();
            if let Some(p) = &c.phrase {
                coffre.definir("phrase", Secret::nouveau("", p)).unwrap();
            }
        }
        coffre
            .definir(
                "mauvais",
                Secret::nouveau("sftptest", "pas-le-bon-mot-de-passe"),
            )
            .unwrap();
        coffre
            .definir(
                "mauvaise-phrase",
                Secret::nouveau("", "pas-la-bonne-phrase"),
            )
            .unwrap();
        let b = Banc {
            t,
            serveurs,
            infos,
            coffre: Arc::new(coffre),
        };
        fs::create_dir_all(b.local()).unwrap();
        b
    }

    fn local(&self) -> PathBuf {
        self.t.path().join("local")
    }

    fn donnees(&self) -> PathBuf {
        self.t.path().join("data")
    }

    fn serveur(&self, rel: &str) -> PathBuf {
        self.infos.racine_sftp.join(rel)
    }

    fn url(&self, chemin: &str) -> String {
        format!("sftp://127.0.0.1:{}/{chemin}", self.infos.sftp)
    }

    fn secret(&self, utilisateur: &str) -> String {
        self.infos
            .comptes
            .iter()
            .find(|c| c.utilisateur == utilisateur)
            .map(|c| c.mot_de_passe.to_string())
            .unwrap()
    }

    fn phrase(&self) -> String {
        self.infos
            .comptes
            .iter()
            .find_map(|c| c.phrase.as_ref().map(|p| p.to_string()))
            .unwrap()
    }

    fn cle(&self, utilisateur: &str) -> PathBuf {
        self.infos
            .comptes
            .iter()
            .find(|c| c.utilisateur == utilisateur)
            .and_then(|c| c.cle_privee.clone())
            .unwrap()
    }

    /// Profil local → distant (`dst`), mot de passe de `sftptest`.
    fn profil(&self, mode: Mode, distant: &str) -> Profil {
        let mut p = Profil::nouveau(
            "essai",
            self.local().to_str().unwrap(),
            self.url(distant),
            mode,
        );
        p.dossier_etat = Some(self.t.path().join("etat"));
        p.distant.droite = Some(self.options("mdp-sftptest"));
        p
    }

    fn options(&self, identifiant: &str) -> OptionsDistant {
        OptionsDistant {
            identifiant: identifiant.into(),
            delai_operation_s: 3,
            delai_connexion_s: 10,
            pause_s: 0,
            ..Default::default()
        }
    }

    fn lancement(&self) -> OptionsLancement {
        OptionsLancement {
            coffre: Some(self.coffre.clone()),
            distant: Some(Arc::new(Fabrique)),
            dossier_donnees: Some(self.donnees()),
            verbeux: true,
            ..Default::default()
        }
    }

    fn lancer(&self, p: &Profil, simulation: bool) -> syncrust_core::Result<Rapport> {
        let r = lancer_avec_options(
            p,
            simulation,
            &self.t.path().join("journaux"),
            &self.lancement(),
        );
        self.verifier_journaux_sans_secret();
        r
    }

    fn ecrire_local(&self, rel: &str, contenu: &[u8], mtime: u64) {
        let c = self.local().join(rel);
        fs::create_dir_all(c.parent().unwrap()).unwrap();
        fs::write(&c, contenu).unwrap();
        fixer_date(&c, mtime);
    }

    fn hotes(&self) -> Option<HotesConnus> {
        HotesConnus::chemin(&self.donnees())
            .exists()
            .then(|| HotesConnus::charger(&self.donnees()).unwrap())
    }

    /// Aucun secret (mots de passe, phrase) dans les journaux écrits.
    fn verifier_journaux_sans_secret(&self) {
        let dossier = self.t.path().join("journaux");
        let Ok(lecture) = fs::read_dir(&dossier) else {
            return;
        };
        let mut secrets: Vec<String> = self
            .infos
            .comptes
            .iter()
            .map(|c| c.mot_de_passe.to_string())
            .collect();
        secrets.push(self.phrase());
        secrets.push("pas-le-bon-mot-de-passe".into());
        secrets.push("pas-la-bonne-phrase".into());
        for e in lecture {
            let texte = fs::read_to_string(e.unwrap().path()).unwrap_or_default();
            for s in &secrets {
                assert!(
                    !texte.contains(s.as_str()),
                    "secret dans le journal :\n{texte}"
                );
            }
        }
    }

    fn texte_journaux(&self) -> String {
        let mut t = String::new();
        if let Ok(l) = fs::read_dir(self.t.path().join("journaux")) {
            for e in l {
                t.push_str(&fs::read_to_string(e.unwrap().path()).unwrap_or_default());
            }
        }
        t
    }
}

fn fixer_date(chemin: &Path, mtime: u64) {
    fs::File::options()
        .write(true)
        .open(chemin)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .unwrap();
}

fn date(chemin: &Path) -> u64 {
    fs::metadata(chemin)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn pannes(f: impl FnOnce(&mut Pannes)) -> Pannes {
    let mut p = Pannes::default();
    f(&mut p);
    p
}

fn contenu(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 % 251) as u8).collect()
}

fn temporaires(dossier: &Path) -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(l) = fs::read_dir(dossier) {
        for e in l.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() {
                v.extend(temporaires(&e.path()));
            } else if n.ends_with(".syncrust.tmp") {
                v.push(n);
            }
        }
    }
    v
}

// ------------------------------------------------------------------ connexion

#[test]
fn mot_de_passe_premier_contact_memorise_en_reel_et_dates_exactes() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"bonjour", T);
    b.ecrire_local("sous/b.bin", &contenu(200_000), T + 7);
    let p = b.profil(Mode::Miroir, "dst");
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!((r.copies, r.cles_hote_memorisees), (2, 1));
    assert_eq!(code_retour(&r), 1, "premier contact : avertissement");
    assert!(r.avertissements.iter().any(|a| a.contains("mémorisée")));
    assert_eq!(fs::read(b.serveur("dst/a.txt")).unwrap(), b"bonjour");
    assert_eq!(
        fs::read(b.serveur("dst/sous/b.bin")).unwrap(),
        contenu(200_000)
    );
    assert_eq!(date(&b.serveur("dst/a.txt")), T);
    assert_eq!(date(&b.serveur("dst/sous/b.bin")), T + 7);
    assert_eq!(r.dates_non_posees, 0);
    let h = b.hotes().expect("hotes_connus écrit");
    let connu = h
        .chercher(&format!("[127.0.0.1]:{}", b.infos.sftp))
        .unwrap();
    assert_eq!(connu.empreinte, b.infos.empreinte_cle_hote);
    assert!(temporaires(&b.serveur("dst")).is_empty());

    // Deuxième passage : rien à faire, rien de mémorisé.
    let r = b.lancer(&p, false).unwrap();
    assert_eq!((r.copies, r.cles_hote_memorisees), (0, 0), "{r:?}");
    assert_eq!(code_retour(&r), 0, "{:?}", r.avertissements);

    // Modification locale de même taille : vue (dates exactes) et recopiée.
    b.ecrire_local("a.txt", b"BONJOUR", T + 100);
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.copies, 1, "{r:?}");
    assert_eq!(fs::read(b.serveur("dst/a.txt")).unwrap(), b"BONJOUR");
    // Miroir : suppression propagée.
    fs::remove_file(b.local().join("sous/b.bin")).unwrap();
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.suppressions, 1, "{r:?}");
    assert!(!b.serveur("dst/sous/b.bin").exists());
}

#[test]
fn simulation_et_plan_acceptent_sans_memoriser_ni_rien_ecrire() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"x", T);
    let p = b.profil(Mode::Miroir, "dst");
    let r = b.lancer(&p, true).unwrap();
    assert_eq!((r.copies, r.cles_hote_memorisees), (1, 0));
    assert!(b.hotes().is_none(), "rien de mémorisé en simulation");
    assert!(!b.serveur("dst").exists(), "rien d'écrit sur le serveur");
    assert!(b.texte_journaux().contains("non mémorisée (simulation)"));
    let (plan, _) = calculer_plan(&p, &b.lancement()).unwrap();
    assert_eq!(plan.actions.len(), 1, "{:?}", plan.actions);
    assert!(b.hotes().is_none(), "rien de mémorisé pour un plan");
    assert!(!b.serveur("dst").exists());
}

#[test]
fn cle_changee_refusee_partout_sans_rien_ecrire() {
    let mut b = Banc::nouveau();
    b.ecrire_local("a.txt", b"x", T);
    let p = b.profil(Mode::Miroir, "dst");
    b.lancer(&p, false).unwrap();
    let avant = fs::read_to_string(HotesConnus::chemin(&b.donnees())).unwrap();
    b.serveurs.regenerer(Regeneration::CleHote).unwrap();
    b.ecrire_local("b.txt", b"y", T);
    for simulation in [false, true] {
        let e = b.lancer(&p, simulation).unwrap_err().to_string();
        assert!(e.contains("A CHANGÉ"), "{e}");
        assert!(e.contains("syncrust hote oublier"), "{e}");
    }
    assert!(calculer_plan(&p, &b.lancement()).is_err());
    assert!(!b.serveur("dst/b.txt").exists());
    assert_eq!(
        fs::read_to_string(HotesConnus::chemin(&b.donnees())).unwrap(),
        avant
    );
}

#[test]
fn empreinte_imposee_bonne_ou_fausse_et_premier_contact_refuse() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"x", T);
    let mut p = b.profil(Mode::Miroir, "dst");
    p.distant.droite.as_mut().unwrap().cle_hote = b.infos.empreinte_cle_hote.clone();
    let r = b.lancer(&p, false).unwrap();
    assert_eq!((r.copies, r.cles_hote_memorisees), (1, 0));
    assert!(b.hotes().is_none(), "empreinte imposée : rien de mémorisé");

    p.distant.droite.as_mut().unwrap().cle_hote =
        "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into();
    let e = b.lancer(&p, false).unwrap_err().to_string();
    assert!(e.contains("empreinte imposée"), "{e}");

    let mut p = b.profil(Mode::Miroir, "dst");
    p.distant.droite.as_mut().unwrap().premier_contact = PremierContact::Refuser;
    let e = b.lancer(&p, false).unwrap_err().to_string();
    assert!(e.contains("hôte inconnu"), "{e}");
    assert!(b.hotes().is_none());
}

#[test]
fn cles_chiffree_et_non_chiffree_mauvaise_phrase_et_mauvais_mot_de_passe() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"x", T);
    // ed25519 chiffrée + phrase.
    let mut p = b.profil(Mode::Miroir, "cle1");
    let o = p.distant.droite.as_mut().unwrap();
    o.identifiant = "cle-sftptest".into();
    o.cle_privee = Some(b.cle("sftptest"));
    o.phrase_cle = "phrase".into();
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.copies, 1, "{r:?}");
    // ECDSA non chiffrée.
    let mut p = b.profil(Mode::Miroir, "cle2");
    let o = p.distant.droite.as_mut().unwrap();
    o.identifiant = "cle-sftpnue".into();
    o.cle_privee = Some(b.cle("sftpnue"));
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.copies, 1, "{r:?}");
    assert!(b.serveur("cle2/a.txt").exists());
    // Mauvaise phrase.
    let mut p = b.profil(Mode::Miroir, "cle3");
    let o = p.distant.droite.as_mut().unwrap();
    o.identifiant = "cle-sftptest".into();
    o.cle_privee = Some(b.cle("sftptest"));
    o.phrase_cle = "mauvaise-phrase".into();
    let e = b.lancer(&p, false).unwrap_err().to_string();
    assert!(e.contains("phrase de passe"), "{e}");
    assert!(
        !e.contains("pas-la-bonne-phrase") && !e.contains(&b.phrase()),
        "{e}"
    );
    // Clé chiffrée sans phrase.
    p.distant.droite.as_mut().unwrap().phrase_cle = String::new();
    let e = b.lancer(&p, false).unwrap_err().to_string();
    assert!(e.contains("indiquez phrase_cle"), "{e}");
    // Mauvais mot de passe.
    let mut p = b.profil(Mode::Miroir, "cle4");
    p.distant.droite.as_mut().unwrap().identifiant = "mauvais".into();
    let e = b.lancer(&p, false).unwrap_err().to_string();
    assert!(e.contains("authentification refusée"), "{e}");
    assert!(!e.contains("pas-le-bon-mot-de-passe"), "{e}");
    assert!(!format!("{e:?}").contains(&b.secret("sftptest")));
    assert!(!b.serveur("cle3").exists() && !b.serveur("cle4").exists());
}

// ------------------------------------------------------------------ reprise

#[test]
fn envoi_coupe_puis_repris_dans_l_execution() {
    let b = Banc::nouveau();
    let donnees = contenu(700_000);
    b.ecrire_local("gros.bin", &donnees, T);
    let p = b.profil(Mode::Sauvegarde, "dst");
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| {
            x.couper_apres_octets = Some(300_000);
            x.une_fois = true;
        }),
    );
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!((r.copies, r.reprises), (1, 1), "{r:?}");
    assert!(r.reconnexions >= 1);
    assert!(r.octets_repris > 0 && r.octets_repris <= 300_000, "{r:?}");
    assert_eq!(fs::read(b.serveur("dst/gros.bin")).unwrap(), donnees);
    assert!(temporaires(&b.serveur("dst")).is_empty());
}

#[test]
fn telechargement_coupe_puis_repris() {
    let b = Banc::nouveau();
    let donnees = contenu(900_000);
    fs::create_dir_all(b.serveur("src")).unwrap();
    fs::write(b.serveur("src/gros.bin"), &donnees).unwrap();
    fixer_date(&b.serveur("src/gros.bin"), T);
    let mut p = Profil::nouveau(
        "essai",
        b.url("src"),
        b.t.path().join("copie").to_str().unwrap(),
        Mode::Sauvegarde,
    );
    p.dossier_etat = Some(b.t.path().join("etat"));
    p.distant.gauche = Some(b.options("mdp-sftptest"));
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| {
            x.couper_apres_octets = Some(400_000);
            x.une_fois = true;
        }),
    );
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(r.copies, 1);
    let copie = b.t.path().join("copie/gros.bin");
    assert_eq!(fs::read(&copie).unwrap(), donnees);
    assert_eq!(date(&copie), T);
    assert!(temporaires(&b.t.path().join("copie")).is_empty());
}

#[test]
fn coupure_definitive_fichier_final_intact_et_arret_dans_le_delai() {
    let b = Banc::nouveau();
    b.ecrire_local("gros.bin", &contenu(500_000), T + 50);
    fs::create_dir_all(b.serveur("dst")).unwrap();
    fs::write(b.serveur("dst/gros.bin"), b"ancien contenu").unwrap();
    fixer_date(&b.serveur("dst/gros.bin"), T);
    let mut p = b.profil(Mode::Sauvegarde, "dst");
    let o = p.distant.droite.as_mut().unwrap();
    o.essais = 1;
    o.delai_operation_s = 2;
    o.delai_connexion_s = 3;
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| {
            x.couper_apres_octets = Some(100_000);
            x.refuser_connexions_apres_coupure = true;
        }),
    );
    let debut = Instant::now();
    let r = b.lancer(&p, false).unwrap();
    assert!(
        debut.elapsed() < Duration::from_secs(30),
        "{:?}",
        debut.elapsed()
    );
    let abandon = r.abandon.clone().unwrap_or_default();
    assert!(abandon.contains("exécution interrompue"), "{r:?}");
    assert!(
        abandon.contains(&format!("sftp://127.0.0.1:{}", b.infos.sftp)),
        "{abandon}"
    );
    assert_eq!(code_retour(&r), 3);
    assert_eq!(
        fs::read(b.serveur("dst/gros.bin")).unwrap(),
        b"ancien contenu"
    );
}

// ------------------------------------------------------------------ dates, renommage

#[test]
fn sans_setstat_la_table_des_dates_prend_le_relais() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"un", T);
    b.ecrire_local("b.txt", b"deux", T + 1);
    let p = b.profil(Mode::Miroir, "dst");
    b.serveurs
        .configurer(Protocoles::Sftp, pannes(|x| x.sans_setstat = true));
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!((r.copies, r.dates_non_posees), (2, 2), "{r:?}");
    assert!(b
        .texte_journaux()
        .contains("le serveur refuse la pose des dates"));
    assert!(
        r.avertissements
            .iter()
            .any(|a| a.contains("table des dates")),
        "{:?}",
        r.avertissements
    );
    assert!(b.t.path().join("etat/essai.dates_distantes.json").exists());
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.copies, 0, "deuxième passage vide : {r:?}");
}

#[test]
fn remplacement_sans_renommage_ecrasant_par_mise_de_cote() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"v1", T);
    let p = b.profil(Mode::Sauvegarde, "dst");
    b.lancer(&p, false).unwrap();
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| {
            x.sans_posix_rename = true;
            x.refuser_renommage_ecrasant = true;
        }),
    );
    b.ecrire_local("a.txt", b"version 2", T + 10);
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(r.copies, 1);
    assert_eq!(fs::read(b.serveur("dst/a.txt")).unwrap(), b"version 2");
    assert!(temporaires(&b.serveur("dst")).is_empty());
    // posix-rename annoncé mais refusé pour une cible existante : repli.
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| x.refuser_renommage_ecrasant = true),
    );
    b.ecrire_local("a.txt", b"version trois", T + 20);
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(fs::read(b.serveur("dst/a.txt")).unwrap(), b"version trois");
}

fn ouvrir(b: &Banc, chemin: &str) -> Box<dyn syncrust_core::Emplacement> {
    let cible = syncrust_core::analyser_url(&b.url(chemin))
        .unwrap()
        .unwrap();
    let mut o = b.options("mdp-sftptest");
    o.cle_hote = b.infos.empreinte_cle_hote.clone();
    let ctx = ContexteDistant {
        simulation: false,
        plan_seul: false,
        coffre: Some(&b.coffre),
        dossier_donnees: Some(&b.donnees()),
        confinement: None,
    };
    Fabrique
        .ouvrir(&cible, &o, &ctx, &mut Journal::new())
        .unwrap()
        .emplacement
}

#[test]
fn renommer_n_ecrase_jamais_et_liens_ignores() {
    let b = Banc::nouveau();
    fs::create_dir_all(b.serveur("r/d")).unwrap();
    fs::write(b.serveur("r/a"), b"a").unwrap();
    fs::write(b.serveur("r/b"), b"b").unwrap();
    let mut e = ouvrir(&b, "r");
    let err = e.renommer("a", "b").unwrap_err();
    assert!(
        !err.fatale && err.message.contains("existe déjà"),
        "{err:?}"
    );
    assert_eq!(fs::read(b.serveur("r/b")).unwrap(), b"b");
    e.renommer("a", "d/a2").unwrap();
    assert_eq!(fs::read(b.serveur("r/d/a2")).unwrap(), b"a");
    // Dossier non vide : erreur non fatale.
    let err = e.supprimer("d", true).unwrap_err();
    assert!(!err.fatale, "{err:?}");
    assert_eq!(e.taille("absent").unwrap(), None);
    assert_eq!(e.taille("b").unwrap(), Some(1));
    // Racine absente : liste vide.
    let mut vide = ouvrir(&b, "absente");
    assert!(vide.lister_dossier("").unwrap().is_empty());
    assert!(
        vide.capacites().dates_exactes,
        "dates exactes dès l'ouverture"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(b.serveur("r/b"), b.serveur("r/lien")).unwrap();
        let l = e.lister_dossier("").unwrap();
        let lien = l.iter().find(|x| x.nom == "lien").unwrap();
        assert_eq!(lien.nature, syncrust_core::NatureElement::Lien);
        let r = e.lister(&syncrust_core::Filtre::aucun()).unwrap();
        assert_eq!(r.liens_ignores, vec!["lien".to_string()]);
    }
}

#[test]
fn verification_apres_copie_relit_le_fichier() {
    let b = Banc::nouveau();
    b.ecrire_local("a.txt", b"contenu verifie", T);
    let mut p = b.profil(Mode::Sauvegarde, "dst");
    p.copie.verifier = true;
    p.copie.pause_s = 0;
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| x.corrompre_une_ecriture = true),
    );
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(r.copies, 1);
    assert!(b.texte_journaux().contains("Vérification de a.txt échouée"));
    // Même sémantique que l'exécuteur disque : seul un échec définitif est
    // compté ; un échec intermédiaire suivi d'une réussite reste au journal.
    assert_eq!(r.verifications_echouees, 0, "{r:?}");
    assert_eq!(
        fs::read(b.serveur("dst/a.txt")).unwrap(),
        b"contenu verifie"
    );
}

// ------------------------------------------------------------------ noms

#[test]
fn noms_traduits_aller_retour() {
    let b = Banc::nouveau();
    fs::create_dir_all(b.serveur("src")).unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut noms_serveur = vec!["100%.txt"];
    #[cfg(unix)]
    noms_serveur.extend(["a:b.txt", "q?\"<>|*.txt", "fin "]);
    for n in &noms_serveur {
        fs::write(b.serveur("src").join(n), n.as_bytes()).unwrap();
    }
    // Serveur → local : noms traduits.
    let copie = b.t.path().join("copie");
    let mut p = Profil::nouveau(
        "descente",
        b.url("src"),
        copie.to_str().unwrap(),
        Mode::Sauvegarde,
    );
    p.dossier_etat = Some(b.t.path().join("etat"));
    p.distant.gauche = Some(b.options("mdp-sftptest"));
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(copie.join("100%25.txt").exists());
    #[cfg(unix)]
    {
        assert!(copie.join("a%3Ab.txt").exists());
        assert!(copie.join("q%3F%22%3C%3E%7C%2A.txt").exists());
        assert!(copie.join("fin%20").exists());
    }
    // Local → serveur : noms retraduits ; un « % » nu est écarté des deux
    // côtés, avec un avertissement.
    fs::write(copie.join("nu%.txt"), b"x").unwrap();
    let mut p = Profil::nouveau(
        "montee",
        copie.to_str().unwrap(),
        b.url("retour"),
        Mode::Miroir,
    );
    p.dossier_etat = Some(b.t.path().join("etat"));
    p.distant.droite = Some(b.options("mdp-sftptest"));
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert!(
        r.avertissements
            .iter()
            .any(|a| a.contains("nu%.txt") && a.contains("non transposable")),
        "{:?}",
        r.avertissements
    );
    for n in &noms_serveur {
        assert_eq!(
            fs::read(b.serveur("retour").join(n)).unwrap(),
            n.as_bytes(),
            "{n}"
        );
    }
    // Deuxième passage : rien n'est recopié ni supprimé.
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(
        (r.copies, r.suppressions, r.erreurs.len()),
        (0, 0, 0),
        "{r:?}"
    );

    // Sans traduction : noms bruts.
    let mut p = Profil::nouveau(
        "brut",
        b.url("src"),
        b.t.path().join("brut").to_str().unwrap(),
        Mode::Sauvegarde,
    );
    p.dossier_etat = Some(b.t.path().join("etat"));
    let mut o = b.options("mdp-sftptest");
    o.traduire_noms = false;
    p.distant.gauche = Some(o);
    let r = b.lancer(&p, false).unwrap();
    assert!(b.t.path().join("brut/100%.txt").exists(), "{r:?}");
}

#[test]
fn synchro_dans_les_deux_sens_avec_conflit() {
    let b = Banc::nouveau();
    b.ecrire_local("commun.txt", b"origine", T);
    let p = b.profil(Mode::Synchro, "sync");
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.copies, 1, "{r:?}");
    // Nouveau fichier côté serveur : redescend.
    fs::write(b.serveur("sync/serveur.txt"), b"du serveur").unwrap();
    // Suppression locale : propagée au serveur.
    fs::remove_file(b.local().join("commun.txt")).unwrap();
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(
        fs::read(b.local().join("serveur.txt")).unwrap(),
        b"du serveur"
    );
    assert!(!b.serveur("sync/commun.txt").exists(), "{r:?}");
    // Conflit : modifié des deux côtés.
    b.ecrire_local("serveur.txt", b"local modifie", now() + 5);
    fs::write(b.serveur("sync/serveur.txt"), b"serveur modifie!").unwrap();
    let r = b.lancer(&p, false).unwrap();
    assert_eq!(r.conflits.len(), 1, "{r:?}");
    assert_eq!(
        fs::read(b.serveur("sync/serveur.txt")).unwrap(),
        b"serveur modifie!"
    );
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn envoi_repris_d_une_execution_a_l_autre() {
    let b = Banc::nouveau();
    let donnees = contenu(600_000);
    b.ecrire_local("gros.bin", &donnees, T);
    let mut p = b.profil(Mode::Sauvegarde, "dst");
    let o = p.distant.droite.as_mut().unwrap();
    o.reprise_seuil_mo = 0;
    o.essais = 1;
    o.delai_operation_s = 2;
    o.delai_connexion_s = 3;
    b.serveurs.configurer(
        Protocoles::Sftp,
        pannes(|x| {
            x.couper_apres_octets = Some(200_000);
            x.refuser_connexions_apres_coupure = true;
        }),
    );
    let r = b.lancer(&p, false).unwrap();
    assert!(r.abandon.is_some(), "{r:?}");
    assert_eq!(
        fs::metadata(b.serveur("dst/gros.bin.syncrust.tmp"))
            .unwrap()
            .len(),
        200_000
    );
    b.serveurs.configurer(Protocoles::Sftp, Pannes::default());
    let r = b.lancer(&p, false).unwrap();
    assert!(r.erreurs.is_empty(), "{:?}", r.erreurs);
    assert_eq!(
        (r.copies, r.reprises, r.octets_repris),
        (1, 1, 200_000),
        "{r:?}"
    );
    assert_eq!(fs::read(b.serveur("dst/gros.bin")).unwrap(), donnees);
    assert!(temporaires(&b.serveur("dst")).is_empty());
}

#[test]
fn dates_exactes_des_l_ouverture_puis_bascule_si_setstat_refuse() {
    let b = Banc::nouveau();
    fs::create_dir_all(b.serveur("r")).unwrap();
    fs::write(b.serveur("r/a.txt"), b"a").unwrap();
    fixer_date(&b.serveur("r/a.txt"), T);
    // Scan juste après l'ouverture : dates fiables.
    let mut e = ouvrir(&b, "r");
    assert!(e.capacites().dates_exactes);
    let s = e.lister(&syncrust_core::Filtre::aucun()).unwrap();
    let a = &s.entrees["a.txt"];
    assert!(!a.date_approx, "{a:?}");
    assert_eq!(a.mtime, T as i64);
    // SETSTAT refusé : bascule pour le reste de la connexion.
    b.serveurs
        .configurer(Protocoles::Sftp, pannes(|x| x.sans_setstat = true));
    let meta = syncrust_core::MetaSource {
        taille: 3,
        mtime: UNIX_EPOCH + Duration::from_secs(T + 9),
    };
    let ecr = e
        .ecrire_fichier(
            "b.txt",
            &mut std::io::Cursor::new(b"bbb".to_vec()),
            &meta,
            &syncrust_core::OptionsEcriture::default(),
        )
        .unwrap();
    assert!(!ecr.date_posee);
    assert!(!e.capacites().dates_exactes);
    let s = e.lister(&syncrust_core::Filtre::aucun()).unwrap();
    assert!(s.entrees["a.txt"].date_approx);
    let mut j = Journal::new();
    e.finaliser(&mut j).unwrap();
}
