//! Outils MCP de la v0.5, lot F : veille (`docs/PLAN_v0.5.md` §8.2 et §8.3).
//!
//! La veille du serveur tourne **dans le processus MCP** (P16 : pas de
//! processus enfant) :
//! - profils de la racine seulement, chargés avec le confinement du serveur
//!   (`--autoriser-programmes`, `--autoriser-vss`, hôtes distants…) ;
//! - exécutions par `lancer_avec_options` avec les options du serveur
//!   (déclencheur de la veille, journal à côté du profil) ; l'arrêt de la
//!   veille les annule entre deux actions ;
//! - horloge réelle ou simulée (`syncrust_veille_avancer`) ;
//! - raccourcis, périphériques, programmes, inactivité et reprise : simulés
//!   par `syncrust_veille_injecter` (aucune fenêtre, aucun sondage) ;
//!   surveillance des fichiers réelle (`notify`), sous la racine seulement.
//!
//! Une seule veille à la fois ; les profils modifiés sont rechargés à chaque
//! appel d'un outil de la veille.

use crate::outils::{charger, options_lancement, relatif, resoudre, texte, Config};
use chrono::{Duration, Local, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;
use syncrust_core::{code_retour, lancer_avec_options, CleProfil, ConfigGlobale, CoteProfil};
use syncrust_planif::veille::fichiers::{cibles_fichiers, SourceFichiers};
use syncrust_planif::veille::pilote::{boucle, charger_fichiers, fichiers_des_motifs, Pilote};
use syncrust_planif::veille::volumes::VolumesAttendus;
use syncrust_planif::{
    Decision, Demande, Evenement, Executant, Horloge, HorlogeSimulee, HorlogeSysteme, Lancement,
    SourceEvenements,
};

/// Attente maximale de la fin des exécutions (`syncrust_veille_avancer`).
const ATTENTE_MAX: std::time::Duration = std::time::Duration::from_secs(120);
/// Avance maximale en une fois (minutes : 31 jours).
const MINUTES_MAX: u64 = 31 * 24 * 60;

struct VeilleMcp {
    pilote: Arc<Mutex<Pilote>>,
    horloge: Arc<dyn Horloge>,
    simulee: Option<Arc<HorlogeSimulee>>,
    envoi: mpsc::Sender<Evenement>,
    fil: Option<JoinHandle<()>>,
    fichiers: SourceFichiers,
    volumes: Arc<VolumesAttendus>,
    annulation: Arc<AtomicBool>,
    motifs: Vec<String>,
    /// PID simulés des programmes injectés (nom en minuscules → PID).
    pids: BTreeMap<String, Vec<u32>>,
    prochain_pid: u32,
}

static VEILLE: Mutex<Option<VeilleMcp>> = Mutex::new(None);

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    vec![
        o("syncrust_veille_demarrer",
          "Démarre la veille dans le serveur (une seule à la fois) pour des profils de la racine (chemins ou motifs `dossier/*.toml` ; défaut : [veille] profils de data/syncrust.toml). Exécutions dans le serveur, avec son confinement. `horloge` : reelle (défaut) ou simulee (le temps n'avance que par syncrust_veille_avancer ; `debut` = AAAA-MM-JJTHH:MM). Raccourcis, périphériques et programmes se simulent par syncrust_veille_injecter ; les changements de fichiers sont surveillés réellement.",
          json!({"profils":{"type":"array","items":{"type":"string"}},
                 "horloge":{"type":"string","enum":["reelle","simulee"]},
                 "debut":{"type":"string"}}),
          json!([])),
        o("syncrust_veille_injecter",
          "Injecte un événement dans la veille : {type:peripherique, lettre, etiquette, numero_serie, pret?} ; {type:raccourci, touches} ; {type:programme, nom, evenement:demarrage|arret, pid?} ; {type:inactivite, secondes} ; {type:reprise} ; {type:fichiers, profil, cote:gauche|droite}. Renvoie les décisions et l'état.",
          json!({"evenement":{"type":"object"}}),
          json!(["evenement"])),
        o("syncrust_veille_avancer",
          "Horloge simulée : avance de `minutes`, en traitant chaque échéance dans l'ordre et en attendant la fin des exécutions lancées (120 s au plus chacune).",
          json!({"minutes":{"type":"integer","minimum":0,"maximum":MINUTES_MAX}}),
          json!(["minutes"])),
        o("syncrust_veille_etat",
          "État de la veille : profils et déclencheurs, prochaines échéances, file d'attente, exécutions (profil, déclencheur, code, journal), dernières lignes du journal de la veille.",
          json!({}), json!([])),
        o("syncrust_veille_arreter",
          "Arrête la veille (les exécutions en cours sont annulées entre deux actions).",
          json!({}), json!([])),
    ]
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    let r = match nom {
        "syncrust_veille_demarrer" => demarrer(args, racine, cfg),
        "syncrust_veille_injecter" => injecter(args, racine, cfg),
        "syncrust_veille_avancer" => avancer(args, racine, cfg),
        "syncrust_veille_etat" => avec_veille(racine, cfg, |v| Ok(etat(v, racine))),
        "syncrust_veille_arreter" => arreter(),
        _ => return None,
    };
    Some(r)
}

fn verrou() -> std::sync::MutexGuard<'static, Option<VeilleMcp>> {
    VEILLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Motif de profil confiné : relatif, sans `..`.
fn controler_motif(m: &str) -> Result<(), String> {
    let p = Path::new(m);
    if p.is_absolute()
        || m.starts_with(['\\', '/'])
        || m.split(['\\', '/']).any(|c| c == "..")
        || p.components().any(|c| matches!(c, Component::Prefix(_)))
    {
        return Err(format!(
            "motif de profil refusé (relatif à la racine, sans ..) : {m}"
        ));
    }
    Ok(())
}

/// Fichiers des motifs, tous confinés à la racine (liens compris).
fn fichiers(racine: &Path, motifs: &[String]) -> Vec<PathBuf> {
    fichiers_des_motifs(racine, motifs)
        .into_iter()
        .filter(|f| resoudre(racine, &f.to_string_lossy()).is_ok())
        .collect()
}

fn chargeur(
    racine: &Path,
    cfg: &Config,
) -> impl Fn(&Path) -> std::result::Result<syncrust_core::Profil, String> + Send + Sync {
    let racine = racine.to_path_buf();
    let cfg = cfg.clone();
    move |f: &Path| {
        let (p, _) = charger(&racine, &json!({"profil": f.to_string_lossy()}), &cfg)?;
        p.verifier_coherence().map_err(|e| e.to_string())?;
        let config = ConfigGlobale::charger(&racine.join("data")).ok();
        if let Some(m) = syncrust_planif::tache::gestion::refus_secrets(&p, config.as_ref()) {
            return Err(m);
        }
        Ok(p)
    }
}

/// Exécutant du serveur : `lancer_avec_options` dans un fil, avec les options
/// et le confinement du serveur.
struct ExecutantInterne {
    racine: PathBuf,
    cfg: Config,
    envoi: Mutex<mpsc::Sender<Evenement>>,
    annulation: Arc<AtomicBool>,
    horloge: Arc<dyn Horloge>,
}

fn executer_profil(
    racine: &Path,
    cfg: &Config,
    d: &Demande,
    annulation: Arc<AtomicBool>,
) -> Result<(i32, Option<String>), String> {
    let (p, chemin) = charger(racine, &json!({"profil": d.chemin.to_string_lossy()}), cfg)?;
    let dossier = chemin.parent().unwrap_or(racine).join("journaux");
    std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
    let mut options = options_lancement(racine, cfg, false)?;
    options.declencheur = d.declencheur.clone();
    options.annulation = Some(annulation);
    let minutes = p.planification.as_ref().map_or(0, |pl| pl.duree_max_min);
    if minutes > 0 {
        options.echeance =
            Some(Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60));
    }
    let r = lancer_avec_options(&p, false, &dossier, &options).map_err(|e| e.to_string())?;
    Ok((
        code_retour(&r),
        r.journal.as_ref().map(|j| relatif(racine, j)),
    ))
}

impl Executant for ExecutantInterne {
    fn lancer(&self, d: &Demande) -> syncrust_core::Result<Lancement> {
        let (racine, cfg, annulation) = (
            self.racine.clone(),
            self.cfg.clone(),
            self.annulation.clone(),
        );
        let envoi = self.envoi.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let demande = d.clone();
        std::thread::spawn(move || {
            let (code, journal) =
                executer_profil(&racine, &cfg, &demande, annulation).unwrap_or((2, None));
            let _ = envoi.send(Evenement::FinExecution {
                profil: demande.profil,
                code,
                journal,
            });
        });
        Ok(Lancement {
            profil: d.profil.clone(),
            pid: None,
            debut: self.horloge.maintenant(),
        })
    }

    fn est_occupe(&self, cle: &CleProfil) -> bool {
        syncrust_core::VerrouProfil::est_occupe(cle).unwrap_or(false)
    }
}

fn demarrer(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let mut g = verrou();
    if g.is_some() {
        return Err("une veille est déjà démarrée (syncrust_veille_arreter)".into());
    }
    let config = ConfigGlobale::charger(&racine.join("data")).map_err(|e| e.to_string())?;
    let motifs: Vec<String> = match a.get("profils").and_then(Value::as_array) {
        Some(l) => l
            .iter()
            .map(|x| {
                x.as_str()
                    .map(String::from)
                    .ok_or("« profils » : liste de chaînes")
            })
            .collect::<Result<_, _>>()?,
        None => config.veille.profils.clone(),
    };
    for m in &motifs {
        controler_motif(m)?;
    }
    let simulee = match a.get("horloge").and_then(Value::as_str) {
        None | Some("reelle") => None,
        Some("simulee") => {
            let debut = match a.get("debut").and_then(Value::as_str) {
                None => Local::now(),
                Some(t) => {
                    let n = NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M")
                        .map_err(|_| "« debut » : AAAA-MM-JJTHH:MM attendu")?;
                    Local
                        .from_local_datetime(&n)
                        .earliest()
                        .ok_or("« debut » : heure locale inexistante")?
                }
            };
            Some(Arc::new(HorlogeSimulee::nouvelle(debut)))
        }
        Some(_) => return Err("« horloge » : reelle ou simulee".into()),
    };
    let horloge: Arc<dyn Horloge> = match &simulee {
        Some(h) => h.clone(),
        None => Arc::new(HorlogeSysteme),
    };
    let (envoi, reception) = mpsc::channel::<Evenement>();
    let annulation = Arc::new(AtomicBool::new(false));
    let executant = Arc::new(ExecutantInterne {
        racine: racine.to_path_buf(),
        cfg: cfg.clone(),
        envoi: Mutex::new(envoi.clone()),
        annulation: annulation.clone(),
        horloge: horloge.clone(),
    });
    let chargement = charger_fichiers(&fichiers(racine, &motifs), &chargeur(racine, cfg));
    let mut pilote =
        Pilote::depuis_chargement(&config.veille, chargement, horloge.clone(), executant, None)
            .map_err(|e| e.to_string())?;
    let volumes = VolumesAttendus::sur_disque(&racine.join("data"));
    pilote.definir_volumes(volumes.clone());
    let mut source = SourceFichiers::nouvelle(cibles_fichiers(
        &pilote.moteur().profils_actifs(),
        &[racine.join("data")],
    ))
    .avec_volumes(volumes.clone());
    let _ = source.demarrer(envoi.clone());
    for e in source.erreurs.clone() {
        pilote.erreur(&e);
    }
    // Avis (lancement interactif) : toast, comme `syncrust veille`.
    let aumid = config.notifications.aumid.clone();
    pilote.definir_annonce(Box::new(move |a| {
        let (profil, ligne) = a.texte();
        let xml = syncrust_notif::toast::xml_simple(&format!("SyncRust : {profil}"), &[&ligne]);
        match syncrust_notif::toast::afficher(&aumid, &xml) {
            (true, m) => Ok(m),
            (false, m) => Err(m),
        }
    }));
    pilote.info("veille démarrée (serveur MCP)");
    pilote.traiter(Evenement::Tic);
    let pilote = Arc::new(Mutex::new(pilote));
    let (p2, h2, temps_reel) = (pilote.clone(), horloge.clone(), simulee.is_none());
    let fil = std::thread::spawn(move || {
        boucle(&p2, &reception, h2.as_ref(), temps_reel, |_| true);
    });
    let v = VeilleMcp {
        pilote,
        horloge,
        simulee,
        envoi,
        fil: Some(fil),
        fichiers: source,
        volumes,
        annulation,
        motifs,
        pids: BTreeMap::new(),
        prochain_pid: 10_000,
    };
    let r = etat(&v, racine);
    *g = Some(v);
    Ok(r)
}

/// Recharge les profils modifiés, puis appelle `f`.
fn avec_veille(
    racine: &Path,
    cfg: &Config,
    f: impl FnOnce(&mut VeilleMcp) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut g = verrou();
    let v = g
        .as_mut()
        .ok_or("aucune veille démarrée (syncrust_veille_demarrer)")?;
    let liste = fichiers(racine, &v.motifs);
    let change = v
        .pilote
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .a_change(&liste);
    if change {
        let chargement = charger_fichiers(&liste, &chargeur(racine, cfg));
        let mut p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
        p.appliquer_chargement(chargement);
        let mut s = SourceFichiers::nouvelle(cibles_fichiers(
            &p.moteur().profils_actifs(),
            &[racine.join("data")],
        ))
        .avec_volumes(v.volumes.clone());
        let _ = s.demarrer(v.envoi.clone());
        v.fichiers = s;
        p.traiter(Evenement::Tic);
    }
    f(v)
}

fn etat(v: &VeilleMcp, racine: &Path) -> Value {
    let p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
    let mut e = p.moteur().etat();
    for x in &mut e.profils {
        x.chemin = relatif(racine, Path::new(&x.chemin));
    }
    let lignes = p.lignes();
    let debut = lignes.len().saturating_sub(50);
    json!({
        "horloge": if v.simulee.is_some() { "simulee" } else { "reelle" },
        "maintenant": syncrust_core::journal::schema::horodater(&v.horloge.maintenant()),
        "etat": e,
        "lignes": &lignes[debut..],
    })
}

fn decisions_json(d: &[Decision], v: &VeilleMcp) -> Vec<Value> {
    let p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
    let nom = |c: &CleProfil| p.moteur().nom_profil(c).unwrap_or_default();
    d.iter()
        .map(|x| match x {
            Decision::Lancer(d) => {
                json!({"decision":"lancer","profil":nom(&d.profil),"declencheur":d.declencheur.vers_argument()})
            }
            Decision::MettreEnFile(d) => {
                json!({"decision":"en_file","profil":nom(&d.profil),"declencheur":d.declencheur.vers_argument()})
            }
            Decision::Ignorer { profil, raison } => {
                json!({"decision":"ignorer","profil":nom(profil),"raison":raison})
            }
            Decision::Refuser { profil, raison } => {
                json!({"decision":"refuser","profil":nom(profil),"raison":raison})
            }
        })
        .collect()
}

fn injecter(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let ev = a
        .get("evenement")
        .filter(|e| e.is_object())
        .ok_or("paramètre « evenement » manquant (objet avec « type »)")?
        .clone();
    avec_veille(racine, cfg, |v| {
        let genre = texte(&ev, "type")?;
        let e = match genre {
            "peripherique" => {
                let l = texte(&ev, "lettre")?
                    .trim()
                    .trim_end_matches(['\\', ':'])
                    .to_ascii_uppercase();
                let lettre = match l.chars().collect::<Vec<_>>()[..] {
                    [c] if c.is_ascii_alphabetic() => c,
                    _ => return Err("« lettre » : une lettre de lecteur (E ou E:)".into()),
                };
                Evenement::Volume {
                    lettre,
                    etiquette: ev
                        .get("etiquette")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    numero_serie: ev
                        .get("numero_serie")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    pret: ev.get("pret").and_then(Value::as_bool).unwrap_or(true),
                }
            }
            "raccourci" => {
                let t = texte(&ev, "touches")?;
                let p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
                let id = p
                    .moteur()
                    .id_raccourci(t)
                    .ok_or_else(|| format!("raccourci non surveillé : {t}"))?;
                Evenement::Raccourci { id }
            }
            "programme" => {
                let nom = texte(&ev, "nom")?.to_string();
                let demarre = match texte(&ev, "evenement")? {
                    "demarrage" => true,
                    "arret" => false,
                    _ => return Err("« evenement » : demarrage ou arret".into()),
                };
                let cle = nom.to_lowercase();
                let pid = match ev.get("pid").and_then(Value::as_u64) {
                    Some(p) => u32::try_from(p).map_err(|_| "« pid » trop grand")?,
                    None if demarre => {
                        v.prochain_pid += 1;
                        v.prochain_pid
                    }
                    None => v
                        .pids
                        .get(&cle)
                        .and_then(|l| l.last().copied())
                        .unwrap_or(0),
                };
                let l = v.pids.entry(cle).or_default();
                if demarre {
                    l.push(pid);
                } else {
                    l.retain(|x| *x != pid);
                }
                Evenement::Processus { nom, pid, demarre }
            }
            "inactivite" => Evenement::Inactivite {
                secondes: ev
                    .get("secondes")
                    .and_then(Value::as_u64)
                    .ok_or("« secondes » manquant")?,
            },
            "reprise" => Evenement::Reprise,
            "fichiers" => {
                let chemin = resoudre(racine, texte(&ev, "profil")?)?;
                let cote = match texte(&ev, "cote")? {
                    "gauche" => CoteProfil::Gauche,
                    "droite" => CoteProfil::Droite,
                    _ => return Err("« cote » : gauche ou droite".into()),
                };
                let p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
                let cle = p
                    .moteur()
                    .profils_actifs()
                    .into_iter()
                    .find(|(_, _, c)| {
                        resoudre(racine, &c.to_string_lossy()).ok() == Some(chemin.clone())
                    })
                    .map(|(c, _, _)| c)
                    .ok_or("profil non surveillé par la veille")?;
                Evenement::Fichier { profil: cle, cote }
            }
            autre => return Err(format!("type d'événement inconnu : {autre}")),
        };
        let d = v
            .pilote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .traiter(e);
        let decisions = decisions_json(&d, v);
        let mut r = etat(v, racine);
        r["decisions"] = json!(decisions);
        Ok(r)
    })
}

/// Attend que la veille n'ait plus d'exécution en cours (au plus 120 s).
fn attendre_fin(pilote: &Mutex<Pilote>) -> Result<(), String> {
    let debut = Instant::now();
    loop {
        if pilote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .moteur()
            .en_cours()
            == 0
        {
            return Ok(());
        }
        if debut.elapsed() > ATTENTE_MAX {
            return Err("exécution de la veille non terminée après 120 s".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn avancer(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let minutes = a
        .get("minutes")
        .and_then(Value::as_u64)
        .filter(|m| *m <= MINUTES_MAX)
        .ok_or(format!("« minutes » : entier de 0 à {MINUTES_MAX}"))?;
    // Le verrou global est relâché pendant les attentes : on travaille sur
    // des copies des poignées partagées.
    let (pilote, h) = avec_veille_poignees(racine, cfg)?;
    let cible = h.maintenant() + Duration::minutes(minutes as i64);
    let mut lances = 0usize;
    for _ in 0..100_000 {
        attendre_fin(&pilote)?;
        let mut p = pilote.lock().unwrap_or_else(|e| e.into_inner());
        match p.moteur().prochaine_echeance() {
            Some(t) if t <= cible => {
                h.regler(t.max(h.maintenant()));
                let d = p.traiter(Evenement::Tic);
                lances += d
                    .iter()
                    .filter(|x| matches!(x, Decision::Lancer(_)))
                    .count();
            }
            _ => break,
        }
    }
    {
        let mut p = pilote.lock().unwrap_or_else(|e| e.into_inner());
        h.regler(cible.max(h.maintenant()));
        let d = p.traiter(Evenement::Tic);
        lances += d
            .iter()
            .filter(|x| matches!(x, Decision::Lancer(_)))
            .count();
    }
    attendre_fin(&pilote)?;
    avec_veille(racine, cfg, |v| {
        let mut r = etat(v, racine);
        r["lances"] = json!(lances);
        Ok(r)
    })
}

fn avec_veille_poignees(
    racine: &Path,
    cfg: &Config,
) -> Result<(Arc<Mutex<Pilote>>, Arc<HorlogeSimulee>), String> {
    let mut sortie = None;
    avec_veille(racine, cfg, |v| {
        let h = v
            .simulee
            .clone()
            .ok_or("syncrust_veille_avancer exige une horloge simulée")?;
        sortie = Some((v.pilote.clone(), h));
        Ok(Value::Null)
    })?;
    sortie.ok_or_else(|| "aucune veille démarrée".into())
}

fn arreter() -> Result<Value, String> {
    let Some(mut v) = verrou().take() else {
        return Ok(json!({"arretee": false}));
    };
    // Exécutions en cours annulées entre deux actions ; la boucle, encore
    // active, reçoit leurs fins (au plus 10 s d'attente).
    v.annulation.store(true, Ordering::SeqCst);
    v.fichiers.arreter();
    let debut = Instant::now();
    while debut.elapsed() < std::time::Duration::from_secs(10)
        && v.pilote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .moteur()
            .en_cours()
            > 0
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = v.envoi.send(Evenement::Arret);
    if let Some(f) = v.fil.take() {
        let _ = f.join();
    }
    let p = v.pilote.lock().unwrap_or_else(|e| e.into_inner());
    Ok(json!({"arretee": true, "executions": p.moteur().etat().executions.len()}))
}
