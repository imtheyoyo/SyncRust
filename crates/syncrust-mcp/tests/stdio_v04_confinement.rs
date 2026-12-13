//! Lot 0 v0.4 : confinement MCP des URL distantes (`--hote-distant`, serveurs de test).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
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
        }
    }

    /// Appelle un outil ; renvoie `Ok(contenu JSON)` ou `Err(message d'erreur)`.
    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call",
                       "params":{"name":nom,"arguments":args}});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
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

    fn profil(
        &mut self,
        chemin: &str,
        gauche: &str,
        droite: &str,
        options: Value,
    ) -> Result<Value, String> {
        self.outil(
            "syncrust_creer_profil",
            json!({"profil":chemin,"gauche":gauche,"droite":droite,"mode":"sauvegarde","options":options}),
        )
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

const REFUSEES: &[(&str, &str)] = &[
    ("sftp://nas.local/srv/x", "non autorisée"),
    ("ftp://127.0.0.1:22/x", "non autorisée"),
    ("sftp://127.0.0.1:22/home", "non autorisée"),
    (
        "sftp://utilisateur:MotDePasseSecret@nas.local/srv/recette",
        "identifiants interdits",
    ),
    (
        "http://nas.local/srv/recette",
        "protocole non pris en charge",
    ),
    ("sftp://nas.local/srv/recette/../x", "« .. »"),
];

#[test]
fn url_non_autorisees_refusees_par_creer_profil_et_executer() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    std::fs::create_dir_all(racine.join("g")).unwrap();
    let mut s = Serveur::lancer(
        &racine,
        &["--hote-distant", "sftp://nas.local:22/srv/recette"],
    );
    for (url, attendu) in REFUSEES {
        let e = s.profil("p.toml", "g", url, json!({})).unwrap_err();
        assert!(e.contains(attendu), "{url} : {e}");
        assert!(
            !e.contains("MotDePasse") && !e.contains("utilisateur"),
            "{e}"
        );
        // Redéfinie par les options.
        let e = s
            .profil("p.toml", "g", "d", json!({"droite": url}))
            .unwrap_err();
        assert!(e.contains(attendu), "{url} (options) : {e}");
        // Écrite directement : refusée à l'écriture…
        let toml =
            format!("nom = \"p\"\ngauche = \"g\"\ndroite = \"{url}\"\nmode = \"sauvegarde\"\n");
        let e = s
            .outil(
                "syncrust_ecrire_fichier",
                json!({"chemin":"direct.toml","contenu":toml}),
            )
            .unwrap_err();
        assert!(e.contains(attendu), "{url} (écrire) : {e}");
        // … et à l'exécution si le fichier existe quand même.
        std::fs::write(racine.join("direct.toml"), &toml).unwrap();
        for outil in ["syncrust_executer", "syncrust_plan"] {
            let e = s.outil(outil, json!({"profil":"direct.toml"})).unwrap_err();
            assert!(e.contains(attendu), "{url} ({outil}) : {e}");
            assert!(!e.contains("MotDePasse"), "{e}");
        }
    }
    assert!(!racine.join("p.toml").exists());
}

#[test]
fn url_autorisee_atteint_le_client_distant() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    std::fs::create_dir_all(racine.join("g")).unwrap();
    let mut s = Serveur::lancer(
        &racine,
        &["--hote-distant", "ftp://nas.local:21/srv/recette"],
    );
    s.profil("p.toml", "g", "ftp://nas.local/srv/recette/a", json!({}))
        .unwrap();
    // Le client FTP (lot C) est atteint : l'hôte n'existe pas, la connexion
    // échoue (mais l'URL n'est pas refusée par le confinement).
    let e = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p.toml","simulation":true}),
        )
        .unwrap_err();
    assert!(
        e.contains("ftp://nas.local:21/srv/recette/a") && !e.contains("non autorisée"),
        "{e}"
    );
    // Même préfixe, autre protocole : refusé.
    let e = s
        .profil(
            "q.toml",
            "g",
            "ftp://nas.local/srv/recette/a",
            json!({"droite":"sftp://nas.local:21/srv/recette/a"}),
        )
        .unwrap_err();
    assert!(e.contains("non autorisée"), "{e}");
}

#[test]
fn cle_privee_confinee_et_serveurs_test_reserves() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    std::fs::create_dir_all(racine.join("g")).unwrap();
    let mut s = Serveur::lancer(
        &racine,
        &[
            "--hote-distant",
            "sftp://nas.local:22/srv",
            "--serveurs-test",
        ],
    );
    let opts = |cle: &str| json!({"distant":{"droite":{"identifiant":"nas","cle_privee":cle}}});
    let e = s
        .profil("p.toml", "g", "sftp://nas.local/srv/a", opts("../hors.key"))
        .unwrap_err();
    assert!(e.contains("cle_privee"), "{e}");
    s.profil(
        "p.toml",
        "g",
        "sftp://nas.local/srv/a",
        opts("cles/id_ed25519"),
    )
    .unwrap();
    let e = s
        .profil(
            "q.toml",
            "serveurs_test/ftp/x",
            "sftp://nas.local/srv/a",
            opts("k"),
        )
        .unwrap_err();
    assert!(e.contains("serveurs_test"), "{e}");
}
