//! Lot C : outils MCP du coffre de secrets (confiné à la racine de test, aucune
//! valeur renvoyée) et variables de volume (non développées par le serveur).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const MOT_DE_PASSE: &str = "Pw-recette-Unique-7431";
const UTILISATEUR: &str = "compte-recette-test";

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
    /// Tout ce que le serveur a répondu (pour y chercher une fuite).
    reponses: String,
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
            reponses: String::new(),
        }
    }

    fn requete(&mut self, methode: &str, params: Value) -> Value {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":methode,"params":params});
        writeln!(self.entree, "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        self.reponses.push_str(&l);
        serde_json::from_str(&l).unwrap()
    }

    fn outil(&mut self, nom: &str, args: Value) -> Result<Value, String> {
        let r = self.requete("tools/call", json!({"name":nom,"arguments":args}));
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
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

fn definir(s: &mut Serveur, nom: &str) {
    s.outil(
        "syncrust_secret_definir",
        json!({"nom":nom,"utilisateur":UTILISATEUR,"mot_de_passe":MOT_DE_PASSE}),
    )
    .unwrap();
}

#[test]
fn les_trois_outils_sont_annonces() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let r = s.requete("tools/list", json!({}));
    let noms: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    for n in [
        "syncrust_secret_definir",
        "syncrust_secret_lister",
        "syncrust_secret_supprimer",
    ] {
        assert!(noms.contains(&n), "{n} absent de {noms:?}");
    }
}

#[test]
fn secret_defini_dans_la_racine_et_jamais_renvoye() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    let mut s = Serveur::lancer(&racine, &[]);
    definir(&mut s, "nas-test");
    assert_eq!(
        s.outil("syncrust_secret_lister", json!({})).unwrap()["noms"],
        json!(["nas-test"])
    );
    // Le coffre est dans <racine>/data/secrets, pas à côté de l'exécutable.
    assert!(racine.join("data/secrets/coffre.toml").exists());
    assert!(racine.join("data/secrets/coffre.cle").exists());
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_syncrust-mcp"));
    assert!(
        !exe.parent()
            .unwrap()
            .join("data/secrets/coffre.toml")
            .exists(),
        "jamais le coffre réel de l'utilisateur"
    );
    // Aucun fichier du coffre ne contient le mot de passe ni l'identifiant en clair.
    for f in ["coffre.toml", "coffre.cle"] {
        let o = std::fs::read(racine.join("data/secrets").join(f)).unwrap();
        let t = String::from_utf8_lossy(&o);
        assert!(!t.contains(MOT_DE_PASSE) && !t.contains(UTILISATEUR), "{f}");
    }
    // Remplacement puis suppression.
    let r = s
        .outil(
            "syncrust_secret_definir",
            json!({"nom":"nas-test","mot_de_passe":"autre"}),
        )
        .unwrap();
    assert_eq!(r["remplace"], true);
    assert_eq!(
        s.outil("syncrust_secret_supprimer", json!({"nom":"nas-test"}))
            .unwrap()["supprime"],
        true
    );
    assert_eq!(
        s.outil("syncrust_secret_lister", json!({})).unwrap()["noms"],
        json!([])
    );
    assert!(!s.reponses.contains(MOT_DE_PASSE) && !s.reponses.contains(UTILISATEUR));
}

#[test]
fn secret_introuvable_arrete_plan_et_execution_sans_fuite() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &["--racine-reseau", "\\\\nas\\save"]);
    definir(&mut s, "existe");
    s.outil(
        "syncrust_creer_profil",
        json!({"profil":"p/a.toml","gauche":"g","droite":"\\\\nas\\save\\d","mode":"sauvegarde",
               "options":{"reseau":{"droite":{"identifiant":"absent"}}}}),
    )
    .unwrap();
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    )
    .unwrap();
    for (outil, args) in [
        ("syncrust_plan", json!({"profil":"p/a.toml"})),
        (
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":true}),
        ),
    ] {
        let e = s.outil(outil, args).unwrap_err();
        assert!(
            e.contains("absent") && e.contains("introuvable"),
            "{outil} : {e}"
        );
    }
    assert!(!s.reponses.contains(MOT_DE_PASSE));
}

/// Hors Windows, la connexion réseau est impossible : erreur claire, sans fuite.
/// (Sous Windows ce test tenterait une vraie connexion vers un hôte fictif.)
#[cfg(not(windows))]
#[test]
fn secret_trouve_mais_reseau_indisponible_sans_fuite() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &["--racine-reseau", "\\\\nas\\save"]);
    definir(&mut s, "nas-test");
    s.outil(
        "syncrust_creer_profil",
        json!({"profil":"p/a.toml","gauche":"g","droite":"\\\\nas\\save\\d","mode":"sauvegarde",
               "options":{"reseau":{"droite":{"identifiant":"nas-test"}}}}),
    )
    .unwrap();
    let e = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/a.toml","simulation":true}),
        )
        .unwrap_err();
    assert!(e.contains("connexion à \\\\nas\\save impossible"), "{e}");
    assert!(!e.contains(MOT_DE_PASSE));
    // Le journal d'échec est écrit et ne contient ni mot de passe ni identifiant.
    let journaux = s
        .outil("syncrust_lire_journal", json!({"chemin":"p/journaux"}))
        .unwrap();
    for nom in journaux.as_array().unwrap() {
        let contenu = s
            .outil(
                "syncrust_lire_journal",
                json!({"chemin":format!("p/journaux/{}", nom.as_str().unwrap())}),
            )
            .unwrap();
        let texte = contenu.as_str().unwrap();
        assert!(!texte.contains(MOT_DE_PASSE), "{texte}");
    }
    assert!(!s.reponses.contains(MOT_DE_PASSE));
}

#[test]
fn variables_de_volume_ni_developpees_ni_revelees() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    // Comme l'environnement : l'outil de développement les laisse telles quelles.
    let r = s
        .outil(
            "syncrust_developper",
            json!({"texte":"%LABEL=SAUVEGARDE%Archives et %IGNORE_ERR%"}),
        )
        .unwrap();
    assert_eq!(r["texte"], "%LABEL=SAUVEGARDE%Archives et %IGNORE_ERR%");
    // Un profil qui en dépend est refusé de façon générique (pas de fuite d'étiquette).
    for (gauche, droite) in [
        ("g", "%LABEL=SAUVEGARDE_SECRETE%Archives"),
        ("%SERIAL=1234-ABCD%g", "d"),
    ] {
        let e = s
            .outil(
                "syncrust_creer_profil",
                json!({"profil":"p/v.toml","gauche":gauche,"droite":droite,"mode":"sauvegarde"}),
            )
            .unwrap_err();
        assert!(!e.contains("SECRETE") && !e.contains("1234"), "{e}");
    }
}

#[test]
fn aucune_valeur_dans_les_erreurs() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let e = s
        .outil(
            "syncrust_secret_definir",
            json!({"nom":"   ","mot_de_passe":MOT_DE_PASSE}),
        )
        .unwrap_err();
    assert!(!e.contains(MOT_DE_PASSE), "{e}");
    assert!(s
        .outil("syncrust_secret_definir", json!({"nom":"x"}))
        .is_err());
    assert!(!s.reponses.contains(MOT_DE_PASSE));
}
