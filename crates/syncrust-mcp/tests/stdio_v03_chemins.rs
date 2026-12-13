//! Aucune réponse d'aucun outil ne contient le chemin absolu de la racine de
//! test (il révélerait le nom de l'utilisateur) : chemins relatifs avec `/`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Serveur {
    enfant: Child,
    entree: Option<ChildStdin>,
    sortie: BufReader<ChildStdout>,
    id: u64,
    /// Texte brut de toutes les réponses reçues.
    brut: String,
}

impl Serveur {
    fn lancer(racine: &std::path::Path) -> Self {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let entree = enfant.stdin.take();
        let sortie = BufReader::new(enfant.stdout.take().unwrap());
        Serveur {
            enfant,
            entree,
            sortie,
            id: 0,
            brut: String::new(),
        }
    }

    fn envoyer(&mut self, methode: &str, params: Value) -> Value {
        self.id += 1;
        let m = json!({"jsonrpc":"2.0","id":self.id,"method":methode,"params":params});
        writeln!(self.entree.as_mut().unwrap(), "{m}").unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        self.brut.push_str(&l);
        serde_json::from_str(&l).unwrap()
    }

    /// Renvoie (erreur ?, texte).
    fn outil(&mut self, nom: &str, args: Value) -> (bool, String) {
        let r = self.envoyer("tools/call", json!({"name":nom,"arguments":args}));
        let t = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        (r["result"]["isError"] == true, t)
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        drop(self.entree.take());
        let _ = self.enfant.wait();
    }
}

#[test]
fn aucune_reponse_ne_contient_la_racine_absolue() {
    let t = tempfile::Builder::new()
        .prefix("racine_secrete_")
        .tempdir()
        .unwrap();
    let racine = t.path().canonicalize().unwrap();
    let mut s = Serveur::lancer(&racine);
    let mut appeles: Vec<String> = Vec::new();
    let mut appeler = |s: &mut Serveur, nom: &str, args: Value| -> (bool, String) {
        appeles.push(nom.to_string());
        s.outil(nom, args)
    };

    let (e, v) = appeler(&mut s, "syncrust_version", json!({}));
    assert!(!e);
    assert_eq!(serde_json::from_str::<Value>(&v).unwrap()["racine"], ".");

    let (_, v) = appeler(
        &mut s,
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    );
    assert!(v.contains("g/a.txt"), "{v}");
    appeler(
        &mut s,
        "syncrust_ecrire_fichier",
        json!({"chemin":"d/orph.txt","contenu":"o"}),
    );
    // Chemin absolu fourni par l'appelant : la réponse reste relative.
    let absolu = racine.join("g/b.txt");
    let (_, v) = appeler(
        &mut s,
        "syncrust_ecrire_fichier",
        json!({"chemin":absolu.to_str().unwrap(),"contenu":"b"}),
    );
    assert!(v.contains("g/b.txt"), "{v}");
    appeler(&mut s, "syncrust_lister", json!({"dossier":"g"}));
    let (_, v) = appeler(
        &mut s,
        "syncrust_creer_profil",
        json!({"profil":"p/miroir.toml","gauche":"g","droite":"d","mode":"miroir"}),
    );
    assert!(v.contains("p/miroir.toml"), "{v}");
    appeler(&mut s, "syncrust_plan", json!({"profil":"p/miroir.toml"}));
    appeler(
        &mut s,
        "syncrust_executer",
        json!({"profil":"p/miroir.toml"}),
    );
    let (e, v) = appeler(
        &mut s,
        "syncrust_executer",
        json!({"profil":"p/miroir.toml","simulation":false,"verbeux":true}),
    );
    assert!(!e, "{v}");
    appeler(&mut s, "syncrust_etat", json!({"profil":"p/miroir.toml"}));
    appeler(
        &mut s,
        "syncrust_lire_journal",
        json!({"chemin":"p/journaux"}),
    );
    appeler(
        &mut s,
        "syncrust_journal_purger",
        json!({"profil":"p/miroir.toml"}),
    );
    appeler(
        &mut s,
        "syncrust_developper",
        json!({"texte":"%PROFILENAME%","profil":"p/miroir.toml"}),
    );
    appeler(
        &mut s,
        "syncrust_tester_filtre",
        json!({"chemins":[{"chemin":"a.txt"}],"exclusions":["*.tmp"]}),
    );
    // Erreurs qui citent un chemin : profil illisible, profil absent, évasion.
    std::fs::write(racine.join("p/casse.toml"), "= pas du toml [").unwrap();
    for profil in ["p/casse.toml", "p/absent.toml"] {
        let (e, v) = appeler(&mut s, "syncrust_plan", json!({"profil":profil}));
        assert!(e, "{v}");
        let (e, _) = appeler(&mut s, "syncrust_executer", json!({"profil":profil}));
        assert!(e);
        let (e, _) = appeler(&mut s, "syncrust_etat", json!({"profil":profil}));
        assert!(e);
    }
    let (e, _) = appeler(
        &mut s,
        "syncrust_lire_journal",
        json!({"chemin":"p/journaux/absent.log"}),
    );
    assert!(e);
    appeler(&mut s, "syncrust_lister", json!({"dossier":"absent"}));
    let (e, _) = appeler(
        &mut s,
        "syncrust_ecrire_fichier",
        json!({"chemin":"../x","contenu":""}),
    );
    assert!(e);
    // Profil dont `gauche` est absent : le rapport d'exécution cite l'erreur.
    let (_, _) = appeler(
        &mut s,
        "syncrust_creer_profil",
        json!({"profil":"p/vide.toml","gauche":"manquant","droite":"d","mode":"sauvegarde"}),
    );
    appeler(
        &mut s,
        "syncrust_executer",
        json!({"profil":"p/vide.toml","simulation":false}),
    );

    appeler(
        &mut s,
        "syncrust_creer_lien",
        json!({"chemin":"g/lien","cible":"a.txt","type":"symbolique_fichier"}),
    );
    appeler(
        &mut s,
        "syncrust_lire_securite",
        json!({"chemin":"g/a.txt"}),
    );
    appeler(
        &mut s,
        "syncrust_definir_securite",
        json!({"chemin":"g/a.txt"}),
    );
    appeler(
        &mut s,
        "syncrust_definir_attributs",
        json!({"chemin":"g/a.txt","lecture_seule":false}),
    );
    appeler(
        &mut s,
        "syncrust_verrouiller",
        json!({"chemin":"g/a.txt","secondes":1}),
    );
    appeler(
        &mut s,
        "syncrust_secret_definir",
        json!({"nom":"n","utilisateur":"u","mot_de_passe":"m"}),
    );
    appeler(&mut s, "syncrust_secret_lister", json!({}));
    appeler(&mut s, "syncrust_secret_supprimer", json!({"nom":"n"}));
    // Serveurs de test (v0.4) : refusés sans --serveurs-test, mais appelés.
    for o in [
        "syncrust_serveurs_test_demarrer",
        "syncrust_serveurs_test_etat",
        "syncrust_serveurs_test_arreter",
        "syncrust_serveurs_test_configurer",
        "syncrust_serveurs_test_recus",
    ] {
        appeler(&mut s, o, json!({}));
    }
    appeler(
        &mut s,
        "syncrust_serveurs_test_regenerer",
        json!({"objet":"cle_hote"}),
    );
    appeler(&mut s, "syncrust_hotes_lister", json!({}));
    appeler(
        &mut s,
        "syncrust_hote_oublier",
        json!({"hote":"[nas.local]:22"}),
    );
    appeler(
        &mut s,
        "syncrust_lister_zip",
        json!({"chemin":"g/absent.zip"}),
    );
    appeler(&mut s, "syncrust_supprimer", json!({"chemin":"d/orph.txt"}));
    appeler(
        &mut s,
        "syncrust_supprimer",
        json!({"chemin":"d/absent.txt"}),
    );
    // v0.5, lot B : verrou d'exécution unique (profil existant, puis absent).
    appeler(
        &mut s,
        "syncrust_verrou_tenir",
        json!({"profil":"p/miroir.toml","secondes":1}),
    );
    appeler(
        &mut s,
        "syncrust_verrou_tenir",
        json!({"profil":"p/absent.toml","secondes":1}),
    );
    // v0.5, lot D : notification d'essai (profil sans canal, puis absent).
    appeler(
        &mut s,
        "syncrust_notifier_essai",
        json!({"profil":"p/miroir.toml"}),
    );
    appeler(
        &mut s,
        "syncrust_notifier_essai",
        json!({"profil":"p/absent.toml","canal":"toast"}),
    );

    // Planificateur (v0.5, lot C) : refusés sans --autoriser-planificateur,
    // sauf les outils purs (profil sans [planification] : erreur citée).
    for o in [
        "syncrust_tache_xml",
        "syncrust_planifier",
        "syncrust_deplanifier",
        "syncrust_taches",
        "syncrust_tache_executer",
        "syncrust_tache_modifier_externe",
        "syncrust_taches_nettoyer",
        "syncrust_executions_manquees",
    ] {
        appeler(
            &mut s,
            o,
            json!({"profil":"p/vide.toml","modification":"heure"}),
        );
    }
    // Veille (v0.5, lot F) : motif hors racine refusé, puis cycle complet.
    appeler(
        &mut s,
        "syncrust_veille_demarrer",
        json!({"profils":["../p/vide.toml"]}),
    );
    appeler(
        &mut s,
        "syncrust_veille_demarrer",
        json!({"profils":["p/*.toml"],"horloge":"simulee","debut":"2026-12-14T10:00"}),
    );
    appeler(
        &mut s,
        "syncrust_veille_injecter",
        json!({"evenement":{"type":"reprise"}}),
    );
    appeler(&mut s, "syncrust_veille_avancer", json!({"minutes":1}));
    appeler(&mut s, "syncrust_veille_etat", json!({}));
    appeler(&mut s, "syncrust_veille_arreter", json!({}));
    // Tous les outils annoncés ont été exercés.
    let r = s.envoyer("tools/list", json!({}));
    for o in r["result"]["tools"].as_array().unwrap() {
        let nom = o["name"].as_str().unwrap();
        assert!(
            appeles.iter().any(|a| a == nom),
            "outil non couvert : {nom}"
        );
    }

    let absolu = racine.to_str().unwrap();
    let echappe = serde_json::to_string(absolu).unwrap();
    let echappe = echappe.trim_matches('"');
    assert!(
        !s.brut.contains(absolu) && !s.brut.contains(echappe),
        "la racine absolue apparaît dans une réponse :\n{}",
        s.brut
    );
    assert!(
        !s.brut.contains("racine_secrete_"),
        "le nom du dossier racine apparaît dans une réponse :\n{}",
        s.brut
    );
}
