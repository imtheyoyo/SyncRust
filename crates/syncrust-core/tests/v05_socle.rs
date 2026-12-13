//! Lot 0 v0.5 : journal JSONL dans le moteur, verrou d'exécution unique,
//! historique des exécutions, accroche des notifications, échéance et
//! annulation (contrôle avant le scan).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use syncrust_core::historique;
use syncrust_core::journal::lire_texte;
use syncrust_core::{
    calculer_plan, code_retour, lancer_avec_options, Declenchement, FinExecution, Mode,
    Notificateur, NotificateurMemoire, OptionsJournal, OptionsLancement, Profil,
    ResultatNotification,
};
use tempfile::TempDir;

struct Banc {
    tmp: TempDir,
    g: PathBuf,
    d: PathBuf,
    journaux: PathBuf,
    donnees: PathBuf,
}

fn banc() -> Banc {
    let tmp = tempfile::tempdir().unwrap();
    let g = tmp.path().join("gauche");
    let d = tmp.path().join("droite");
    fs::create_dir_all(&g).unwrap();
    fs::create_dir_all(&d).unwrap();
    fs::write(g.join("a.txt"), "a").unwrap();
    Banc {
        journaux: tmp.path().join("journaux"),
        donnees: tmp.path().join("data"),
        g,
        d,
        tmp,
    }
}

impl Banc {
    fn profil(&self, nom: &str) -> Profil {
        let mut p = Profil::nouveau(nom, &self.g, &self.d, Mode::Sauvegarde);
        p.dossier_etat = Some(self.tmp.path().join(format!("etat_{nom}")));
        p
    }
    fn options(&self) -> OptionsLancement {
        OptionsLancement {
            dossier_donnees: Some(self.donnees.clone()),
            ..OptionsLancement::default()
        }
    }
}

/// Notificateur qui signale son entrée puis attend un feu vert : tient
/// l'exécution (et donc le verrou) le temps voulu.
struct Bloquant {
    entree: Mutex<mpsc::Sender<()>>,
    feu: Mutex<mpsc::Receiver<()>>,
}

impl Notificateur for Bloquant {
    fn notifier(&self, _fin: &FinExecution<'_>) -> Vec<ResultatNotification> {
        let _ = self.entree.lock().unwrap().send(());
        let _ = self
            .feu
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30));
        Vec::new()
    }
}

fn bloquant() -> (Arc<Bloquant>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (te, re) = mpsc::channel();
    let (tf, rf) = mpsc::channel();
    (
        Arc::new(Bloquant {
            entree: Mutex::new(te),
            feu: Mutex::new(rf),
        }),
        re,
        tf,
    )
}

#[test]
fn journal_jsonl_et_rendu_texte_identique() {
    let b = banc();
    let mut p = b.profil("essai");
    p.journal = OptionsJournal {
        texte: true,
        ..OptionsJournal::default()
    };
    let r = lancer_avec_options(&p, false, &b.journaux, &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0);
    let jsonl = r.journal.clone().unwrap();
    assert_eq!(jsonl.extension().unwrap(), "jsonl");
    let log = r.journal_texte.clone().unwrap();
    assert_eq!(log.file_stem(), jsonl.file_stem());
    // Le .log (format v0.4) est exactement le rendu texte du JSONL.
    let texte = fs::read_to_string(&log).unwrap();
    assert_eq!(lire_texte(&jsonl).unwrap(), texte);
    let lignes: Vec<&str> = texte.lines().collect();
    assert!(lignes[0].ends_with("] Début"), "{texte}");
    assert!(lignes.last().unwrap().ends_with("] Fin"), "{texte}");
    for l in &lignes {
        assert!(
            l.len() > 22 && l.as_bytes()[0] == b'[' && &l[20..22] == "] ",
            "{l}"
        );
    }
    // JSONL : `v = 1` partout, en-tête, fin avec le rapport.
    let evenements: Vec<serde_json::Value> = fs::read_to_string(&jsonl)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(evenements.iter().all(|e| e["v"] == 1));
    let debut = &evenements[0];
    assert_eq!(debut["type"], "debut");
    assert_eq!(debut["profil"], "essai");
    assert_eq!(debut["mode"], "sauvegarde");
    assert_eq!(debut["simulation"], false);
    assert_eq!(debut["declencheur"]["type"], "manuel");
    assert_eq!(debut["version"], env!("CARGO_PKG_VERSION"));
    let fin = evenements.last().unwrap();
    assert_eq!(fin["type"], "fin");
    assert_eq!(fin["resultat"], "reussite");
    assert_eq!(fin["code"], 0);
    assert_eq!(fin["rapport"]["copies"], 1);
    assert_eq!(r.declencheur, Declenchement::Manuel);
    // HTML : produit par défaut.
    assert!(r.journal_html.is_some_and(|h| h.exists()));
}

#[test]
fn echec_avant_le_scan_ecrit_un_journal_avec_fin() {
    let b = banc();
    let mut p = b.profil("essai");
    p.gauche = b.tmp.path().join("absent");
    assert!(lancer_avec_options(&p, true, &b.journaux, &b.options()).is_err());
    let f = fs::read_dir(&b.journaux)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .unwrap();
    let t = lire_texte(&f).unwrap();
    assert!(
        t.contains("ERREUR : ") && t.trim_end().ends_with("Fin (échec)"),
        "{t}"
    );
    let jsonl = fs::read_to_string(&f).unwrap();
    assert!(
        jsonl.contains(r#""type":"fin","#) && jsonl.contains(r#""code":2"#),
        "{jsonl}"
    );
}

#[test]
fn deux_executions_simultanees_du_meme_profil_une_abandonnee() {
    let b = banc();
    let p = b.profil("essai");
    let (n, entree, feu) = bloquant();
    let o1 = OptionsLancement {
        notificateur: Some(n),
        ..b.options()
    };
    let (p1, j1) = (p.clone(), b.journaux.clone());
    let premier = std::thread::spawn(move || lancer_avec_options(&p1, false, &j1, &o1).unwrap());
    // Le premier tient le verrou (il est dans son notificateur).
    entree.recv_timeout(Duration::from_secs(30)).unwrap();
    fs::write(b.g.join("b.txt"), "b").unwrap();
    let notif = Arc::new(NotificateurMemoire::default());
    let o2 = OptionsLancement {
        notificateur: Some(notif.clone()),
        ..b.options()
    };
    let second = lancer_avec_options(&p, false, &b.journaux, &o2).unwrap();
    assert_eq!(code_retour(&second), 3);
    assert_eq!(
        second.abandon.as_deref(),
        Some("une exécution de ce profil est déjà en cours")
    );
    assert_eq!(second.copies, 0);
    assert!(!b.d.join("b.txt").exists(), "aucune action du second");
    assert!(notif.appels().is_empty(), "aucune notification du second");
    let t = lire_texte(second.journal.as_ref().unwrap()).unwrap();
    assert!(
        t.contains("ERREUR : une exécution de ce profil est déjà en cours"),
        "{t}"
    );
    feu.send(()).unwrap();
    let r1 = premier.join().unwrap();
    assert_eq!(code_retour(&r1), 0);
    // Libéré : une nouvelle exécution passe.
    let r3 = lancer_avec_options(&p, false, &b.journaux, &b.options()).unwrap();
    assert_eq!(code_retour(&r3), 0);
    assert!(b.d.join("b.txt").exists());
}

#[test]
fn profils_differents_en_parallele() {
    let b = banc();
    let (n, entree, feu) = bloquant();
    let o1 = OptionsLancement {
        notificateur: Some(n),
        ..b.options()
    };
    let (p1, j1) = (b.profil("un"), b.journaux.clone());
    let premier = std::thread::spawn(move || lancer_avec_options(&p1, true, &j1, &o1).unwrap());
    entree.recv_timeout(Duration::from_secs(30)).unwrap();
    let r = lancer_avec_options(&b.profil("deux"), true, &b.journaux, &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0);
    feu.send(()).unwrap();
    assert_eq!(code_retour(&premier.join().unwrap()), 0);
}

struct Paniquant;
impl Notificateur for Paniquant {
    fn notifier(&self, _fin: &FinExecution<'_>) -> Vec<ResultatNotification> {
        panic!("panique de test");
    }
}

#[test]
fn verrou_relache_apres_une_panique() {
    let b = banc();
    let p = b.profil("essai");
    let o = OptionsLancement {
        notificateur: Some(Arc::new(Paniquant)),
        ..b.options()
    };
    let (p1, j1) = (p.clone(), b.journaux.clone());
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        lancer_avec_options(&p1, true, &j1, &o)
    }));
    assert!(res.is_err());
    let r = lancer_avec_options(&p, true, &b.journaux, &b.options()).unwrap();
    assert_eq!(code_retour(&r), 0, "{:?}", r.abandon);
}

#[test]
fn notificateur_appele_une_fois_apres_la_fin_code_inchange() {
    let b = banc();
    let mut p = b.profil("essai");
    p.journal.texte = true;
    let notif = Arc::new(NotificateurMemoire::nouveau(vec![
        ResultatNotification {
            canal: "webhook".into(),
            reussi: false,
            message: "statut 500".into(),
        },
        ResultatNotification {
            canal: "email".into(),
            reussi: true,
            message: "envoyé à 1 destinataire".into(),
        },
    ]));
    let o = OptionsLancement {
        notificateur: Some(notif.clone()),
        declencheur: Declenchement::Planificateur,
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux, &o).unwrap();
    assert_eq!(
        code_retour(&r),
        0,
        "code inchangé malgré l'échec d'un canal"
    );
    let appels = notif.appels();
    assert_eq!(appels.len(), 1);
    assert!(appels[0].fin_ecrite, "notificateur appelé après `fin`");
    assert_eq!(appels[0].declencheur, Declenchement::Planificateur);
    assert_eq!(appels[0].code, 0);
    let jsonl = fs::read_to_string(r.journal.as_ref().unwrap()).unwrap();
    let types: Vec<String> = jsonl
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["type"].to_string())
        .collect();
    let n = types.len();
    assert_eq!(
        &types[n - 3..],
        ["\"fin\"", "\"notification\"", "\"notification\""]
    );
    assert!(
        jsonl.contains(r#""canal":"webhook","reussi":false"#),
        "{jsonl}"
    );
    assert!(jsonl.contains(r#""declencheur":{"type":"planificateur"}"#));
    // Le rendu texte, refait après les notifications, les contient.
    let log = fs::read_to_string(r.journal_texte.as_ref().unwrap()).unwrap();
    assert!(
        log.contains("AVERTISSEMENT : Notification (webhook) échouée : statut 500"),
        "{log}"
    );
    assert_eq!(r.declencheur, Declenchement::Planificateur);
}

#[test]
fn historique_reel_et_simulation_rien_pour_le_plan() {
    let b = banc();
    let mut p = b.profil("essai");
    p.id = Some("hist-1".into());
    let o = OptionsLancement {
        declencheur: Declenchement::Periodique,
        ..b.options()
    };
    calculer_plan(&p, &o).unwrap();
    assert!(historique::lire(&b.donnees, "hist-1").unwrap().is_empty());
    lancer_avec_options(&p, true, &b.journaux, &o).unwrap();
    lancer_avec_options(&p, false, &b.journaux, &o).unwrap();
    let h = historique::lire(&b.donnees, "hist-1").unwrap();
    assert_eq!(h.len(), 2);
    assert!(h[0].simulation && !h[1].simulation);
    assert!(h.iter().all(|e| e.code == Some(0) && e.fin.is_some()));
    assert!(h.iter().all(|e| e.declencheur == Declenchement::Periodique));
    // Sans id : aucun historique.
    let sans_id = b.profil("autre");
    lancer_avec_options(&sans_id, true, &b.journaux, &b.options()).unwrap();
    let dossier = b.donnees.join("planif").join("historique");
    assert_eq!(fs::read_dir(dossier).unwrap().count(), 1);
}

#[test]
fn echeance_depassee_et_annulation_abandon_avant_le_scan() {
    let b = banc();
    let p = b.profil("essai");
    let o = OptionsLancement {
        echeance: Some(Instant::now()),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux, &o).unwrap();
    assert_eq!(code_retour(&r), 3);
    assert_eq!(r.abandon.as_deref(), Some("durée maximale dépassée"));
    assert!(!b.d.join("a.txt").exists());
    let o = OptionsLancement {
        annulation: Some(Arc::new(AtomicBool::new(true))),
        ..b.options()
    };
    let r = lancer_avec_options(&p, false, &b.journaux, &o).unwrap();
    assert_eq!(r.abandon.as_deref(), Some("exécution annulée"));
    assert!(!b.d.join("a.txt").exists());
    // Échéance lointaine : exécution normale.
    let o = OptionsLancement {
        echeance: Some(Instant::now() + Duration::from_secs(3600)),
        ..b.options()
    };
    assert_eq!(
        code_retour(&lancer_avec_options(&p, false, &b.journaux, &o).unwrap()),
        0
    );
}

#[test]
fn dossier_de_journal_du_profil() {
    let b = banc();
    let mut p = b.profil("essai");
    p.journal.dossier = b.tmp.path().join("ailleurs").to_string_lossy().into_owned();
    let r = lancer_avec_options(&p, true, &b.journaux, &b.options()).unwrap();
    assert!(r
        .journal
        .unwrap()
        .starts_with(b.tmp.path().join("ailleurs")));
    // Sous confinement, un dossier hors de la racine est ignoré (avertissement).
    let o = OptionsLancement {
        confinement: Some(b.g.clone()),
        ..b.options()
    };
    let r = lancer_avec_options(&p, true, &b.journaux, &o).unwrap();
    let j = r.journal.unwrap();
    assert!(j.starts_with(&b.journaux));
    assert!(lire_texte(&j).unwrap().contains("journal.dossier ignoré"));
}
