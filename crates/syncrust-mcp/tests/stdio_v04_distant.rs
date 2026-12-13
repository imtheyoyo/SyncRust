//! Lot F v0.4 : bout en bout par MCP avec `--serveurs-test`. Versions
//! automatisées de R-03 (FTP), R-15 (reprise FTP d'une exécution à l'autre),
//! R-21 (premier contact SFTP en simulation et en plan), R-23 (empreinte
//! imposée, premier_contact = refuser) et R-29 (reprise SFTP), plus les outils
//! `syncrust_hotes_lister`, `syncrust_hote_oublier`, le paramètre `repeter` de
//! `syncrust_ecrire_fichier` et les options `distant` de `syncrust_creer_profil`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const T0: i64 = 1_700_000_000;
const MIO: usize = 1024 * 1024;

struct Mcp {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
    racine: PathBuf,
    /// Toutes les réponses reçues (recherche de secrets).
    traces: String,
    d: Value,
}

impl Mcp {
    /// Serveur MCP avec `--serveurs-test`, serveurs démarrés sur des ports libres.
    fn demarrer(racine: &Path) -> Mcp {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .arg("--serveurs-test")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let entree = enfant.stdin.take().unwrap();
        let sortie = BufReader::new(enfant.stdout.take().unwrap());
        let mut m = Mcp {
            enfant,
            entree,
            sortie,
            id: 0,
            racine: racine.to_path_buf(),
            traces: String::new(),
            d: Value::Null,
        };
        m.d = m.ok(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres":true}),
        );
        m
    }

    fn appel(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call",
                       "params":{"name":nom,"arguments":args}});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        self.traces.push_str(&l);
        let r: Value = serde_json::from_str(&l).unwrap();
        let texte = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        if r["result"]["isError"] == json!(true) {
            Err(texte)
        } else {
            Ok(serde_json::from_str(&texte).unwrap_or(Value::String(texte)))
        }
    }

    fn ok(&mut self, nom: &str, args: Value) -> Value {
        self.appel(nom, args)
            .unwrap_or_else(|e| panic!("{nom} : {e}"))
    }

    fn port(&self, p: &str) -> u64 {
        self.d["ports"][p].as_u64().unwrap()
    }

    fn url(&self, schema: &str, chemin: &str) -> String {
        format!("{}{chemin}", self.d["urls"][schema].as_str().unwrap())
    }

    fn cle_hote(&self) -> String {
        format!("[127.0.0.1]:{}", self.port("sftp"))
    }

    fn ecrire(&mut self, chemin: &str, contenu: &str, mtime: i64) {
        self.ok(
            "syncrust_ecrire_fichier",
            json!({"chemin":chemin,"contenu":contenu,"mtime":mtime}),
        );
    }

    fn profil(&mut self, chemin: &str, g: &str, d: &str, mode: &str, options: Value) {
        self.ok(
            "syncrust_creer_profil",
            json!({"profil":chemin,"gauche":g,"droite":d,"mode":mode,"options":options}),
        );
    }

    /// Exécution réelle (ou simulation) : `Ok((code, réponse))`, `Err` si le
    /// moteur refuse de démarrer (connexion, authentification, clé d'hôte…).
    fn executer(&mut self, profil: &str, simulation: bool) -> Result<(i64, Value), String> {
        self.appel(
            "syncrust_executer",
            json!({"profil":profil,"simulation":simulation}),
        )
        .map(|v| (v["code_retour"].as_i64().unwrap(), v))
    }

    fn lister(&mut self, dossier: &str) -> Vec<Value> {
        self.ok("syncrust_lister", json!({"dossier":dossier}))
            .as_array()
            .unwrap()
            .clone()
    }

    /// Comme `lister`, fichiers de travail `*.syncrust.tmp` compris.
    fn lister_tout(&mut self, dossier: &str) -> Vec<Value> {
        self.ok(
            "syncrust_lister",
            json!({"dossier":dossier,"avec_temporaires":true}),
        )
        .as_array()
        .unwrap()
        .clone()
    }

    fn plan(&mut self, profil: &str) -> Value {
        self.ok("syncrust_plan", json!({"profil":profil}))
    }

    fn hotes(&mut self) -> Vec<Value> {
        self.ok("syncrust_hotes_lister", json!({}))["hotes"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// Mots de passe générés des serveurs de test (ne doivent jamais fuiter).
    fn secrets(&self) -> Vec<String> {
        std::fs::read_to_string(self.racine.join("serveurs_test/etat/comptes.txt"))
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(_, v)| v.to_string()))
            .collect()
    }

    fn verifier_sans_fuite(&self) {
        for s in self.secrets() {
            assert!(!self.traces.contains(&s), "secret dans une réponse MCP");
        }
    }

    fn config(&mut self, args: Value) {
        self.ok("syncrust_serveurs_test_configurer", args);
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

fn racine() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    (t, r)
}

fn taille(entrees: &[Value], chemin: &str) -> Option<u64> {
    entrees
        .iter()
        .find(|e| e["chemin"] == chemin)
        .and_then(|e| e["taille"].as_u64())
}

fn mtime(entrees: &[Value], chemin: &str) -> Option<i64> {
    entrees
        .iter()
        .find(|e| e["chemin"] == chemin)
        .and_then(|e| e["mtime"].as_i64())
}

fn chemins(entrees: &[Value]) -> Vec<String> {
    entrees
        .iter()
        .map(|e| e["chemin"].as_str().unwrap().to_string())
        .collect()
}

fn texte(v: &Value, cle: &str) -> String {
    v[cle].to_string()
}

fn actions(plan: &Value) -> usize {
    plan["actions"].as_array().unwrap().len()
}

// ---------- R-03 ----------

#[test]
fn r03_ftp_sauvegarde_dates_exactes_et_second_passage_vide() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    m.ecrire("r04/r03/g/a.txt", "alpha", T0);
    m.ecrire("r04/r03/g/sous/b.txt", "bravo", T0 + 100);
    let url = m.url("ftp", "r03");
    m.profil(
        "r04/r03/p.toml",
        "r04/r03/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-ftp"}}}),
    );
    let (code, v) = m.executer("r04/r03/p.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["rapport"]["copies"], 2, "{v}");
    assert_eq!(v["rapport"]["dossiers_crees"], 1, "{v}");
    let serveur = m.lister_tout("serveurs_test/ftp/r03");
    assert_eq!(mtime(&serveur, "a.txt"), Some(T0), "{serveur:?}");
    assert_eq!(mtime(&serveur, "sous/b.txt"), Some(T0 + 100), "{serveur:?}");
    assert!(
        !chemins(&serveur)
            .iter()
            .any(|c| c.ends_with(".syncrust.tmp")),
        "{serveur:?}"
    );
    assert_eq!(actions(&m.plan("r04/r03/p.toml")), 0);
    let journal = v["journal"].as_str().unwrap();
    assert!(journal.contains("FTP non chiffré"), "{journal}");
    assert!(journal.contains("Connexion ftp://127.0.0.1:"), "{journal}");
    m.verifier_sans_fuite();
}

// ---------- R-15 ----------

#[test]
fn r15_ftp_envoi_interrompu_repris_a_l_execution_suivante() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    let url = m.url("ftp", "r15");
    let reprise =
        json!({"distant":{"droite":{"identifiant":"test-ftp","pause_s":1,"reprise_seuil_mo":1}}});
    m.profil("r04/r15/p.toml", "r04/r15/g", &url, "sauvegarde", reprise);
    // 1. Premier envoi complet : ancien contenu, 5 Mio.
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"r04/r15/g/gros.bin","contenu":"abcdefghij","repeter":524_288,"mtime":T0}),
    );
    let (code, v) = m.executer("r04/r15/p.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    let avant = m.lister("serveurs_test/ftp/r15");
    assert_eq!(taille(&avant, "gros.bin"), Some(5 * MIO as u64));
    // 2. Nouveau contenu, serveur qui coupe chaque envoi après 3 000 000 octets,
    //    sans reconnexion permise : l'exécution échoue.
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"r04/r15/g/gros.bin","contenu":"ABCDEFGHIJ","repeter":524_288,"mtime":T0 + 9000}),
    );
    m.config(json!({"protocole":"ftp","couper_apres_octets":3_000_000}));
    let url = m.url("ftp", "r15");
    m.profil(
        "r04/r15/q.toml",
        "r04/r15/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-ftp","essais":0,"reprise_seuil_mo":1}}}),
    );
    // Connexion perdue sans reconnexion permise : abandon (code 3).
    let (code, v) = m.executer("r04/r15/q.toml", false).unwrap();
    assert_eq!(code, 3, "{v}");
    assert!(
        texte(&v["rapport"], "abandon").contains("connexion perdue"),
        "{v}"
    );
    let coupe = m.lister_tout("serveurs_test/ftp/r15");
    // Le fichier final garde l'ANCIEN contenu complet, jamais tronqué.
    assert_eq!(
        taille(&coupe, "gros.bin"),
        Some(5 * MIO as u64),
        "{coupe:?}"
    );
    assert_eq!(mtime(&coupe, "gros.bin"), Some(T0), "{coupe:?}");
    let tmp = taille(&coupe, "gros.bin.syncrust.tmp").expect("temporaire conservé");
    assert!((2_900_000..=3_100_000).contains(&tmp), "{tmp}");
    // Le listage ordinaire ne montre pas les fichiers de travail du moteur.
    assert!(!chemins(&m.lister("serveurs_test/ftp/r15"))
        .iter()
        .any(|c| c.ends_with(".syncrust.tmp")));
    // 3. Serveur rétabli : l'exécution suivante reprend là où elle s'était arrêtée.
    m.config(json!({}));
    let (code, v) = m.executer("r04/r15/q.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["rapport"]["reprises"], 1, "{v}");
    let repris = v["rapport"]["octets_repris"].as_u64().unwrap();
    assert!((2_900_000..=3_100_000).contains(&repris), "{v}");
    let fin = m.lister_tout("serveurs_test/ftp/r15");
    assert_eq!(taille(&fin, "gros.bin"), Some(5 * MIO as u64), "{fin:?}");
    assert_eq!(mtime(&fin, "gros.bin"), Some(T0 + 9000), "{fin:?}");
    assert!(taille(&fin, "gros.bin.syncrust.tmp").is_none(), "{fin:?}");
    // Le contenu est bien le nouveau, octet pour octet.
    let contenu = std::fs::read(r.join("serveurs_test/ftp/r15/gros.bin")).unwrap();
    assert_eq!(&contenu[..10], b"ABCDEFGHIJ");
    assert!(contenu.chunks(10).all(|c| c == b"ABCDEFGHIJ"));
    m.verifier_sans_fuite();
}

// ---------- R-21 ----------

#[test]
fn r21_premier_contact_sftp_en_simulation_et_en_plan_non_memorise() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    let url = m.url("sftp", "r21");
    m.ecrire("r04/r21/g/c.txt", "c", T0);
    m.profil(
        "r04/r21/p.toml",
        "r04/r21/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp"}}}),
    );
    assert!(m.hotes().is_empty());
    let empreinte = m.d["empreinte_cle_hote"].as_str().unwrap().to_string();
    // Simulation : acceptée, non mémorisée (information au journal), rien écrit.
    let (code, v) = m.executer("r04/r21/p.toml", true).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["rapport"]["copies"], 1, "{v}");
    assert_eq!(v["rapport"]["cles_hote_memorisees"], 0, "{v}");
    let journal = v["journal"].as_str().unwrap();
    assert!(
        journal.contains("non mémorisée (simulation)") && journal.contains(&empreinte),
        "{journal}"
    );
    // Plan : accepté sans rien écrire.
    let p = m.plan("r04/r21/p.toml");
    assert_eq!(actions(&p), 1, "{p}");
    assert!(m.hotes().is_empty());
    assert!(!r.join("data/hotes_connus").exists());
    assert!(m.lister("serveurs_test/sftp").is_empty());
    // Exécution réelle : mémorisée (code 1, un avertissement), puis plus rien.
    let (code, v) = m.executer("r04/r21/p.toml", false).unwrap();
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["rapport"]["cles_hote_memorisees"], 1, "{v}");
    let hotes = m.hotes();
    assert_eq!(hotes.len(), 1);
    assert_eq!(hotes[0]["hote"], m.cle_hote());
    assert_eq!(hotes[0]["empreinte"], empreinte);
    let (code, v) = m.executer("r04/r21/p.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        mtime(&m.lister("serveurs_test/sftp/r21"), "c.txt"),
        Some(T0)
    );
    m.verifier_sans_fuite();
}

// ---------- R-22 (clé changée) ----------

#[test]
fn r22_cle_d_hote_changee_refusee_puis_oubli() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    let url = m.url("sftp", "r22");
    m.ecrire("r04/r22/g/a.txt", "a", T0);
    m.profil(
        "r04/r22/p.toml",
        "r04/r22/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp"}}}),
    );
    m.executer("r04/r22/p.toml", false).unwrap();
    m.ok(
        "syncrust_serveurs_test_regenerer",
        json!({"objet":"cle_hote"}),
    );
    m.ecrire("r04/r22/g/d.txt", "d", T0);
    for simulation in [false, true] {
        let e = m.executer("r04/r22/p.toml", simulation).unwrap_err();
        assert!(e.contains("A CHANGÉ"), "{e}");
    }
    assert!(taille(&m.lister("serveurs_test/sftp/r22"), "d.txt").is_none());
    let o = m.ok("syncrust_hote_oublier", json!({"hote":m.cle_hote()}));
    assert_eq!(o["oublie"], true);
    let o = m.ok("syncrust_hote_oublier", json!({"hote":m.cle_hote()}));
    assert_eq!(o["oublie"], false);
    let (code, v) = m.executer("r04/r22/p.toml", false).unwrap();
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["rapport"]["cles_hote_memorisees"], 1, "{v}");
    assert!(taille(&m.lister("serveurs_test/sftp/r22"), "d.txt").is_some());
}

// ---------- R-23 ----------

#[test]
fn r23_empreinte_imposee_juste_fausse_et_premier_contact_refuser() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    let url = m.url("sftp", "r23");
    m.ecrire("r04/r23/g/a.txt", "a", T0);
    let juste = m.d["empreinte_cle_hote"].as_str().unwrap().to_string();
    m.profil(
        "r04/r23/p.toml",
        "r04/r23/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp","cle_hote":juste}}}),
    );
    // Empreinte juste : accepté sans avertissement, rien de mémorisé.
    let (code, v) = m.executer("r04/r23/p.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert!(m.hotes().is_empty());
    assert_eq!(
        mtime(&m.lister("serveurs_test/sftp/r23"), "a.txt"),
        Some(T0)
    );
    // Empreinte fausse : refus avant toute authentification.
    m.profil(
        "r04/r23/q.toml",
        "r04/r23/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp",
              "cle_hote":"SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}}}),
    );
    let e = m.executer("r04/r23/q.toml", false).unwrap_err();
    assert!(e.contains("empreinte imposée"), "{e}");
    // Hôte inconnu et premier_contact = refuser.
    m.profil(
        "r04/r23/r.toml",
        "r04/r23/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp","premier_contact":"refuser"}}}),
    );
    let e = m.executer("r04/r23/r.toml", false).unwrap_err();
    assert!(e.contains("hôte inconnu"), "{e}");
    assert!(m.hotes().is_empty());
    m.verifier_sans_fuite();
}

// ---------- R-29 ----------

#[test]
fn r29_sftp_coupure_dans_l_execution_et_d_une_execution_a_l_autre() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"r04/r29/g/gros.bin","contenu":"abcdefghij","repeter":524_288,"mtime":T0}),
    );
    // Envoi : coupure unique, reprise dans la même exécution.
    m.config(json!({"protocole":"sftp","couper_apres_octets":2_500_000,"une_fois":true}));
    let url = m.url("sftp", "r29");
    m.profil(
        "r04/r29/p.toml",
        "r04/r29/g",
        &url,
        "sauvegarde",
        json!({"distant":{"droite":{"identifiant":"test-sftp","pause_s":1}}}),
    );
    let (code, v) = m.executer("r04/r29/p.toml", false).unwrap();
    assert!(code <= 1, "{v}");
    assert_eq!(v["rapport"]["reprises"], 1, "{v}");
    assert_eq!(v["rapport"]["reconnexions"], 1, "{v}");
    let serveur = m.lister_tout("serveurs_test/sftp/r29");
    assert_eq!(
        taille(&serveur, "gros.bin"),
        Some(5 * MIO as u64),
        "{serveur:?}"
    );
    assert_eq!(mtime(&serveur, "gros.bin"), Some(T0), "{serveur:?}");
    assert!(taille(&serveur, "gros.bin.syncrust.tmp").is_none());
    // Téléchargement : coupé sans reconnexion permise, puis repris.
    m.config(json!({"protocole":"sftp","couper_apres_octets":1_000_000}));
    m.profil(
        "r04/r29/q.toml",
        &m.url("sftp", "r29"),
        "r04/r29/d",
        "sauvegarde",
        json!({"distant":{"gauche":{"identifiant":"test-sftp","essais":0,"reprise_seuil_mo":1}}}),
    );
    let e = m.executer("r04/r29/q.toml", false);
    let (code, v) = e.unwrap();
    assert_eq!(code, 2, "{v}");
    let local = m.lister_tout("r04/r29/d");
    assert!(taille(&local, "gros.bin").is_none(), "{local:?}");
    let tmp = taille(&local, "gros.bin.syncrust.tmp")
        .unwrap_or_else(|| panic!("temporaire local conservé : {local:?} {v}"));
    assert!((900_000..=1_100_000).contains(&tmp), "{tmp}");
    m.config(json!({}));
    let (code, v) = m.executer("r04/r29/q.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["rapport"]["reprises"], 1, "{v}");
    let repris = v["rapport"]["octets_repris"].as_u64().unwrap();
    assert!((900_000..=1_100_000).contains(&repris), "{v}");
    let fin = m.lister_tout("r04/r29/d");
    assert_eq!(taille(&fin, "gros.bin"), Some(5 * MIO as u64), "{fin:?}");
    assert_eq!(mtime(&fin, "gros.bin"), Some(T0), "{fin:?}");
    assert!(taille(&fin, "gros.bin.syncrust.tmp").is_none());
    m.verifier_sans_fuite();
}

// ---------- outils et paramètres du lot F ----------

#[test]
fn repeter_ecrit_n_fois_le_contenu_et_borne_a_64_mio() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"x/gros.bin","contenu":"0123456789","repeter":300_000}),
    );
    let l = m.lister("x");
    assert_eq!(taille(&l, "gros.bin"), Some(3_000_000));
    let octets = std::fs::read(r.join("x/gros.bin")).unwrap();
    assert!(octets.chunks(10).all(|c| c == b"0123456789"));
    // Cas limites : un seul, contenu vide, exactement 64 Mio.
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"x/un.txt","contenu":"ab","repeter":1}),
    );
    assert_eq!(std::fs::read(r.join("x/un.txt")).unwrap(), b"ab");
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"x/vide.txt","contenu":"","repeter":4_000_000_000_u64}),
    );
    assert_eq!(std::fs::metadata(r.join("x/vide.txt")).unwrap().len(), 0);
    m.ok(
        "syncrust_ecrire_fichier",
        json!({"chemin":"x/max.bin","contenu":"0123456789abcdef","repeter":4 * MIO}),
    );
    assert_eq!(
        std::fs::metadata(r.join("x/max.bin")).unwrap().len(),
        64 * MIO as u64
    );
    for (args, attendu) in [
        (
            json!({"chemin":"x/trop.bin","contenu":"ab","repeter":32 * MIO + 1}),
            "64 Mio",
        ),
        (
            json!({"chemin":"x/trop.bin","contenu":"ab","repeter":u64::MAX}),
            "64 Mio",
        ),
        (
            json!({"chemin":"x/trop.bin","contenu":"ab","repeter":0}),
            "supérieur ou égal à 1",
        ),
        (
            json!({"chemin":"x/trop.bin","contenu":"ab","repeter":-3}),
            "supérieur ou égal à 1",
        ),
        (
            json!({"chemin":"x/trop.bin","contenu":"ab","repeter":"deux"}),
            "supérieur ou égal à 1",
        ),
        (
            json!({"chemin":"../hors.bin","contenu":"ab","repeter":2}),
            "hors du dossier racine",
        ),
    ] {
        let mut a = args.clone();
        a["mtime"] = json!(T0);
        let e = m.appel("syncrust_ecrire_fichier", a).unwrap_err();
        assert!(e.contains(attendu), "{args} : {e}");
    }
    assert!(!r.join("x/trop.bin").exists());
}

#[test]
fn hotes_lister_et_oublier_sans_hote_connu_et_hote_invalide() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    assert!(m.hotes().is_empty());
    // Un hôte autre que le serveur SFTP de test démarré : refus clair (la
    // vérification des clés d'hôte ne se contourne pas par l'agent).
    let e = m
        .appel("syncrust_hote_oublier", json!({"hote":"[nas.local]:22"}))
        .unwrap_err();
    assert!(e.contains("serveur SFTP de test démarré"), "{e}");
    assert!(e.contains("syncrust hote oublier"), "{e}");
    let o = m.ok("syncrust_hote_oublier", json!({"hote":m.cle_hote()}));
    assert_eq!(o["oublie"], false);
    assert!(!r.join("data/hotes_connus").exists(), "rien d'écrit");
    let e = m.appel("syncrust_hote_oublier", json!({})).unwrap_err();
    assert!(e.contains("hote"), "{e}");
}

#[test]
fn options_distant_de_creer_profil_ecrites_et_validees() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    let url = m.url("ftpes", "p");
    let empreinte = m.d["empreinte_certificat"].as_str().unwrap().to_string();
    m.profil(
        "p.toml",
        "g",
        &url,
        "miroir",
        json!({"distant":{"droite":{"identifiant":"test-ftp","empreinte_certificat":empreinte,
               "mode_ftp":"actif","essais":0,"pause_s":1}}}),
    );
    let toml = std::fs::read_to_string(r.join("p.toml")).unwrap();
    assert!(toml.contains("[distant.droite]"), "{toml}");
    assert!(toml.contains("identifiant = \"test-ftp\""), "{toml}");
    assert!(toml.contains("mode_ftp = \"actif\""), "{toml}");
    assert!(
        toml.contains(&format!("empreinte_certificat = \"{empreinte}\"")),
        "{toml}"
    );
    // Clé privée SFTP : confinée à la racine, jamais ailleurs.
    let sftp = m.url("sftp", "p");
    let e = m
        .appel(
            "syncrust_creer_profil",
            json!({"profil":"q.toml","gauche":"g","droite":sftp,"mode":"sauvegarde",
                   "options":{"distant":{"droite":{"identifiant":"test-sftp","cle_privee":"../hors/cle"}}}}),
        )
        .unwrap_err();
    assert!(e.contains("cle_privee"), "{e}");
    // Option inconnue : signalée, pas perdue en silence.
    let v = m.ok(
        "syncrust_creer_profil",
        json!({"profil":"s.toml","gauche":"g","droite":m.url("sftp","p"),"mode":"sauvegarde",
               "options":{"distant":{"droite":{"identifiant":"test-sftp","cle_hote_imposee":"x"}}}}),
    );
    assert!(
        texte(&v, "avertissements").contains("cle_hote_imposee"),
        "{v}"
    );
    // Cohérence : une section distante sur un côté local est refusée.
    let e = m
        .appel(
            "syncrust_creer_profil",
            json!({"profil":"t.toml","gauche":"g","droite":"d","mode":"sauvegarde",
                   "options":{"distant":{"droite":{"identifiant":"test-ftp"}}}}),
        )
        .unwrap_err();
    assert!(e.contains("distant"), "{e}");
    assert!(!r.join("t.toml").exists());
}

// ---------- R-17 : `$SRV$` visible avec `avec_reserves` ----------

#[test]
fn r17_lister_montre_le_dossier_de_versions_avec_avec_reserves() {
    let (_t, r) = racine();
    let mut m = Mcp::demarrer(&r);
    m.ecrire("r04/r17/g/a.txt", "v1", T0);
    let url = m.url("sftp", "r17");
    m.profil(
        "r04/r17/p.toml",
        "r04/r17/g",
        &url,
        "miroir",
        json!({"versions":{"droite":true,"max_versions":2},
               "distant":{"droite":{"identifiant":"test-sftp"}}}),
    );
    // Premier passage : clé d'hôte mémorisée (code 1) ; les suivants créent des versions.
    m.executer("r04/r17/p.toml", false).unwrap();
    m.ecrire("r04/r17/g/a.txt", "v2", T0 + 1000);
    let (code, v) = m.executer("r04/r17/p.toml", false).unwrap();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["rapport"]["versions_creees"], 1, "{v}");
    let serveur = "serveurs_test/sftp/r17";
    // Par défaut et avec `avec_temporaires` : `$SRV$` reste masqué.
    assert_eq!(chemins(&m.lister(serveur)), vec!["a.txt"]);
    assert_eq!(chemins(&m.lister_tout(serveur)), vec!["a.txt"]);
    // Diagnostic : `$SRV$` listé et marqué `reserve`.
    let tout = m
        .ok(
            "syncrust_lister",
            json!({"dossier":serveur,"avec_reserves":true}),
        )
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(chemins(&tout), vec!["$SRV$", "a.txt"], "{tout:?}");
    let srv = tout.iter().find(|e| e["chemin"] == "$SRV$").unwrap();
    assert_eq!(
        (&srv["dossier"], &srv["reserve"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(m.lister(&format!("{serveur}/$SRV$")).len(), 1);
}
