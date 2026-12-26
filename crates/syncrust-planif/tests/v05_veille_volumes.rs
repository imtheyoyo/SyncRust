//! B1 (seconde relecture de la v0.5) : aucune exécution automatique quand un
//! autre disque a pris la place de celui du profil.
//!
//! Les tests n'ont qu'un seul volume : le « bon disque » est simulé en
//! inscrivant un autre volume attendu, ce qui fait du volume réel le mauvais.

use chrono::{DateTime, Duration, Local, TimeZone};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::{CleProfil, CoteProfil, Profil, VerrouProfil};
use syncrust_planif::veille::fichiers::{cibles_fichiers, SourceFichiers};
use syncrust_planif::veille::volumes::{
    confirmer_execution, lire_volume, places, Place, VolumesAttendus,
};
use syncrust_planif::veille::{Evenement, ExecutantMemoire, HorlogeSimulee, Pilote};
use syncrust_planif::{Horloge, MoteurVeille, ProfilSurveille, SourceEvenements};

const FICHIERS: &str = "[[declencheurs]]\ntype = \"fichiers\"\ncotes = \"gauche\"\ncalme_s = 30\n";
const PERIODIQUE: &str = "[[declencheurs]]\ntype = \"periodique\"\ntoutes_les_min = 60\n";
const BON_DISQUE: &str = "volume:bon-disque";

struct Banc {
    tmp: tempfile::TempDir,
    chemin: PathBuf,
    profil: Profil,
    cle: CleProfil,
    volumes: Arc<VolumesAttendus>,
    executant: Arc<ExecutantMemoire>,
    horloge: Arc<HorlogeSimulee>,
    pilote: Pilote,
    source: SourceFichiers,
    reception: mpsc::Receiver<Evenement>,
}

impl Banc {
    fn g(&self) -> PathBuf {
        self.tmp.path().join("g")
    }

    fn d(&self) -> PathBuf {
        self.tmp.path().join("d")
    }

    fn donnees(&self) -> PathBuf {
        self.tmp.path().join("data")
    }

    fn place(&self, cote: CoteProfil) -> Place {
        places(&self.cle, &self.profil, &self.chemin)
            .into_iter()
            .find(|p| p.cote == cote)
            .unwrap()
    }

    /// Le volume attendu de `cote` est `volume`.
    fn attendre(&self, cote: CoteProfil, volume: &str) {
        self.volumes.retenir(&self.place(cote), volume).unwrap();
    }

    /// Le volume réel redevient le bon.
    fn rebrancher(&self, cote: CoteProfil) {
        let v = lire_volume(&self.place(cote).racine).unwrap();
        self.attendre(cote, &v.id);
    }

    /// Vérifie les surveillances et transmet les événements au pilote.
    fn verifier(&mut self) -> Vec<Evenement> {
        self.source.verifier_maintenant();
        self.transmettre()
    }

    fn transmettre(&mut self) -> Vec<Evenement> {
        let v: Vec<Evenement> = self.reception.try_iter().collect();
        for e in &v {
            self.pilote.traiter(e.clone());
        }
        v
    }

    /// Écrit à gauche et transmet l'événement `notify`, s'il y en a un.
    fn modifier(&mut self) -> bool {
        fs::write(self.g().join("a.txt"), "x").unwrap();
        match self
            .reception
            .recv_timeout(std::time::Duration::from_millis(700))
        {
            Ok(e) => {
                self.pilote.traiter(e);
                self.transmettre();
                true
            }
            Err(_) => false,
        }
    }

    /// Avance de `n` minutes, d'échéance en échéance ; nombre d'exécutions.
    fn avancer(&mut self, n: i64) -> usize {
        let avant = self.executant.demandes().len();
        let fin = self.horloge.maintenant() + Duration::minutes(n);
        while let Some(e) = self
            .pilote
            .moteur()
            .prochaine_echeance()
            .filter(|e| *e <= fin)
        {
            self.horloge.regler(e.max(self.horloge.maintenant()));
            let k = self.executant.demandes().len();
            self.pilote.traiter(Evenement::Tic);
            if self.executant.demandes().len() > k {
                self.finir();
            }
        }
        self.horloge.regler(fin);
        self.executant.demandes().len() - avant
    }

    fn finir(&mut self) {
        self.pilote.traiter(Evenement::FinExecution {
            profil: self.cle.clone(),
            code: 0,
            journal: None,
        });
    }

    fn avertissements(&self) -> usize {
        self.pilote
            .lignes()
            .iter()
            .filter(|l| l.contains("n'est PAS le volume attendu"))
            .count()
    }
}

fn t0() -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap()
}

/// Profil miroir dont les deux côtés existent ; `preparer` agit avant le
/// démarrage de la veille (côtés, volumes attendus).
fn banc(suite: &str, preparer: impl FnOnce(&Path, &VolumesAttendus, &[Place])) -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    for c in ["g", "d", "data"] {
        fs::create_dir(tmp.path().join(c)).unwrap();
    }
    let chemin = tmp.path().join("p.toml");
    fs::write(
        &chemin,
        format!(
            "nom = \"p\"\ngauche = '{}'\ndroite = '{}'\nmode = \"miroir\"\n{suite}",
            tmp.path().join("g").display(),
            tmp.path().join("d").display()
        ),
    )
    .unwrap();
    let profil = Profil::charger(&chemin).unwrap();
    let cle = VerrouProfil::cle(&profil, Some(&chemin));
    let volumes = VolumesAttendus::sur_disque(&tmp.path().join("data"));
    preparer(tmp.path(), &volumes, &places(&cle, &profil, &chemin));
    let horloge = Arc::new(HorlogeSimulee::nouvelle(t0()));
    let moteur = MoteurVeille::nouveau(
        &ConfigVeille::default(),
        vec![ProfilSurveille {
            cle: cle.clone(),
            chemin: chemin.clone(),
            profil: profil.clone(),
        }],
        horloge.clone(),
    )
    .unwrap();
    let executant = Arc::new(ExecutantMemoire::nouveau());
    let mut pilote = Pilote::nouveau(moteur, executant.clone(), None);
    pilote.definir_volumes(volumes.clone());
    let (source, reception) = source(&cle, &profil, &chemin, &volumes);
    let mut b = Banc {
        tmp,
        chemin,
        profil,
        cle,
        volumes,
        executant,
        horloge,
        pilote,
        source,
        reception,
    };
    b.transmettre();
    // Côtés non surveillés : volumes retenus par des fils.
    let debut = std::time::Instant::now();
    for p in places(&b.cle, &b.profil, &b.chemin) {
        while p.racine.is_dir() && b.volumes.attendu(&p).is_none() && debut.elapsed().as_secs() < 10
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    b
}

fn source(
    cle: &CleProfil,
    profil: &Profil,
    chemin: &Path,
    volumes: &Arc<VolumesAttendus>,
) -> (SourceFichiers, mpsc::Receiver<Evenement>) {
    let mut s = SourceFichiers::avec_periode(
        cibles_fichiers(&[(cle.clone(), profil, chemin.to_path_buf())], &[]),
        std::time::Duration::from_secs(3600),
    )
    .avec_volumes(volumes.clone());
    let (envoi, r) = mpsc::channel();
    s.demarrer(envoi).unwrap();
    (s, r)
}

fn attendre_gauche(v: &VolumesAttendus, p: &[Place], volume: &str) {
    let g = p.iter().find(|p| p.cote == CoteProfil::Gauche).unwrap();
    v.retenir(g, volume).unwrap();
}

/// (a) Clé absente au démarrage : le volume attendu vient du disque.
#[test]
fn cle_absente_au_demarrage_un_autre_disque_arrive() {
    let mut b = banc(FICHIERS, |t, v, p| {
        attendre_gauche(v, p, BON_DISQUE);
        fs::remove_dir(t.join("g")).unwrap();
    });
    assert_eq!(b.source.surveilles(), 0);
    fs::create_dir(b.g()).unwrap();
    let e = b.verifier();
    assert!(
        matches!(&e[..], [Evenement::VolumeInattendu { .. }]),
        "{e:?}"
    );
    assert_eq!((b.source.surveilles(), b.avancer(600)), (0, 0));
    // Signalé une seule fois, jamais adopté.
    assert!(b.verifier().is_empty());
    assert_eq!(b.avertissements(), 1);
    assert_eq!(
        b.volumes.attendu(&b.place(CoteProfil::Gauche)).as_deref(),
        Some(BON_DISQUE)
    );
}

/// (a) Rechargement des profils, clé débranchée : rien n'est oublié.
#[test]
fn rechargement_cle_debranchee_un_autre_disque_arrive() {
    let mut b = banc(FICHIERS, |_, _, _| ());
    assert_eq!(b.source.surveilles(), 1);
    b.attendre(CoteProfil::Gauche, BON_DISQUE);
    fs::rename(b.g(), b.tmp.path().join("ailleurs")).unwrap();
    b.verifier();
    let (s, r) = source(&b.cle, &b.profil, &b.chemin, &b.volumes);
    (b.source, b.reception) = (s, r);
    fs::create_dir(b.g()).unwrap();
    let e = b.verifier();
    assert!(
        matches!(&e[..], [Evenement::VolumeInattendu { .. }]),
        "{e:?}"
    );
    assert_eq!(b.avancer(600), 0);
}

/// (a) Volume jamais vu : surveillé, averti, mais rien n'est lancé.
#[test]
fn volume_jamais_vu_surveille_sans_execution() {
    let mut b = banc(FICHIERS, |t, _, _| {
        fs::remove_dir(t.join("g")).unwrap();
    });
    fs::create_dir(b.g()).unwrap();
    let e = b.verifier();
    assert!(
        matches!(
            &e[..],
            [Evenement::SurveillanceRetablie {
                volume_inconnu: true,
                ..
            }]
        ),
        "{e:?}"
    );
    assert_eq!((b.source.surveilles(), b.avancer(600)), (1, 0));
    assert!(b
        .pilote
        .lignes()
        .iter()
        .any(|l| l.starts_with("AVERTISSEMENT") && l.contains("jamais vu")));
    // Retenu : son retour est ensuite un retour normal.
    assert!(b.modifier());
    assert_eq!(b.avancer(10), 1);
}

/// (b) Autre volume détecté : ses écritures ne lancent rien, les autres
/// déclencheurs non plus.
#[test]
fn autre_volume_ni_surveille_ni_adopte_ni_lance() {
    let mut b = banc(&format!("{FICHIERS}{PERIODIQUE}"), |_, v, p| {
        attendre_gauche(v, p, BON_DISQUE)
    });
    assert_eq!(b.source.surveilles(), 0);
    assert!(!b.modifier(), "écriture sur le mauvais disque signalée");
    // Échéances périodiques et nouveaux essais : toujours refusés, sans répéter
    // l'avertissement.
    assert_eq!(b.avancer(24 * 60), 0);
    assert_eq!(b.avertissements(), 1);
    // Retour du bon disque : une exécution, puis surveillance normale.
    b.rebrancher(CoteProfil::Gauche);
    let e = b.verifier();
    assert!(
        matches!(
            &e[..],
            [Evenement::SurveillanceRetablie {
                volume_inconnu: false,
                ..
            }]
        ),
        "{e:?}"
    );
    assert_eq!(b.avancer(2), 1);
    assert!(b.modifier());
    assert_eq!(b.avancer(2), 1);
}

/// (c) Modification sur A, débranché pendant le calme, B branché.
#[test]
fn echeance_en_attente_annulee_quand_le_disque_change() {
    // Changement vu par la vérification : la demande est annulée.
    let mut b = banc(FICHIERS, |_, _, _| ());
    assert!(b.modifier());
    assert!(b.pilote.moteur().prochaine_echeance().is_some());
    b.attendre(CoteProfil::Gauche, BON_DISQUE);
    let ailleurs = b.tmp.path().join("ailleurs");
    fs::rename(b.g(), &ailleurs).unwrap();
    fs::create_dir(b.g()).unwrap();
    let e = b.verifier();
    assert!(
        e.iter()
            .any(|e| matches!(e, Evenement::VolumeInattendu { .. })),
        "{e:?}"
    );
    assert_eq!(b.pilote.moteur().prochaine_echeance(), None);
    assert_eq!(b.avancer(600), 0);

    // Échéance atteinte avant toute vérification : refusée au lancement.
    let mut b = banc(FICHIERS, |_, _, _| ());
    assert!(b.modifier());
    b.attendre(CoteProfil::Gauche, BON_DISQUE);
    assert_eq!(b.avancer(60), 0);
    // Le refus n'a pas perdu la modification.
    b.rebrancher(CoteProfil::Gauche);
    assert_eq!(b.avancer(20), 1);
}

/// Destination changée alors que seule la source est surveillée : c'est là
/// qu'un miroir supprimerait.
#[test]
fn destination_non_surveillee_sur_un_autre_disque() {
    let mut b = banc(FICHIERS, |_, _, _| ());
    b.attendre(CoteProfil::Droite, BON_DISQUE);
    assert!(b.modifier());
    assert_eq!(b.avancer(60), 0);
    assert_eq!(b.avertissements(), 1);
    // Dossier absent du mauvais disque : refusé aussi (il y serait créé).
    fs::remove_dir(b.d()).unwrap();
    assert_eq!(b.avancer(60), 0);
    b.rebrancher(CoteProfil::Droite);
    assert_eq!(b.avancer(20), 1);
}

/// Raccourci : refusé aussi, avec un avis à chaque appui.
#[test]
fn raccourci_refuse_sur_un_autre_disque() {
    let mut b = banc(
        "[[declencheurs]]\ntype = \"raccourci\"\ntouches = \"Ctrl+Alt+F9\"\n",
        |_, v, p| attendre_gauche(v, p, BON_DISQUE),
    );
    let id = b.pilote.moteur().id_raccourci("Ctrl+Alt+F9").unwrap();
    for n in 1..=2 {
        b.pilote.traiter(Evenement::Raccourci { id });
        assert_eq!((b.executant.demandes().len(), b.avertissements()), (0, n));
    }
    assert_eq!(b.pilote.moteur().en_cours(), 0);
}

/// Exécution manuelle (autre processus) : le disque est adopté.
#[test]
fn execution_manuelle_leve_le_blocage() {
    let mut b = banc(FICHIERS, |_, v, p| attendre_gauche(v, p, BON_DISQUE));
    assert_eq!(b.source.surveilles(), 0);
    assert!(confirmer_execution(&b.donnees(), &b.profil, &b.chemin).unwrap());
    assert!(!confirmer_execution(&b.donnees(), &b.profil, &b.chemin).unwrap());
    b.verifier();
    assert_eq!((b.source.surveilles(), b.avancer(2)), (1, 1));
    // Profil inconnu de la veille : rien n'est inscrit.
    let autre = tempfile::tempdir().unwrap();
    assert!(!confirmer_execution(autre.path(), &b.profil, &b.chemin).unwrap());
    assert_eq!(fs::read_dir(autre.path()).unwrap().count(), 0);
}

/// Premier lancement, clé présente : les volumes sont retenus, rien ne bloque.
#[test]
fn premier_lancement_normal() {
    let mut b = banc(&format!("{FICHIERS}{PERIODIQUE}"), |_, _, _| ());
    assert_eq!(b.source.surveilles(), 1);
    assert_eq!(b.avancer(61), 1);
    for c in [CoteProfil::Gauche, CoteProfil::Droite] {
        assert!(b.volumes.attendu(&b.place(c)).is_some(), "{c:?}");
    }
    // Dossier local supprimé puis recréé sur le même volume.
    fs::rename(b.g(), b.tmp.path().join("ailleurs")).unwrap();
    b.verifier();
    fs::create_dir(b.g()).unwrap();
    b.verifier();
    assert_eq!(b.avancer(2), 1);
    assert_eq!(b.avertissements(), 0);
}

/// Disques en alternance désignés par leur étiquette : l'arrivée du disque vaut
/// désignation, elle n'est ni refusée ni annulée.
#[test]
fn disque_designe_par_le_declencheur_peripherique() {
    // Hors Windows, aucun chemin n'a de lettre : rien à vérifier.
    let temp = std::path::absolute(std::env::temp_dir()).unwrap();
    let Some(l) = syncrust_planif::veille::filtres::lettre_du_chemin(&temp.to_string_lossy())
    else {
        return;
    };
    for (filtre, attendu) in [
        ("etiquette = \"SAUV*\"".to_string(), 1),
        (format!("lettre = \"{l}:\""), 0),
    ] {
        let mut b = banc(
            &format!("[[declencheurs]]\ntype = \"peripherique\"\n{filtre}\n"),
            // Les deux côtés attendent l'ancien disque : sur un seul volume
            // réel, n'en fausser qu'un simulerait des lettres permutées.
            |_, v, p| {
                for place in p {
                    v.retenir(place, BON_DISQUE).unwrap();
                }
            },
        );
        b.pilote.traiter(Evenement::Volume {
            lettre: l,
            etiquette: "SAUVEGARDE".into(),
            numero_serie: "1A2B-3C4D".into(),
            pret: true,
        });
        b.verifier();
        assert_eq!(b.avancer(1), attendu, "{filtre}");
    }
}
