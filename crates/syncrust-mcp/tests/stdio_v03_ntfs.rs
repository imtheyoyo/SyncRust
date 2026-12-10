//! Lot A v0.3 : outils MCP des liens et de la sécurité NTFS, via le protocole
//! stdio. Les tests de liens Unix tournent sous Linux ; ceux des ACL, des
//! jonctions et de l'élévation sont réservés à Windows (CI).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: ChildStdin,
    sortie: BufReader<ChildStdout>,
    id: u64,
}

impl Serveur {
    fn lancer(racine: &Path) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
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

    fn ecrire(&mut self, chemin: &str, contenu: &str) {
        self.outil(
            "syncrust_ecrire_fichier",
            json!({"chemin":chemin,"contenu":contenu,"mtime":1_700_000_000}),
        )
        .unwrap();
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

fn racine() -> (tempfile::TempDir, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    (t, r)
}

#[test]
fn les_outils_du_lot_sont_annonces() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.id += 1;
    let m = json!({"jsonrpc":"2.0","id":s.id,"method":"tools/list"});
    writeln!(s.entree, "{m}").unwrap();
    let mut l = String::new();
    s.sortie.read_line(&mut l).unwrap();
    let v: Value = serde_json::from_str(&l).unwrap();
    let noms: Vec<&str> = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for n in [
        "syncrust_creer_lien",
        "syncrust_lire_securite",
        "syncrust_definir_securite",
        "syncrust_definir_attributs",
    ] {
        assert!(noms.contains(&n), "{n} absent de {noms:?}");
    }
}

#[cfg(unix)]
#[test]
fn creer_un_lien_symbolique_le_lister_et_le_supprimer_seul() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("g/f.txt", "f");
    let v = s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"g/lf","cible":"f.txt","type":"symbolique_fichier"}),
        )
        .unwrap();
    assert_eq!(v["lien"], "g/lf", "{v}");
    assert!(!v.to_string().contains(r.to_str().unwrap()), "{v}");
    s.outil(
        "syncrust_creer_lien",
        json!({"chemin":"g/ld","cible":"../g","type":"symbolique_dossier"}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_link(r.join("g/lf")).unwrap().to_str(),
        Some("f.txt")
    );
    let liste = s.outil("syncrust_lister", json!({"dossier":"g"})).unwrap();
    let liste = liste.as_array().unwrap();
    let lf = liste.iter().find(|e| e["chemin"] == "lf").unwrap();
    assert_eq!(lf["lien"]["nature"], "symbolique_fichier");
    assert_eq!(lf["lien"]["cible"], "f.txt");
    assert_eq!(lf["dossier"], false);
    let ld = liste.iter().find(|e| e["chemin"] == "ld").unwrap();
    assert_eq!(ld["lien"]["nature"], "symbolique_dossier");
    // Un fichier ordinaire n'a pas de lien, et le lien de dossier n'est PAS parcouru.
    let f = liste.iter().find(|e| e["chemin"] == "f.txt").unwrap();
    assert!(f["lien"].is_null());
    assert!(!liste
        .iter()
        .any(|e| e["chemin"].as_str().unwrap().starts_with("ld/")));
    // Existe déjà : refusé.
    assert!(s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"g/lf","cible":"f.txt","type":"symbolique_fichier"})
        )
        .is_err());
    // Le lien se supprime seul.
    s.outil("syncrust_supprimer", json!({"chemin":"g/ld"}))
        .unwrap();
    assert!(r.join("g/f.txt").exists());
}

#[cfg(unix)]
#[test]
fn creer_un_lien_refuse_toute_cible_hors_racine() {
    let (_t, r) = racine();
    let dehors = tempfile::tempdir().unwrap();
    std::fs::write(dehors.path().join("secret.txt"), "s").unwrap();
    let mut s = Serveur::lancer(&r);
    s.ecrire("g/f.txt", "f");
    for (cible, genre) in [
        ("../../dehors", "symbolique_fichier"),
        (dehors.path().to_str().unwrap(), "symbolique_dossier"),
        ("/etc/passwd", "symbolique_fichier"),
        (
            dehors.path().join("secret.txt").to_str().unwrap(),
            "physique",
        ),
        ("../../../../../../etc/passwd", "physique"),
    ] {
        let e = s
            .outil(
                "syncrust_creer_lien",
                json!({"chemin":"g/mauvais","cible":cible,"type":genre}),
            )
            .unwrap_err();
        assert!(e.contains("racine"), "{cible} : {e}");
        assert!(std::fs::symlink_metadata(r.join("g/mauvais")).is_err());
    }
    // Le chemin du lien lui-même hors racine est refusé aussi.
    let e = s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":dehors.path().join("l").to_str().unwrap(),"cible":"x","type":"symbolique_fichier"}),
        )
        .unwrap_err();
    assert!(e.contains("racine"), "{e}");
    assert!(!dehors.path().join("l").exists());
    // Un lien existant qui sort de la racine ne sert pas de passage.
    std::os::unix::fs::symlink(dehors.path(), r.join("g/sortie")).unwrap();
    let e = s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"g/via","cible":"sortie/secret.txt","type":"physique"}),
        )
        .unwrap_err();
    assert!(e.contains("racine"), "{e}");
    assert!(dehors.path().join("secret.txt").exists());
}

#[cfg(unix)]
#[test]
fn creer_un_lien_physique() {
    use std::os::unix::fs::MetadataExt;
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("g/a.txt", "a");
    s.outil(
        "syncrust_creer_lien",
        json!({"chemin":"g/b.txt","cible":"a.txt","type":"physique"}),
    )
    .unwrap();
    assert_eq!(std::fs::metadata(r.join("g/a.txt")).unwrap().nlink(), 2);
    // Un dossier n'est pas un fichier ordinaire.
    assert!(s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"g/c","cible":".","type":"physique"})
        )
        .is_err());
    // Type inconnu.
    assert!(s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"g/c","cible":"a.txt","type":"autre"})
        )
        .is_err());
}

#[cfg(unix)]
#[test]
fn profil_copier_lien_plan_execution_et_liens_physiques() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("p/g/a.txt", "a");
    s.outil(
        "syncrust_creer_lien",
        json!({"chemin":"p/g/lien","cible":"a.txt","type":"symbolique_fichier"}),
    )
    .unwrap();
    s.outil(
        "syncrust_creer_lien",
        json!({"chemin":"p/g/b.txt","cible":"a.txt","type":"physique"}),
    )
    .unwrap();
    s.outil(
        "syncrust_creer_profil",
        json!({"profil":"p/p.toml","gauche":"p/g","droite":"p/d","mode":"sauvegarde",
               "options":{"liens":{"fichiers":"copier_lien","dossiers":"copier_lien","liens_physiques":true}}}),
    )
    .unwrap();
    let plan = s
        .outil("syncrust_plan", json!({"profil":"p/p.toml"}))
        .unwrap();
    let actions: Vec<(&str, &str)> = plan["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["action"].as_str().unwrap(), a["chemin"].as_str().unwrap()))
        .collect();
    assert!(
        actions.contains(&("copier_lien_g_vers_d", "lien")),
        "{actions:?}"
    );
    assert_eq!(plan["liens_physiques"], json!([["a.txt", "b.txt"]]));
    // Simulation : rien n'est écrit.
    let sim = s
        .outil("syncrust_executer", json!({"profil":"p/p.toml"}))
        .unwrap();
    assert_eq!(sim["rapport"]["liens_copies"], 1);
    assert!(!r.join("p/d/lien").exists());
    // Exécution réelle.
    let reel = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/p.toml","simulation":false}),
        )
        .unwrap();
    assert_eq!(reel["code_retour"], 0, "{reel}");
    assert_eq!(reel["rapport"]["liens_copies"], 1);
    assert_eq!(reel["rapport"]["liens_physiques_crees"], 1);
    assert!(reel["journal"]
        .as_str()
        .unwrap()
        .contains("lien physique créé"));
    assert_eq!(
        std::fs::read_link(r.join("p/d/lien")).unwrap().to_str(),
        Some("a.txt")
    );
    use std::os::unix::fs::MetadataExt;
    assert_eq!(std::fs::metadata(r.join("p/d/a.txt")).unwrap().nlink(), 2);
    // Passage suivant : plan vide, aucun groupe.
    let plan = s
        .outil("syncrust_plan", json!({"profil":"p/p.toml"}))
        .unwrap();
    assert_eq!(plan["actions"], json!([]));
    assert_eq!(plan["liens_physiques"], json!([]));
}

#[cfg(unix)]
#[test]
fn profil_suivre_ne_suit_pas_un_lien_qui_sort_de_la_racine() {
    let (_t, r) = racine();
    let dehors = tempfile::tempdir().unwrap();
    std::fs::write(dehors.path().join("secret.txt"), "s").unwrap();
    let mut s = Serveur::lancer(&r);
    s.ecrire("p/g/a.txt", "a");
    std::os::unix::fs::symlink(dehors.path(), r.join("p/g/sortie")).unwrap();
    s.outil(
        "syncrust_creer_profil",
        json!({"profil":"p/p.toml","gauche":"p/g","droite":"p/d","mode":"sauvegarde",
               "options":{"liens":{"dossiers":"suivre"}}}),
    )
    .unwrap();
    let plan = s
        .outil("syncrust_plan", json!({"profil":"p/p.toml"}))
        .unwrap();
    let texte = plan.to_string();
    assert!(!texte.contains("secret"), "{texte}");
    assert!(
        texte.contains("sortie") && texte.contains("confinement"),
        "{texte}"
    );
    let reel = s
        .outil(
            "syncrust_executer",
            json!({"profil":"p/p.toml","simulation":false}),
        )
        .unwrap();
    assert!(!r.join("p/d/sortie").exists());
    assert_eq!(reel["rapport"]["erreurs"], json!([]));
}

#[test]
fn definir_attributs_lecture_seule() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("f.txt", "x");
    let v = s
        .outil(
            "syncrust_definir_attributs",
            json!({"chemin":"f.txt","lecture_seule":true}),
        )
        .unwrap();
    // Chemin relatif à la racine : jamais le chemin absolu (nom d'utilisateur).
    assert_eq!(v["chemin"], "f.txt", "{v}");
    assert!(!v.to_string().contains(r.to_str().unwrap()), "{v}");
    assert!(
        v["noms"]
            .as_array()
            .unwrap()
            .contains(&json!("lecture_seule")),
        "{v}"
    );
    assert!(std::fs::metadata(r.join("f.txt"))
        .unwrap()
        .permissions()
        .readonly());
    let liste = s.outil("syncrust_lister", json!({"dossier":"."})).unwrap();
    let e = &liste[0];
    assert!(
        e["attributs_noms"]
            .as_array()
            .unwrap()
            .contains(&json!("lecture_seule")),
        "{e}"
    );
    let v = s
        .outil(
            "syncrust_definir_attributs",
            json!({"chemin":"f.txt","lecture_seule":false}),
        )
        .unwrap();
    assert!(!v["noms"]
        .as_array()
        .unwrap()
        .contains(&json!("lecture_seule")));
    // Hors de la racine : refusé.
    assert!(s
        .outil(
            "syncrust_definir_attributs",
            json!({"chemin":"../x","lecture_seule":true})
        )
        .is_err());
}

#[cfg(not(windows))]
#[test]
fn hors_windows_acl_jonction_et_attributs_speciaux_sont_refuses_clairement() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("f.txt", "x");
    assert!(s
        .outil("syncrust_lire_securite", json!({"chemin":"f.txt"}))
        .unwrap_err()
        .contains("Windows"));
    assert!(s
        .outil(
            "syncrust_definir_securite",
            json!({"chemin":"f.txt","aces":[]})
        )
        .unwrap_err()
        .contains("Windows"));
    assert!(s
        .outil(
            "syncrust_definir_attributs",
            json!({"chemin":"f.txt","cache":true})
        )
        .is_err());
    std::fs::create_dir_all(r.join("d")).unwrap();
    assert!(s
        .outil(
            "syncrust_creer_lien",
            json!({"chemin":"j","cible":"d","type":"jonction"})
        )
        .is_err());
    assert!(std::fs::symlink_metadata(r.join("j")).is_err());
}

#[cfg(windows)]
#[test]
fn windows_jonction_lecture_et_definition_de_securite() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    s.ecrire("d/f.txt", "x");
    s.outil(
        "syncrust_creer_lien",
        json!({"chemin":"j","cible":"d","type":"jonction"}),
    )
    .unwrap();
    let liste = s.outil("syncrust_lister", json!({"dossier":"."})).unwrap();
    let j = liste
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["chemin"] == "j")
        .unwrap();
    assert_eq!(j["lien"]["nature"], "jonction");
    // Sécurité : une ACE explicite pour un SID connu se relit sous son alias.
    s.outil(
        "syncrust_definir_securite",
        json!({"chemin":"d/f.txt","proteger":true,
               "aces":[{"sid":"*S-1-5-32-545","droits":"lecture"}]}),
    )
    .unwrap();
    let v = s
        .outil("syncrust_lire_securite", json!({"chemin":"d/f.txt"}))
        .unwrap();
    assert_eq!(v["dacl_protegee"], true, "{v}");
    assert_eq!(v["chemin"], "d/f.txt", "{v}");
    assert!(!v.to_string().contains(r.to_str().unwrap()), "{v}");
    let aces = v["dacl"].as_array().unwrap();
    assert!(
        aces.iter()
            .any(|a| a["sid"] == "UTILISATEURS" && a["type"] == "A"),
        "{v}"
    );
    assert!(
        aces.iter().any(|a| a["sid"] == "UTILISATEUR_COURANT"),
        "{v}"
    );
    // Aucun SID ni nom d'utilisateur dans le rapport.
    assert!(!v.to_string().contains("S-1-5-21"), "{v}");
}

/// Un chemin qui sort de la racine est refusé par tous les outils v0.3 en
/// citant le chemin fourni, jamais un chemin absolu.
#[test]
fn chemin_hors_racine_cite_le_chemin_fourni_pour_tous_les_outils() {
    let (_t, r) = racine();
    let mut s = Serveur::lancer(&r);
    let absolu = r.parent().unwrap().to_string_lossy().into_owned();
    let cas = [
        (
            "syncrust_creer_lien",
            json!({"chemin":"../x","cible":"a","type":"physique"}),
        ),
        ("syncrust_lire_securite", json!({"chemin":"../x"})),
        (
            "syncrust_definir_securite",
            json!({"chemin":"../x","aces":[]}),
        ),
        ("syncrust_definir_attributs", json!({"chemin":"../x"})),
        (
            "syncrust_verrouiller",
            json!({"chemin":"../x","secondes":1}),
        ),
        ("syncrust_lister_zip", json!({"chemin":"../x"})),
    ];
    for (outil, args) in cas {
        let e = s.outil(outil, args).unwrap_err();
        assert!(e.contains("hors du dossier racine"), "{outil} : {e}");
        assert!(e.contains("../x"), "{outil} : {e}");
        assert!(!e.contains(&absolu), "{outil} cite un chemin absolu : {e}");
    }
}
