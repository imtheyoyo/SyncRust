//! Lot B v0.4 : parité de l'exécuteur générique avec l'exécuteur v0.3.
//!
//! Chaque scénario est joué deux fois, sur deux copies identiques des mêmes
//! arborescences : par l'exécuteur disque v0.3 (`executer`, scan v0.3, état
//! enregistré par l'exécuteur) et par `executer_entre_emplacements` entre deux
//! `EmplacementLocal` (scan par `Emplacement::lister`, état enregistré depuis
//! une nouvelle liste, comme le moteur distant). Après chaque étape : mêmes
//! plans, mêmes arborescences finales (contenus, dates à la seconde, lecture
//! seule, versions à l'horodatage près) et mêmes compteurs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use syncrust_core::distant::executer::{executer_entre_emplacements, SuiviDistant};
use syncrust_core::distant::local::{ConfigScanLocal, EmplacementLocal};
use syncrust_core::profil::{EmplacementVersions, QuandVersionner};
use syncrust_core::{
    combiner_scans, executer, planifier, scanner_profil_avec_avertissements, CoteProfil,
    Emplacement, Etat, Filtre, Journal, Mode, Plan, Profil, Rapport,
};

const T0: i64 = 1_700_000_000;

fn fixer_mtime(p: &Path, secs: i64) {
    let t = UNIX_EPOCH + Duration::from_secs(secs as u64);
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn ecrire(racine: &Path, rel: &str, contenu: &str, mtime: i64) {
    let p = racine.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    if p.exists() {
        lecture_seule(racine, rel, false);
    }
    fs::write(&p, contenu).unwrap();
    fixer_mtime(&p, mtime);
}

fn lecture_seule(racine: &Path, rel: &str, ro: bool) {
    let p = racine.join(rel);
    let mut perm = fs::metadata(&p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(ro);
    fs::set_permissions(&p, perm).unwrap();
}

fn dossier(racine: &Path, rel: &str) {
    fs::create_dir_all(racine.join(rel)).unwrap();
}

fn supprimer(racine: &Path, rel: &str) {
    let p = racine.join(rel);
    if p.is_dir() {
        fs::remove_dir_all(p).unwrap();
    } else {
        fs::remove_file(p).unwrap();
    }
}

/// Description d'un élément de l'arborescence finale.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Desc {
    Dossier,
    Fichier {
        contenu: Vec<u8>,
        mtime: i64,
        lecture_seule: bool,
    },
}

/// Nom de version sans horodatage ni numéro : `a [2026-…] (2).txt` → `a [T].txt`.
fn normaliser(nom: &str) -> String {
    match (nom.find(" ["), nom.rfind(']')) {
        (Some(d), Some(f)) if f > d => {
            let reste = &nom[f + 1..];
            let reste = match reste.strip_prefix(" (") {
                Some(r) => r.split_once(')').map_or(reste, |(_, x)| x),
                None => reste,
            };
            format!("{} [T]{}", &nom[..d], reste)
        }
        _ => nom.to_string(),
    }
}

fn arbre(racine: &Path) -> Vec<(String, Desc)> {
    fn parcourir(racine: &Path, rel: &str, v: &mut Vec<(String, Desc)>) {
        let Ok(l) = fs::read_dir(racine.join(rel)) else {
            return;
        };
        for e in l {
            let e = e.unwrap();
            let nom = e.file_name().to_string_lossy().into_owned();
            let enfant = if rel.is_empty() {
                nom.clone()
            } else {
                format!("{rel}/{nom}")
            };
            let affiche = enfant
                .split('/')
                .map(normaliser)
                .collect::<Vec<_>>()
                .join("/");
            let m = fs::symlink_metadata(e.path()).unwrap();
            if m.is_dir() {
                v.push((affiche, Desc::Dossier));
                parcourir(racine, &enfant, v);
            } else {
                let mtime = m
                    .modified()
                    .unwrap()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                v.push((
                    affiche,
                    Desc::Fichier {
                        contenu: fs::read(e.path()).unwrap_or_default(),
                        mtime,
                        lecture_seule: m.permissions().readonly(),
                    },
                ));
            }
        }
    }
    let mut v = Vec::new();
    parcourir(racine, "", &mut v);
    v.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| format!("{:?}", a.1).cmp(&format!("{:?}", b.1)))
    });
    v
}

/// Compteurs comparés.
fn compteurs(r: &Rapport) -> [usize; 11] {
    [
        r.copies,
        r.suppressions,
        r.dossiers_crees,
        r.octets as usize,
        r.versions_creees,
        r.erreurs.len(),
        r.conflits.len(),
        r.avertissements.len(),
        r.abandon.is_some() as usize,
        r.verifications_echouees,
        r.simulation as usize,
    ]
}

struct Paire {
    g: PathBuf,
    d: PathBuf,
    etat: PathBuf,
}

impl Paire {
    fn profil(&self, mode: Mode, reglage: fn(&mut Profil)) -> Profil {
        let mut p = Profil::nouveau("parite", &self.g, &self.d, mode);
        p.dossier_etat = Some(self.etat.clone());
        reglage(&mut p);
        p
    }
}

fn base(p: &Profil) -> Option<Etat> {
    if p.mode == Mode::Synchro {
        Etat::charger(p).unwrap()
    } else {
        None
    }
}

/// Exécuteur v0.3 (disque → disque).
fn jouer_v03(p: &Profil, simulation: bool) -> (Plan, Rapport) {
    let (g, d, _) = scanner_profil_avec_avertissements(p).unwrap();
    let plan = planifier(p, &g, &d, base(p).as_ref());
    let r = executer(p, &plan, simulation, &mut Journal::new());
    (plan, r)
}

/// Exécuteur générique entre deux `EmplacementLocal`.
fn jouer_generique(p: &Profil, simulation: bool) -> (Plan, Rapport) {
    let filtre = Filtre::depuis_profil(p).unwrap();
    let mut eg = EmplacementLocal::nouveau(p.gauche.clone(), p.gauche.clone())
        .avec_scan(ConfigScanLocal::depuis_profil(p, CoteProfil::Gauche, None));
    let mut ed = EmplacementLocal::nouveau(p.droite.clone(), p.droite.clone())
        .avec_scan(ConfigScanLocal::depuis_profil(p, CoteProfil::Droite, None));
    let lister = |eg: &mut EmplacementLocal, ed: &mut EmplacementLocal| {
        let sg = eg.lister(&filtre).unwrap();
        let sd = ed.lister(&filtre).unwrap();
        let (g, d, _) = combiner_scans(p, sg, sd);
        (g, d)
    };
    let (g, d) = lister(&mut eg, &mut ed);
    let plan = planifier(p, &g, &d, base(p).as_ref());
    let mut suivi = SuiviDistant::default();
    let r = executer_entre_emplacements(
        p,
        &plan,
        simulation,
        &mut Journal::new(),
        &mut eg,
        &mut ed,
        &mut suivi,
    );
    if p.mode == Mode::Synchro && !simulation && r.erreurs.is_empty() && r.abandon.is_none() {
        let (g2, d2) = lister(&mut eg, &mut ed);
        syncrust_core::etat::enregistrer_depuis_cartes(p, &plan, &g2, &d2).unwrap();
    }
    (plan, r)
}

struct Etape {
    preparer: fn(&Path, &Path),
    simulation: bool,
}

fn reel(preparer: fn(&Path, &Path)) -> Etape {
    Etape {
        preparer,
        simulation: false,
    }
}

fn simule(preparer: fn(&Path, &Path)) -> Etape {
    Etape {
        preparer,
        simulation: true,
    }
}

fn rien(_: &Path, _: &Path) {}

fn sans_reglage(_: &mut Profil) {}

/// Joue un scénario sur les deux exécuteurs et compare après chaque étape.
fn parite(nom: &str, mode: Mode, reglage: fn(&mut Profil), etapes: &[Etape]) -> Vec<Rapport> {
    let mut rapports = Vec::new();
    let tmp = tempfile::tempdir().unwrap();
    let paires: Vec<Paire> = ["v03", "gen"]
        .iter()
        .map(|n| {
            let racine = tmp.path().join(n);
            let p = Paire {
                g: racine.join("gauche"),
                d: racine.join("droite"),
                etat: racine.join("etat"),
            };
            fs::create_dir_all(&p.g).unwrap();
            fs::create_dir_all(&p.d).unwrap();
            p
        })
        .collect();
    for (i, etape) in etapes.iter().enumerate() {
        let mut resultats = Vec::new();
        for (k, paire) in paires.iter().enumerate() {
            (etape.preparer)(&paire.g, &paire.d);
            let p = paire.profil(mode, reglage);
            resultats.push(if k == 0 {
                jouer_v03(&p, etape.simulation)
            } else {
                jouer_generique(&p, etape.simulation)
            });
        }
        let (plan_a, r_a) = &resultats[0];
        let (plan_b, r_b) = &resultats[1];
        assert_eq!(plan_a, plan_b, "{nom}, étape {i} : plans différents");
        assert_eq!(
            compteurs(r_a),
            compteurs(r_b),
            "{nom}, étape {i} : compteurs différents\nv0.3 : {r_a:#?}\ngénérique : {r_b:#?}"
        );
        for cote in ["g", "d"] {
            let (a, b) = match cote {
                "g" => (&paires[0].g, &paires[1].g),
                _ => (&paires[0].d, &paires[1].d),
            };
            assert_eq!(
                arbre(a),
                arbre(b),
                "{nom}, étape {i} : arborescences {cote} différentes"
            );
        }
        let etats: Vec<Option<String>> = paires
            .iter()
            .map(|p| fs::read_to_string(p.etat.join("parite.etat.json")).ok())
            .collect();
        let etats: Vec<Option<serde_json::Value>> = etats
            .iter()
            .map(|e| {
                e.as_ref().map(|t| {
                    let mut v: serde_json::Value = serde_json::from_str(t).unwrap();
                    // Les racines diffèrent (deux copies) : seuls les éléments vus comptent.
                    v["gauche"] = serde_json::Value::Null;
                    v["droite"] = serde_json::Value::Null;
                    v
                })
            })
            .collect();
        assert_eq!(
            etats[0], etats[1],
            "{nom}, étape {i} : états de base différents"
        );
        rapports.push(resultats[1].1.clone());
    }
    rapports
}

// ---------- Sauvegarde ----------

#[test]
fn p01_sauvegarde_nouveaux_fichiers_et_dossiers() {
    parite(
        "p01",
        Mode::Sauvegarde,
        sans_reglage,
        &[reel(|g, _| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(g, "s/b.txt", "bb", T0 + 1);
            ecrire(g, "s/t/c.txt", "ccc", T0 + 2);
            dossier(g, "vide");
            ecrire(g, "été/ünï.txt", "u", T0 + 3);
        })],
    );
}

#[test]
fn p02_sauvegarde_fichier_modifie_et_identique() {
    parite(
        "p02",
        Mode::Sauvegarde,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "nouveau", T0 + 100);
            ecrire(d, "a.txt", "ancien", T0);
            ecrire(g, "b.txt", "pareil", T0);
            ecrire(d, "b.txt", "pareil", T0);
        })],
    );
}

#[test]
fn p03_sauvegarde_droite_plus_recente() {
    parite(
        "p03",
        Mode::Sauvegarde,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "gauche", T0);
            ecrire(d, "a.txt", "droite plus récente", T0 + 100);
        })],
    );
}

#[test]
fn p04_sauvegarde_orphelins_conserves() {
    parite(
        "p04",
        Mode::Sauvegarde,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(d, "x.txt", "x", T0);
            ecrire(d, "y/z.txt", "z", T0);
        })],
    );
}

// ---------- Miroir ----------

#[test]
fn p05_miroir_supprime_les_orphelins() {
    let r = parite(
        "p05",
        Mode::Miroir,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(d, "x.txt", "x", T0);
            ecrire(d, "y/z.txt", "z", T0);
            dossier(d, "y/w/v");
        })],
    );
    assert_eq!(r[0].suppressions, 5, "{:?}", r[0]);
}

#[test]
fn p06_miroir_dossier_avec_exclus_conserve() {
    parite(
        "p06",
        Mode::Miroir,
        |p| p.exclusions.push("*.log".into()),
        &[reel(|g, d| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(d, "y/garde.log", "exclu", T0);
            ecrire(d, "y/suppr.txt", "x", T0);
        })],
    );
}

fn versions_droite(p: &mut Profil) {
    p.versions.droite = true;
}

#[test]
fn p07_miroir_version_par_dossier_au_remplacement() {
    let r = parite(
        "p07",
        Mode::Miroir,
        versions_droite,
        &[reel(|g, d| {
            ecrire(g, "s/a.txt", "v2", T0 + 100);
            ecrire(d, "s/a.txt", "v1", T0);
            ecrire(g, "r.txt", "v2", T0 + 100);
            ecrire(d, "r.txt", "v1", T0);
        })],
    );
    assert_eq!((r[0].copies, r[0].versions_creees), (2, 2));
}

#[test]
fn p08_miroir_version_par_dossier_a_la_suppression() {
    parite(
        "p08",
        Mode::Miroir,
        versions_droite,
        &[reel(|g, d| {
            ecrire(g, "s/garde.txt", "g", T0);
            ecrire(d, "s/garde.txt", "g", T0);
            ecrire(d, "s/x.txt", "x", T0);
            ecrire(d, "r.txt", "r", T0);
        })],
    );
}

#[test]
fn p09_miroir_versions_a_la_racine() {
    parite(
        "p09",
        Mode::Miroir,
        |p| {
            p.versions.droite = true;
            p.versions.emplacement = EmplacementVersions::Racine;
        },
        &[reel(|g, d| {
            ecrire(g, "s/t/a.txt", "v2", T0 + 100);
            ecrire(d, "s/t/a.txt", "v1", T0);
            ecrire(g, "s/garde.txt", "g", T0);
            ecrire(d, "s/garde.txt", "g", T0);
            ecrire(d, "s/x.txt", "x", T0);
            ecrire(d, "r.txt", "r", T0);
        })],
    );
}

#[test]
fn p10_miroir_purge_des_versions() {
    parite(
        "p10",
        Mode::Miroir,
        |p| {
            p.versions.droite = true;
            p.versions.max_versions = 1;
        },
        &[
            reel(|g, d| {
                ecrire(g, "a.txt", "v1", T0);
                ecrire(d, "a.txt", "v0", T0 - 100);
            }),
            reel(|g, _| ecrire(g, "a.txt", "v2", T0 + 100)),
            reel(|g, _| ecrire(g, "a.txt", "v3", T0 + 200)),
        ],
    );
}

#[test]
fn p11_miroir_dossier_ne_contenant_plus_que_des_versions() {
    let r = parite(
        "p11",
        Mode::Miroir,
        versions_droite,
        &[
            reel(|g, d| {
                ecrire(g, "a.txt", "a", T0);
                ecrire(d, "y/x.txt", "x", T0);
            }),
            // Second passage : y ne contient plus que $SRV$, il est conservé.
            reel(rien),
        ],
    );
    assert_eq!((r[0].suppressions, r[0].versions_creees), (1, 1));
    assert_eq!(r[1].suppressions, 0);
}

// ---------- Synchro ----------

#[test]
fn p12_synchro_premier_passage() {
    parite(
        "p12",
        Mode::Synchro,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(d, "b.txt", "b", T0);
            ecrire(g, "c.txt", "c gauche", T0 + 100);
            ecrire(d, "c.txt", "c droite", T0);
            ecrire(d, "s/t/d.txt", "d", T0);
        })],
    );
}

#[test]
fn p13_synchro_modifications_alternees() {
    parite(
        "p13",
        Mode::Synchro,
        sans_reglage,
        &[
            reel(|g, d| {
                ecrire(g, "a.txt", "a", T0);
                ecrire(d, "b.txt", "b", T0);
            }),
            reel(|g, _| ecrire(g, "a.txt", "a modifié", T0 + 100)),
            reel(|_, d| ecrire(d, "b.txt", "b modifié", T0 + 200)),
            reel(rien),
        ],
    );
}

#[test]
fn p14_synchro_propagation_d_une_suppression_a_gauche() {
    let r = parite(
        "p14",
        Mode::Synchro,
        sans_reglage,
        &[
            reel(|g, _| {
                ecrire(g, "a.txt", "a", T0);
                ecrire(g, "b.txt", "b", T0);
            }),
            reel(|g, _| supprimer(g, "a.txt")),
        ],
    );
    assert_eq!(r[1].suppressions, 1);
}

#[test]
fn p15_synchro_propagation_d_un_dossier_supprime_a_droite() {
    parite(
        "p15",
        Mode::Synchro,
        sans_reglage,
        &[
            reel(|g, _| {
                ecrire(g, "s/x.txt", "x", T0);
                ecrire(g, "s/t/y.txt", "y", T0);
                ecrire(g, "garde.txt", "g", T0);
            }),
            reel(|_, d| supprimer(d, "s")),
        ],
    );
}

#[test]
fn p16_synchro_conflit_des_deux_cotes() {
    let r = parite(
        "p16",
        Mode::Synchro,
        sans_reglage,
        &[
            reel(|g, _| ecrire(g, "a.txt", "a", T0)),
            reel(|g, d| {
                ecrire(g, "a.txt", "gauche", T0 + 100);
                ecrire(d, "a.txt", "droite!", T0 + 200);
            }),
            reel(rien),
        ],
    );
    assert_eq!(r[1].conflits.len(), 1);
}

#[test]
fn p17_synchro_supprime_d_un_cote_modifie_de_l_autre() {
    parite(
        "p17",
        Mode::Synchro,
        sans_reglage,
        &[
            reel(|g, _| ecrire(g, "a.txt", "a", T0)),
            reel(|g, d| {
                supprimer(g, "a.txt");
                ecrire(d, "a.txt", "modifié", T0 + 100);
            }),
        ],
    );
}

// ---------- Options de remplacement et lecture seule ----------

#[test]
fn p18_ne_pas_remplacer_par_vide() {
    parite(
        "p18",
        Mode::Miroir,
        |p| p.decisions.ne_pas_remplacer_par_vide = true,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "", T0 + 100);
            ecrire(d, "a.txt", "contenu", T0);
            ecrire(g, "b.txt", "nouveau", T0 + 100);
            ecrire(d, "b.txt", "", T0);
        })],
    );
}

#[test]
fn p19_lecture_seule_jamais_ecrasee() {
    parite(
        "p19",
        Mode::Miroir,
        |p| p.attributs.ne_pas_ecraser_lecture_seule = true,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "nouveau", T0 + 100);
            ecrire(d, "a.txt", "protégé", T0);
            lecture_seule(d, "a.txt", true);
        })],
    );
}

#[test]
fn p20_lecture_seule_jamais_supprimee() {
    parite(
        "p20",
        Mode::Miroir,
        |p| p.attributs.ne_pas_supprimer_lecture_seule = true,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "a", T0);
            ecrire(d, "x.txt", "protégé", T0);
            lecture_seule(d, "x.txt", true);
            ecrire(d, "y.txt", "libre", T0);
        })],
    );
}

#[test]
fn p21_lecture_seule_remplacee_et_supprimee_si_permis() {
    parite(
        "p21",
        Mode::Miroir,
        sans_reglage,
        &[reel(|g, d| {
            ecrire(g, "a.txt", "nouveau", T0 + 100);
            ecrire(d, "a.txt", "ancien", T0);
            lecture_seule(d, "a.txt", true);
            ecrire(d, "x.txt", "orphelin", T0);
            lecture_seule(d, "x.txt", true);
        })],
    );
}

/// Écritures refusées à travers un lien de la destination : erreurs, puis
/// abandon au-delà de `max_erreurs`.
#[cfg(unix)]
#[test]
fn p22_max_erreurs() {
    let r = parite(
        "p22",
        Mode::Sauvegarde,
        |p| p.garde.max_erreurs = Some(1),
        &[reel(|g, d| {
            let ailleurs = d.parent().unwrap().join("ailleurs");
            fs::create_dir_all(&ailleurs).unwrap();
            std::os::unix::fs::symlink(&ailleurs, d.join("lien")).unwrap();
            ecrire(g, "lien/a.txt", "a", T0);
            ecrire(g, "lien/b.txt", "b", T0);
            ecrire(g, "lien/c.txt", "c", T0);
            ecrire(g, "z.txt", "z", T0);
        })],
    );
    assert!(
        r[0].abandon.is_some() && r[0].erreurs.len() == 2,
        "{:?}",
        r[0]
    );
}

// ---------- Simulation ----------

#[test]
fn p23_simulation_puis_execution_du_miroir() {
    parite(
        "p23",
        Mode::Miroir,
        |p| p.exclusions.push("*.log".into()),
        &[
            simule(|g, d| {
                ecrire(g, "a.txt", "a2", T0 + 100);
                ecrire(d, "a.txt", "a1", T0);
                ecrire(g, "n/b.txt", "b", T0);
                ecrire(d, "x/y/z.txt", "z", T0);
                ecrire(d, "e/garde.log", "exclu", T0);
                ecrire(d, "e/suppr.txt", "s", T0);
            }),
            reel(rien),
            simule(rien),
        ],
    );
}

#[test]
fn p24_simulation_avec_versions() {
    parite(
        "p24",
        Mode::Miroir,
        versions_droite,
        &[
            simule(|g, d| {
                ecrire(g, "a.txt", "a2", T0 + 100);
                ecrire(d, "a.txt", "a1", T0);
                ecrire(d, "y/x.txt", "x", T0);
                ecrire(d, "w/v/u.txt", "u", T0);
            }),
            reel(rien),
            simule(rien),
        ],
    );
}

#[test]
fn p25_synchro_versions_des_deux_cotes() {
    parite(
        "p25",
        Mode::Synchro,
        |p| {
            p.versions.gauche = true;
            p.versions.droite = true;
            p.versions.quand = QuandVersionner::RemplaceEtSupprime;
        },
        &[
            reel(|g, d| {
                ecrire(g, "a.txt", "a", T0);
                ecrire(d, "b.txt", "b", T0);
                ecrire(g, "c.txt", "c", T0);
            }),
            reel(|g, d| {
                ecrire(g, "a.txt", "a modifié", T0 + 100);
                ecrire(d, "b.txt", "b modifié", T0 + 100);
            }),
            reel(|g, _| supprimer(g, "c.txt")),
            simule(|_, d| supprimer(d, "a.txt")),
            reel(rien),
        ],
    );
}

// ---------- Hors des 25 : vérification après copie ----------

#[test]
fn p26_verification_apres_copie() {
    let r = parite(
        "p26",
        Mode::Miroir,
        |p| {
            p.copie.verifier = true;
            p.versions.droite = true;
        },
        &[reel(|g, d| {
            ecrire(g, "a.txt", "nouveau", T0 + 100);
            ecrire(d, "a.txt", "ancien", T0);
            ecrire(g, "n/b.txt", "b", T0);
        })],
    );
    assert_eq!((r[0].copies, r[0].versions_creees), (2, 1));
}

/// Contrôle de l'outil de comparaison lui-même.
#[test]
fn normalisation_des_noms_de_version() {
    assert_eq!(normaliser("a [2026-03-04 05h06m07s].txt"), "a [T].txt");
    assert_eq!(normaliser("a [2026-03-04 05h06m07s] (2).txt"), "a [T].txt");
    assert_eq!(
        normaliser("sans_ext [2026-03-04 05h06m07s]"),
        "sans_ext [T]"
    );
    assert_eq!(normaliser("a.txt"), "a.txt");
    let _ = BTreeMap::<String, Desc>::new();
}
