//! Lot E v0.4 : outils MCP des serveurs de test (FTP, FTPS, SFTP sur 127.0.0.1).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;
use syncrust_core::{Coffre, Protection};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
    /// Toutes les réponses reçues (recherche de secrets).
    journal: String,
}

impl Serveur {
    fn lancer(racine: &std::path::Path, options: &[&str]) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let entree = enfant.stdin.take().unwrap();
        let sortie = BufReader::new(enfant.stdout.take().unwrap());
        Serveur {
            enfant,
            entree,
            sortie,
            id: 0,
            journal: String::new(),
        }
    }

    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call",
                       "params":{"name":nom,"arguments":args}});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        self.journal.push_str(&l);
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

    fn profil(&mut self, gauche: &str, droite: &str) -> Result<Value, String> {
        self.outil(
            "syncrust_creer_profil",
            json!({"profil":"p.toml","gauche":gauche,"droite":droite,"mode":"sauvegarde"}),
        )
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

const OUTILS: [&str; 5] = [
    "syncrust_serveurs_test_demarrer",
    "syncrust_serveurs_test_etat",
    "syncrust_serveurs_test_arreter",
    "syncrust_serveurs_test_configurer",
    "syncrust_serveurs_test_regenerer",
];

fn racine() -> (tempfile::TempDir, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    (t, r)
}

/// Lit les mots de passe générés (fichier d'état des serveurs de test).
fn secrets_generes(racine: &std::path::Path) -> Vec<String> {
    let texte = std::fs::read_to_string(racine.join("serveurs_test/etat/comptes.txt")).unwrap();
    texte
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(_, v)| v.to_string())
        .collect()
}

fn reponse_ftp(flux: &mut BufReader<TcpStream>) -> u16 {
    loop {
        let mut l = String::new();
        flux.read_line(&mut l).unwrap();
        if l.len() >= 4 && l.as_bytes()[3] == b' ' {
            return l[..3].parse().unwrap();
        }
    }
}

#[test]
fn outils_listes_et_refuses_sans_l_option() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &[]);
    let l = {
        writeln!(
            s.entree,
            "{}",
            json!({"jsonrpc":"2.0","id":99,"method":"tools/list"})
        )
        .unwrap();
        let mut ligne = String::new();
        s.sortie.read_line(&mut ligne).unwrap();
        serde_json::from_str::<Value>(&ligne).unwrap()
    };
    let noms: Vec<&str> = l["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for o in OUTILS {
        assert!(noms.contains(&o), "{o} absent de tools/list");
        let e = s
            .outil(
                o,
                if o.ends_with("regenerer") {
                    json!({"objet":"cle_hote"})
                } else {
                    json!({})
                },
            )
            .unwrap_err();
        assert!(e.contains("--serveurs-test"), "{o} : {e}");
    }
    assert!(!r.join("serveurs_test").exists());
}

#[test]
fn demarrer_comptes_au_coffre_sans_mot_de_passe_et_connexion_reelle() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    assert_eq!(
        s.outil("syncrust_serveurs_test_etat", json!({})).unwrap()["actifs"],
        false
    );
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres": true}),
        )
        .unwrap();
    assert_eq!(d["actifs"], true);
    for p in ["ftp", "ftps_implicite", "sftp"] {
        assert!(d["ports"][p].as_u64().unwrap() > 0, "{d}");
    }
    assert!(d["empreinte_cle_hote"]
        .as_str()
        .unwrap()
        .starts_with("SHA256:"));
    assert_eq!(d["empreinte_certificat"].as_str().unwrap().len(), 64);
    assert_eq!(d["racines"]["ftp"], "serveurs_test/ftp");
    assert_eq!(d["racines"]["sftp"], "serveurs_test/sftp");
    let comptes = d["comptes"].as_array().unwrap();
    assert_eq!(comptes.len(), 3);
    assert_eq!(comptes[0]["secret"], "test-ftp");
    assert_eq!(comptes[1]["secret"], "test-sftp");
    assert_eq!(comptes[1]["secret_phrase"], "test-sftp-phrase");
    assert_eq!(
        comptes[1]["cle_privee"],
        "serveurs_test/cles/client_ed25519"
    );
    assert_eq!(comptes[2]["secret"], "test-sftp-nue");
    // Les clés existent sous la racine.
    assert!(r.join("serveurs_test/cles/client_ed25519").is_file());
    assert!(r.join("serveurs_test/cles/client_ecdsa").is_file());

    // Comptes inscrits au coffre (vérifié par l'outil de listage).
    let l = s.outil("syncrust_secret_lister", json!({})).unwrap();
    let noms: Vec<String> = l["noms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().to_string())
        .collect();
    for n in ["test-ftp", "test-sftp", "test-sftp-phrase", "test-sftp-nue"] {
        assert!(noms.contains(&n.to_string()), "{n} : {noms:?}");
    }

    // Aucune réponse ne contient un mot de passe ni une phrase.
    let secrets = secrets_generes(&r);
    assert!(secrets.len() >= 4 && secrets.iter().all(|v| v.len() >= 16));
    let e = s.outil("syncrust_serveurs_test_etat", json!({})).unwrap();
    assert_eq!(e["secrets_deposes"], true);
    for v in &secrets {
        assert!(!s.journal.contains(v.as_str()), "secret dans une réponse");
    }
    // Le coffre contient bien ces valeurs.
    let coffre = Coffre::ouvrir(&r.join("data/secrets"), Protection::FichierCle).unwrap();
    let ftp = coffre.lire("test-ftp").unwrap();
    assert_eq!(ftp.utilisateur(), "ftptest");
    assert!(secrets.contains(&ftp.mot_de_passe().to_string()));
    let phrase = coffre.lire("test-sftp-phrase").unwrap();
    assert!(secrets.contains(&phrase.mot_de_passe().to_string()));

    // Connexion FTP réelle avec le secret du coffre.
    let port = d["ports"]["ftp"].as_u64().unwrap() as u16;
    let flux = TcpStream::connect(("127.0.0.1", port)).unwrap();
    flux.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut ecr = flux.try_clone().unwrap();
    let mut lec = BufReader::new(flux);
    assert_eq!(reponse_ftp(&mut lec), 220);
    write!(ecr, "USER {}\r\n", ftp.utilisateur()).unwrap();
    assert_eq!(reponse_ftp(&mut lec), 331);
    write!(ecr, "PASS {}\r\n", ftp.mot_de_passe()).unwrap();
    assert_eq!(reponse_ftp(&mut lec), 230);
    // Le contenu servi est visible par syncrust_lister (racine relative).
    write!(ecr, "MKD vu\r\n").unwrap();
    assert_eq!(reponse_ftp(&mut lec), 257);
    let l = s
        .outil("syncrust_lister", json!({"dossier":"serveurs_test/ftp"}))
        .unwrap();
    assert!(l.to_string().contains("vu"), "{l}");
    // Une bannière SSH répond sur le port SFTP.
    let port = d["ports"]["sftp"].as_u64().unwrap() as u16;
    let mut ssh = TcpStream::connect(("127.0.0.1", port)).unwrap();
    ssh.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut banniere = [0u8; 4];
    ssh.read_exact(&mut banniere).unwrap();
    assert_eq!(&banniere, b"SSH-");
}

#[test]
fn demarrer_est_idempotent_option_de_depot_et_prefixe() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let a = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"deposer_secrets":false}),
        )
        .unwrap();
    assert_eq!(a["secrets_deposes"], false);
    assert!(a["comptes"][0].get("secret").is_none());
    assert!(!r.join("data/secrets").exists(), "rien déposé");
    let b = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"prefixe_secrets":"recette"}),
        )
        .unwrap();
    assert_eq!(a["ports"], b["ports"]);
    assert_eq!(a["empreinte_cle_hote"], b["empreinte_cle_hote"]);
    assert_eq!(b["comptes"][0]["secret"], "recette-ftp");
    let l = s.outil("syncrust_secret_lister", json!({})).unwrap();
    assert!(l["noms"].to_string().contains("recette-sftp-phrase"));
    for mauvais in [
        json!({"prefixe_secrets":""}),
        json!({"prefixe_secrets":"a b"}),
        json!({"deposer_secrets":"oui"}),
    ] {
        assert!(s.outil("syncrust_serveurs_test_demarrer", mauvais).is_err());
    }
}

#[test]
fn empreintes_stables_entre_deux_processus_et_regeneration() {
    let (_t, r) = racine();
    let (cle, cert) = {
        let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
        let d = s
            .outil(
                "syncrust_serveurs_test_demarrer",
                json!({"ports_libres": true}),
            )
            .unwrap();
        (
            d["empreinte_cle_hote"].as_str().unwrap().to_string(),
            d["empreinte_certificat"].as_str().unwrap().to_string(),
        )
    };
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres": true}),
        )
        .unwrap();
    assert_eq!(d["empreinte_cle_hote"], cle.as_str());
    assert_eq!(d["empreinte_certificat"], cert.as_str());
    let g = s
        .outil(
            "syncrust_serveurs_test_regenerer",
            json!({"objet":"cle_hote"}),
        )
        .unwrap();
    assert_ne!(g["empreinte_cle_hote"], cle.as_str());
    assert_eq!(g["empreinte_certificat"], cert.as_str());
    let g2 = s
        .outil(
            "syncrust_serveurs_test_regenerer",
            json!({"objet":"certificat"}),
        )
        .unwrap();
    assert_ne!(g2["empreinte_certificat"], cert.as_str());
    assert_eq!(g2["empreinte_cle_hote"], g["empreinte_cle_hote"]);
    let e = s.outil("syncrust_serveurs_test_etat", json!({})).unwrap();
    assert_eq!(e["empreinte_certificat"], g2["empreinte_certificat"]);
    assert!(s
        .outil("syncrust_serveurs_test_regenerer", json!({"objet":"autre"}))
        .is_err());
    assert!(s
        .outil("syncrust_serveurs_test_regenerer", json!({}))
        .is_err());
}

#[test]
fn urls_des_serveurs_autorisees_seulement_pendant_leur_vie() {
    let (_t, r) = racine();
    std::fs::create_dir_all(r.join("g")).unwrap();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    // Avant le démarrage : refusée.
    assert!(s
        .profil("g", "ftp://127.0.0.1:52121/x")
        .unwrap_err()
        .contains("non autorisée"));
    let d = s
        .outil(
            "syncrust_serveurs_test_demarrer",
            json!({"ports_libres": true}),
        )
        .unwrap();
    let p = d["ports"].clone();
    let (ftp, imp, sftp) = (
        p["ftp"].as_u64().unwrap(),
        p["ftps_implicite"].as_u64().unwrap(),
        p["sftp"].as_u64().unwrap(),
    );
    for url in [
        format!("ftp://127.0.0.1:{ftp}/r04"),
        format!("ftpes://localhost:{ftp}/r04"),
        format!("ftps://127.0.0.1:{imp}/r04/x"),
        format!("sftp://127.0.0.1:{sftp}/"),
    ] {
        // `ecrire_fichier` : le profil complet (identifiant exigé en SFTP).
        let toml = format!(
            "nom = \"p\"\ngauche = \"g\"\ndroite = \"{url}\"\nmode = \"sauvegarde\"\n\n[distant.droite]\nidentifiant = \"test-ftp\"\n"
        );
        let r = s.outil(
            "syncrust_ecrire_fichier",
            json!({"chemin":"ok.toml","contenu":toml}),
        );
        assert!(r.is_ok(), "{url} : {r:?}");
    }
    // Un autre port local, ou un protocole sur le mauvais port : refusés.
    for url in [
        "sftp://127.0.0.1:22/home".to_string(),
        format!("sftp://127.0.0.1:{ftp}/x"),
        format!("ftps://127.0.0.1:{ftp}/x"),
        format!("ftp://127.0.0.1:{}/x", sftp),
        format!("ftp://nas.local:{ftp}/x"),
    ] {
        assert!(
            s.profil("g", &url).unwrap_err().contains("non autorisée"),
            "{url}"
        );
    }
    let a = s
        .outil("syncrust_serveurs_test_arreter", json!({}))
        .unwrap();
    assert_eq!(a["etait_actif"], true);
    assert!(s
        .profil("g", &format!("ftp://127.0.0.1:{ftp}/r04"))
        .is_err());
    // Port réellement fermé.
    let c = TcpStream::connect(("127.0.0.1", ftp as u16));
    assert!(
        c.is_err(),
        "le port FTP {ftp} accepte encore une connexion après l'arrêt (écoute non fermée, ou port repris par un autre test)"
    );
    assert_eq!(
        s.outil("syncrust_serveurs_test_arreter", json!({}))
            .unwrap()["etait_actif"],
        false
    );
    assert_eq!(
        s.outil("syncrust_serveurs_test_etat", json!({})).unwrap()["actifs"],
        false
    );
}

#[test]
fn configurer_pannes_etat_et_remise_a_zero() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    assert!(s
        .outil("syncrust_serveurs_test_configurer", json!({}))
        .unwrap_err()
        .contains("non démarrés"));
    s.outil(
        "syncrust_serveurs_test_demarrer",
        json!({"ports_libres": true}),
    )
    .unwrap();
    let c = s
        .outil(
            "syncrust_serveurs_test_configurer",
            json!({"protocole":"ftp","couper_apres_octets":1000,"une_fois":true,"sans_mfmt":true,"decalage_dates_s":-3600,"latence_ms":5}),
        )
        .unwrap();
    assert_eq!(c["pannes"]["ftp"]["couper_apres_octets"], 1000);
    assert_eq!(c["pannes"]["ftp"]["sans_mfmt"], true);
    assert_eq!(c["pannes"]["ftp"]["decalage_dates_s"], -3600);
    assert_eq!(c["pannes"]["sftp"]["couper_apres_octets"], Value::Null);
    // « sftp » ne touche pas au FTP.
    let c = s
        .outil(
            "syncrust_serveurs_test_configurer",
            json!({"protocole":"sftp","sans_setstat":true}),
        )
        .unwrap();
    assert_eq!(c["pannes"]["sftp"]["sans_setstat"], true);
    assert_eq!(c["pannes"]["ftp"]["sans_mfmt"], true);
    // La panne est réellement appliquée : FEAT sans MFMT.
    let port = c["ports"]["ftp"].as_u64().unwrap() as u16;
    let flux = TcpStream::connect(("127.0.0.1", port)).unwrap();
    flux.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut ecr = flux.try_clone().unwrap();
    let mut lec = BufReader::new(flux);
    assert_eq!(reponse_ftp(&mut lec), 220);
    write!(ecr, "FEAT\r\n").unwrap();
    let mut feat = String::new();
    loop {
        let mut l = String::new();
        lec.read_line(&mut l).unwrap();
        feat.push_str(&l);
        if l.starts_with("211 ") {
            break;
        }
    }
    assert!(!feat.contains("MFMT"), "{feat}");
    // Remise à zéro.
    let c = s
        .outil("syncrust_serveurs_test_configurer", json!({}))
        .unwrap();
    assert_eq!(c["pannes"]["ftp"]["sans_mfmt"], false);
    assert_eq!(c["pannes"]["sftp"]["sans_setstat"], false);
    assert_eq!(c["pannes"]["ftp"]["couper_apres_octets"], Value::Null);
    // Paramètres invalides.
    for mauvais in [
        json!({"protocole":"ssh"}),
        json!({"sans_mfmt":"oui"}),
        json!({"couper_apres_octets":-1}),
        json!({"latence_ms":999999}),
        json!({"inconnue":true}),
    ] {
        assert!(
            s.outil("syncrust_serveurs_test_configurer", mauvais.clone())
                .is_err(),
            "{mauvais}"
        );
    }
}

#[test]
fn le_profil_ne_peut_pas_recouvrir_la_racine_d_un_serveur() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r, &["--serveurs-test"]);
    s.outil(
        "syncrust_serveurs_test_demarrer",
        json!({"ports_libres": true}),
    )
    .unwrap();
    std::fs::create_dir_all(r.join("g")).unwrap();
    let e = s.profil("g", "serveurs_test/ftp/x").unwrap_err();
    assert!(e.contains("serveurs_test"), "{e}");
}
