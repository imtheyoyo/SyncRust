//! Test de bout en bout du serveur MCP via son entrée/sortie standard.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn appel(id: u64, nom: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":nom,"arguments":args}})
}

#[test]
fn scenario_miroir_et_confinement() {
    let t = tempfile::tempdir().unwrap();
    let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
        .arg("--racine")
        .arg(t.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut entree = enfant.stdin.take().unwrap();
    let mut sortie = BufReader::new(enfant.stdout.take().unwrap());
    let mut echanger = |m: Value| -> Value {
        writeln!(entree, "{m}").unwrap();
        let mut l = String::new();
        sortie.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };

    let r = echanger(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
    );
    assert_eq!(r["result"]["serverInfo"]["name"], "syncrust-mcp");
    let r = echanger(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    assert!(r["result"]["tools"].as_array().unwrap().len() >= 11);

    echanger(appel(
        3,
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    ));
    echanger(appel(
        4,
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/b.txt","contenu":"b"}),
    ));
    echanger(appel(
        5,
        "syncrust_ecrire_fichier",
        json!({"chemin":"d/orph.txt","contenu":"o"}),
    ));
    echanger(appel(
        6,
        "syncrust_creer_profil",
        json!({"profil":"p/miroir.toml","gauche":"g","droite":"d","mode":"miroir"}),
    ));

    let r = echanger(appel(
        7,
        "syncrust_executer",
        json!({"profil":"p/miroir.toml","simulation":false}),
    ));
    assert_eq!(r["result"]["isError"], Value::Null);
    let texte: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(texte["rapport"]["copies"], 2);
    assert_eq!(texte["rapport"]["suppressions"], 1);
    assert!(!t.path().join("d/orph.txt").exists());

    // Outils v0.2 : test de filtre et développement de variables.
    let contenu = |r: &Value| -> Value {
        assert_eq!(r["result"]["isError"], Value::Null, "{r}");
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let r = echanger(appel(
        10,
        "syncrust_tester_filtre",
        json!({"type_filtre":"dos","inclusions":["*.txt/*\\"],"exclusions":["\\temp\\"],
               "chemins":[{"chemin":"a.txt"},{"chemin":"b.doc"},{"chemin":"Sous","dossier":true},
                          {"chemin":"temp","dossier":true},{"chemin":"x/y.txt"}]}),
    ));
    let v = contenu(&r);
    let retenus: Vec<bool> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["retenu"].as_bool().unwrap())
        .collect();
    assert_eq!(retenus, vec![true, false, true, false, true]);
    let r = echanger(appel(
        11,
        "syncrust_tester_filtre",
        json!({"type_filtre":"regex","exclusions":["(abc"],"chemins":[]}),
    ));
    assert_eq!(r["result"]["isError"], true);

    echanger(appel(
        12,
        "syncrust_creer_profil",
        json!({"profil":"p/var.toml","gauche":"g","droite":"d","mode":"sauvegarde",
               "options":{"variables":{"MAVAR":"sauv_%PROFILENAME%"}}}),
    ));
    let r = echanger(appel(
        13,
        "syncrust_developper",
        json!({"texte":"%MAVAR%-%YEAR%-%INCONNUE_ZZ%","profil":"p/var.toml"}),
    ));
    let texte = contenu(&r)["texte"].as_str().unwrap().to_string();
    assert!(
        texte.starts_with("sauv_var-2") && texte.ends_with("-%INCONNUE_ZZ%"),
        "{texte}"
    );
    let r = echanger(appel(14, "syncrust_developper", json!({"texte":"%MONTH%"})));
    assert_eq!(contenu(&r)["texte"].as_str().unwrap().len(), 2);

    // Évasion hors de la racine refusée.
    let r = echanger(appel(
        8,
        "syncrust_ecrire_fichier",
        json!({"chemin":"../dehors.txt","contenu":"x"}),
    ));
    assert_eq!(r["result"]["isError"], true);
    let r = echanger(appel(9, "syncrust_supprimer", json!({"chemin":"/etc"})));
    assert_eq!(r["result"]["isError"], true);
    drop(entree);
    enfant.wait().unwrap();
}

// ---------------------------------------------------------------------------
// Confinement (relecture v0.2) : programmes, dossier d'état, environnement.

use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout};

struct Serveur {
    enfant: Child,
    entree: Option<ChildStdin>,
    sortie: BufReader<ChildStdout>,
    id: u64,
}

impl Serveur {
    fn demarrer(racine: &Path, options: &[&str], env: &[(&str, &str)], cwd: Option<&Path>) -> Self {
        let mut c = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"));
        c.arg("--racine")
            .arg(racine)
            .args(options)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        let mut enfant = c.spawn().unwrap();
        let entree = enfant.stdin.take();
        let sortie = BufReader::new(enfant.stdout.take().unwrap());
        Serveur {
            enfant,
            entree,
            sortie,
            id: 0,
        }
    }

    fn appeler(&mut self, nom: &str, args: Value) -> Value {
        self.id += 1;
        writeln!(
            self.entree.as_mut().unwrap(),
            "{}",
            appel(self.id, nom, args)
        )
        .unwrap();
        let mut l = String::new();
        self.sortie.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    }

    /// Appel réussi : renvoie le JSON du contenu.
    fn ok(&mut self, nom: &str, args: Value) -> Value {
        let r = self.appeler(nom, args);
        assert_eq!(r["result"]["isError"], Value::Null, "{nom} : {r}");
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Appel refusé : renvoie le message d'erreur.
    fn refus(&mut self, nom: &str, args: Value) -> String {
        let r = self.appeler(nom, args);
        assert_eq!(
            r["result"]["isError"], true,
            "{nom} devait être refusé : {r}"
        );
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn ecrire(&mut self, chemin: &str, contenu: &str) {
        self.ok(
            "syncrust_ecrire_fichier",
            json!({"chemin":chemin,"contenu":contenu}),
        );
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        drop(self.entree.take());
        let _ = self.enfant.wait();
    }
}

fn toml_programme(zone: &str) -> String {
    format!(
        "nom = \"prog\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n[{zone}]\ncommande = \"commande_inexistante_syncrust\"\n"
    )
}

#[test]
fn programmes_refuses_sans_option_acceptes_avec() {
    let t = tempfile::tempdir().unwrap();
    {
        let mut s = Serveur::demarrer(t.path(), &[], &[], None);
        s.ecrire("g/a.txt", "a");
        for zone in ["programme_avant", "programme_apres"] {
            s.ecrire("p/prog.toml", &toml_programme(zone));
            // Tous les outils qui lisent un profil refusent, même en simulation.
            for outil in ["syncrust_plan", "syncrust_etat", "syncrust_executer"] {
                let m = s.refus(outil, json!({"profil":"p/prog.toml","simulation":true}));
                assert!(m.contains("--autoriser-programmes"), "{outil} {zone} : {m}");
            }
            let m = s.refus(
                "syncrust_developper",
                json!({"texte":"%YEAR%","profil":"p/prog.toml"}),
            );
            assert!(m.contains("--autoriser-programmes"), "{m}");
            // Création par options : refusée aussi, et rien n'est écrit.
            let m = s.refus(
                "syncrust_creer_profil",
                json!({"profil":format!("p/{zone}.toml"),"gauche":"g","droite":"d","mode":"sauvegarde",
                       "options":{zone:{"commande":"x","executer_en_simulation":true}}}),
            );
            assert!(m.contains("--autoriser-programmes"), "{m}");
            assert!(!t.path().join(format!("p/{zone}.toml")).exists());
        }
        // Un profil sans programme reste utilisable.
        s.ok(
            "syncrust_creer_profil",
            json!({"profil":"p/sain.toml","gauche":"g","droite":"d","mode":"sauvegarde"}),
        );
        s.ok("syncrust_plan", json!({"profil":"p/sain.toml"}));
    }
    {
        let mut s = Serveur::demarrer(t.path(), &["--autoriser-programmes"], &[], None);
        s.ok(
            "syncrust_creer_profil",
            json!({"profil":"p/avec.toml","gauche":"g","droite":"d","mode":"sauvegarde",
                   "options":{"programme_avant":{"commande":"commande_inexistante_syncrust"}}}),
        );
        s.ok("syncrust_plan", json!({"profil":"p/avec.toml"}));
        s.ok("syncrust_etat", json!({"profil":"p/prog.toml"}));
        // Simulation : le programme n'est pas lancé, l'exécution aboutit.
        let r = s.ok(
            "syncrust_executer",
            json!({"profil":"p/avec.toml","simulation":true}),
        );
        assert_eq!(r["rapport"]["simulation"], true);
    }
}

#[test]
fn dossier_etat_hors_racine_refuse() {
    let t = tempfile::tempdir().unwrap();
    let dehors = tempfile::tempdir().unwrap();
    let dehors_etat = dehors.path().join("etat");
    let mut s = Serveur::demarrer(t.path(), &[], &[], None);
    s.ecrire("g/a.txt", "a");

    // Via options de creer_profil.
    let m = s.refus(
        "syncrust_creer_profil",
        json!({"profil":"p/x.toml","gauche":"g","droite":"d","mode":"synchro",
               "options":{"dossier_etat":dehors_etat.to_string_lossy()}}),
    );
    assert!(m.contains("dossier_etat") && m.contains("racine"), "{m}");
    assert!(!t.path().join("p/x.toml").exists());
    // Les options ne peuvent pas non plus rediriger gauche ou droite.
    let m = s.refus(
        "syncrust_creer_profil",
        json!({"profil":"p/y.toml","gauche":"g","droite":"d","mode":"sauvegarde",
               "options":{"droite":dehors.path().to_string_lossy()}}),
    );
    assert!(m.contains("droite"), "{m}");

    // Via un TOML écrit à la main : absolu hors racine, relatif qui remonte.
    for valeur in [
        dehors_etat.to_string_lossy().into_owned(),
        "../../hors".to_string(),
    ] {
        s.ecrire(
            "p/etat.toml",
            &format!(
                "nom = \"etat\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"synchro\"\ndossier_etat = '{valeur}'\n"
            ),
        );
        for outil in ["syncrust_plan", "syncrust_etat", "syncrust_executer"] {
            let m = s.refus(outil, json!({"profil":"p/etat.toml","simulation":false}));
            assert!(m.contains("dossier_etat"), "{outil} : {m}");
        }
    }
    assert!(!dehors_etat.exists());
    assert_eq!(std::fs::read_dir(dehors.path()).unwrap().count(), 0);

    // Dans la racine : accepté, et l'état y est écrit (exécution réelle).
    s.ecrire(
        "p/ok.toml",
        "nom = \"ok\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"synchro\"\ndossier_etat = \"etat_ok\"\n",
    );
    s.ok(
        "syncrust_executer",
        json!({"profil":"p/ok.toml","simulation":false}),
    );
    assert!(t.path().join("etat_ok/ok.etat.json").exists());
}

#[test]
fn chemins_relatifs_du_profil_sont_relatifs_a_la_racine_et_non_au_cwd() {
    let t = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut s = Serveur::demarrer(t.path(), &[], &[], Some(cwd.path()));
    s.ecrire("g/a.txt", "a");
    s.ecrire(
        "p/rel.toml",
        "nom = \"rel\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"synchro\"\ndossier_etat = \"etat\"\n",
    );
    s.ok(
        "syncrust_executer",
        json!({"profil":"p/rel.toml","simulation":false}),
    );
    assert!(t.path().join("d/a.txt").exists());
    assert!(t.path().join("etat/rel.etat.json").exists());
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
}

#[test]
fn developper_ne_revele_pas_l_environnement_du_serveur() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::demarrer(
        t.path(),
        &[],
        &[("SYNCRUST_TEST_SECRET_I3", "valeur-secrete")],
        None,
    );
    let r = s.ok(
        "syncrust_developper",
        json!({"texte":"%SYNCRUST_TEST_SECRET_I3%|%THISPATH%|%THISDRIVE%|%MONTH%"}),
    );
    let texte = r["texte"].as_str().unwrap();
    assert!(!texte.contains("valeur-secrete"), "{texte}");
    assert!(
        texte.starts_with("%SYNCRUST_TEST_SECRET_I3%|%THISPATH%|%THISDRIVE%|"),
        "{texte}"
    );
    assert_eq!(
        texte.len(),
        "%SYNCRUST_TEST_SECRET_I3%|%THISPATH%|%THISDRIVE%|".len() + 2
    );
    // Avec un profil aussi.
    s.ok(
        "syncrust_creer_profil",
        json!({"profil":"p/v.toml","gauche":"g","droite":"d","mode":"sauvegarde"}),
    );
    let r = s.ok(
        "syncrust_developper",
        json!({"texte":"%SYNCRUST_TEST_SECRET_I3%","profil":"p/v.toml"}),
    );
    assert_eq!(r["texte"], "%SYNCRUST_TEST_SECRET_I3%");
}

/// B2-bis : une chaîne de variables plus profonde que la limite ne doit jamais
/// laisser un `%X%` développable par le moteur après le confinement.
#[test]
fn chaine_de_variables_trop_profonde_ne_permet_pas_l_evasion() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().join("racine");
    std::fs::create_dir_all(&racine).unwrap();
    let dehors = t.path().join("dehors");
    std::fs::create_dir_all(&dehors).unwrap();
    std::fs::write(dehors.join("precieux.txt"), "ne pas toucher").unwrap();
    let mut s = Serveur::demarrer(&racine, &[], &[], None);
    s.ecrire("src/a.txt", "a");

    let mut vars = String::from("[variables]\nX = \"../dehors\"\nV0 = \"%V1%\"\n");
    for i in 1..10 {
        vars.push_str(&format!("V{i} = \"%V{}%\"\n", i + 1));
    }
    vars.push_str("V10 = \"%X%\"\n");
    s.ecrire(
        "p/evasion.toml",
        &format!(
            "nom = \"evasion\"\ngauche = \"src\"\ndroite = \"%V0%\"\nmode = \"miroir\"\n{vars}"
        ),
    );
    for outil in ["syncrust_plan", "syncrust_executer"] {
        let m = s.refus(outil, json!({"profil":"p/evasion.toml","simulation":false}));
        assert!(
            m.contains("trop profond") || m.contains('%') || m.contains("racine"),
            "{outil} : {m}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(dehors.join("precieux.txt")).unwrap(),
        "ne pas toucher"
    );
    assert_eq!(std::fs::read_dir(&dehors).unwrap().count(), 1);

    // Variante sans chaîne : `%X%` direct vers l'extérieur, refusé aussi.
    s.ecrire(
        "p/direct.toml",
        "nom = \"direct\"\ngauche = \"src\"\ndroite = \"%X%\"\nmode = \"miroir\"\n[variables]\nX = \"../dehors\"\n",
    );
    let m = s.refus(
        "syncrust_executer",
        json!({"profil":"p/direct.toml","simulation":false}),
    );
    assert!(m.contains("droite"), "{m}");
    assert!(dehors.join("precieux.txt").exists());
}

/// I3 : un profil dont un chemin dépend de l'environnement du serveur est
/// refusé, et rien de l'environnement ne fuit dans le message ni le journal.
#[test]
fn profil_dependant_de_l_environnement_refuse() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::demarrer(
        t.path(),
        &[],
        &[("SYNCRUST_TEST_SECRET_I3", "valeur-secrete")],
        None,
    );
    s.ecrire("g/a.txt", "a");
    for droite in ["d_%SYNCRUST_TEST_SECRET_I3%", "%THISPATH%d", "%THISDRIVE%d"] {
        s.ecrire(
            "p/env.toml",
            &format!("nom = \"env\"\ngauche = \"g\"\ndroite = '{droite}'\nmode = \"sauvegarde\"\n"),
        );
        for outil in ["syncrust_plan", "syncrust_executer"] {
            let m = s.refus(outil, json!({"profil":"p/env.toml","simulation":false}));
            assert!(
                m.contains("variables d'environnement interdites dans un profil MCP"),
                "{outil} : {m}"
            );
            assert!(!m.contains("valeur-secrete"), "{m}");
        }
    }
    // Un argument de programme dépendant de l'environnement est refusé aussi.
    let mut s2 = Serveur::demarrer(
        t.path(),
        &["--autoriser-programmes"],
        &[("SYNCRUST_TEST_SECRET_I3", "valeur-secrete")],
        None,
    );
    s2.ecrire(
        "p/arg.toml",
        "nom = \"arg\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n[programme_avant]\ncommande = \"x\"\narguments = [\"%SYNCRUST_TEST_SECRET_I3%\"]\n",
    );
    let m = s2.refus("syncrust_executer", json!({"profil":"p/arg.toml"}));
    assert!(m.contains("variables d'environnement interdites"), "{m}");
    assert!(!t.path().join("d").exists());
    // Sans dépendance à l'environnement : accepté, journal sans fuite.
    s.ecrire(
        "p/ok.toml",
        "nom = \"ok\"\ngauche = \"g\"\ndroite = \"d_%PROFILENAME%\"\nmode = \"sauvegarde\"\n",
    );
    let r = s.ok(
        "syncrust_executer",
        json!({"profil":"p/ok.toml","simulation":false}),
    );
    assert!(!r.to_string().contains("valeur-secrete"));
    assert!(t.path().join("d_ok/a.txt").exists());
}

/// 3e relecture : les filtres (inclusions, exclusions, exclusions de versions)
/// ne développent jamais l'environnement du serveur, et un motif invalide ne
/// reprend pas la valeur développée dans l'erreur ni dans le journal.
#[test]
fn filtres_dependant_de_l_environnement_refuses_sans_fuite() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::demarrer(
        t.path(),
        &[],
        &[("SYNCRUST_TEST_SECRET_F1", "hunter2-SECRET")],
        None,
    );
    s.ecrire("g/a.txt", "a");
    let champs = [
        "type_filtre = \"regex\"\nexclusions = [\"%SYNCRUST_TEST_SECRET_F1%(\"]",
        "type_filtre = \"regex\"\ninclusions = [\"%SYNCRUST_TEST_SECRET_F1%(\"]",
        "exclusions = [\"x_%SYNCRUST_TEST_SECRET_F1%\"]",
        "[versions]\nexclusions = [\"x_%SYNCRUST_TEST_SECRET_F1%\"]",
    ];
    for champ in champs {
        s.ecrire(
            "p/f.toml",
            &format!(
                "nom = \"f\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n{champ}\n"
            ),
        );
        for outil in ["syncrust_plan", "syncrust_executer", "syncrust_etat"] {
            let m = s.refus(outil, json!({"profil":"p/f.toml","simulation":false}));
            assert!(
                m.contains("variables d'environnement interdites dans un profil MCP"),
                "{outil} ({champ}) : {m}"
            );
            assert!(!m.contains("hunter2"), "{outil} : {m}");
        }
    }
    // Rien n'a été exécuté, aucun journal n'a pu citer la valeur.
    assert!(!t.path().join("d").exists());
    assert!(!t.path().join("p/journaux").exists());

    // Un motif invalide sans environnement : message sans le motif, journal compris.
    s.ecrire(
        "p/inv.toml",
        "nom = \"inv\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\ntype_filtre = \"regex\"\nexclusions = [\"%MOTIF%(\"]\n[variables]\nMOTIF = \"valeur-du-profil\"\n",
    );
    for outil in ["syncrust_plan", "syncrust_executer"] {
        let m = s.refus(outil, json!({"profil":"p/inv.toml","simulation":false}));
        assert!(m.contains("exclusion n°1"), "{outil} : {m}");
        assert!(!m.contains("valeur-du-profil"), "{outil} : {m}");
    }
    let journaux = t.path().join("p/journaux");
    for e in std::fs::read_dir(&journaux).unwrap() {
        let j = std::fs::read_to_string(e.unwrap().path()).unwrap();
        assert!(
            j.contains("exclusion n°1") && !j.contains("valeur-du-profil"),
            "{j}"
        );
        assert!(!j.contains("hunter2"), "{j}");
    }

    // Filtre sans dépendance à l'environnement : accepté, valeurs figées.
    s.ecrire("g/b.tmp", "b");
    s.ecrire(
        "p/ok.toml",
        "nom = \"ok\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\nexclusions = [\"*.%EXT%\"]\n[variables]\nEXT = \"tmp\"\n",
    );
    s.ok(
        "syncrust_executer",
        json!({"profil":"p/ok.toml","simulation":false}),
    );
    assert!(t.path().join("d/a.txt").exists());
    assert!(!t.path().join("d/b.tmp").exists());
}

#[test]
fn reconstruction_de_reference_par_pourcent_refusee_sans_fuite() {
    // `%P%NOM%P%` avec P = "%" se développe en `%NOM%` sans environnement :
    // le filtre figé ne doit plus contenir de `%`, sinon le moteur le redévelopperait.
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::demarrer(
        t.path(),
        &[],
        &[("SYNCRUST_TEST_SECRET_F2", "hunter2MOTDEPASSE")],
        None,
    );
    s.ecrire("g/a.txt", "a");
    let profils = [
        "nom = \"r\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\nexclusions = [\"%P%SYNCRUST_TEST_SECRET_F2%P%/x\"]\n[variables]\nP = \"%\"\n",
        "nom = \"r\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n[versions]\nexclusions = [\"%P%SYNCRUST_TEST_SECRET_F2%P%/x\"]\n[variables]\nP = \"%\"\n",
        "nom = \"%\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\nexclusions = [\"%PROFILENAME%SYNCRUST_TEST_SECRET_F2%PROFILENAME%/x\"]\n",
    ];
    for profil in profils {
        s.ecrire("p/r.toml", profil);
        for outil in ["syncrust_plan", "syncrust_executer"] {
            let m = s.refus(outil, json!({"profil":"p/r.toml"}));
            assert!(!m.contains("hunter2"), "{outil} : {m}");
        }
    }
    assert!(!t.path().join("p/journaux").exists(), "aucune exécution");
}

#[test]
fn longueur_d_une_variable_d_environnement_non_revelee() {
    // Autour du seuil de longueur, les réponses ne doivent pas dépendre de la
    // valeur de la variable d'environnement (sinon une dichotomie en donnerait
    // la longueur) : deux serveurs avec des valeurs de longueurs différentes
    // doivent répondre exactement la même chose.
    let reponses = |valeur: &str| -> Vec<String> {
        let t = tempfile::tempdir().unwrap();
        let mut s = Serveur::demarrer(t.path(), &[], &[("SYNCRUST_TEST_SECRET_F3", valeur)], None);
        s.ecrire("g/a.txt", "a");
        let mut v = Vec::new();
        for n in (32_700..32_780).step_by(2) {
            let motif = format!("{}%SYNCRUST_TEST_SECRET_F3%%DAY%", "a".repeat(n));
            s.ecrire(
                "p/o.toml",
                &format!(
                    "nom = \"o\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\nexclusions = [\"{motif}\"]\n"
                ),
            );
            let m = s.refus("syncrust_plan", json!({"profil":"p/o.toml"}));
            assert!(!m.contains("hunter2"), "{m}");
            v.push(m);
        }
        v
    };
    assert_eq!(
        reponses("hunter2"),
        reponses("hunter2-une-valeur-bien-plus-longue")
    );
}
