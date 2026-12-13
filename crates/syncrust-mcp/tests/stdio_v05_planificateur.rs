//! Lot C v0.5 : outils MCP du Planificateur de tâches (`PLAN_v0.5.md` §8.2,
//! §8.3) et mode `--executer` (P15).
//!
//! Le serveur est lancé avec `SYNCRUST_MCP_PLANIFICATEUR=memoire` : le
//! Planificateur est simulé en mémoire sur toutes les plateformes (aucune
//! tâche Windows réelle n'est créée par ces tests ; voir
//! `syncrust-planif/tests/v05_planificateur_windows.rs` pour le réel).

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
    fn lancer(racine: &Path, options: &[&str]) -> Serveur {
        let mut enfant = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(racine)
            .args(options)
            .env("SYNCRUST_MCP_PLANIFICATEUR", "memoire")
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

    fn ok(&mut self, nom: &str, args: Value) -> Value {
        self.outil(nom, args.clone())
            .unwrap_or_else(|e| panic!("{nom} {args} : {e}"))
    }

    fn err(&mut self, nom: &str, args: Value) -> String {
        match self.outil(nom, args.clone()) {
            Ok(v) => panic!("{nom} {args} aurait dû échouer : {v}"),
            Err(e) => e,
        }
    }
}

impl Drop for Serveur {
    fn drop(&mut self) {
        let _ = self.enfant.kill();
        let _ = self.enfant.wait();
    }
}

const PLANIF: &str = "\n[planification]\ntype = \"hebdomadaire\"\ndebut = \"2030-01-07T21:30\"\n\
                      jours = [\"lun\", \"jeu\"]\nduree_max_min = 30\n";

/// Crée `r05/<nom>.toml` (miroir g → d) avec un commentaire et `suite`.
fn profil(s: &mut Serveur, racine: &Path, nom: &str, suite: &str) {
    s.ok(
        "syncrust_creer_profil",
        json!({"profil":format!("r05/{nom}.toml"),"gauche":format!("r05/{nom}/g"),
               "droite":format!("r05/{nom}/d"),"mode":"miroir"}),
    );
    let chemin = racine.join(format!("r05/{nom}.toml"));
    let texte = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(&chemin, format!("# Profil de recette\n{texte}{suite}")).unwrap();
}

fn taches(s: &mut Serveur) -> Vec<Value> {
    s.ok("syncrust_taches", json!({}))["taches"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn refus_sans_option_sauf_outils_purs() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    profil(&mut s, t.path(), "p1", PLANIF);
    for outil in [
        "syncrust_planifier",
        "syncrust_deplanifier",
        "syncrust_taches",
        "syncrust_tache_executer",
        "syncrust_taches_nettoyer",
    ] {
        let e = s.err(
            outil,
            json!({"profil":"r05/p1.toml","modification":"heure"}),
        );
        assert!(e.contains("--autoriser-planificateur"), "{outil} : {e}");
    }
    let x = s.ok("syncrust_tache_xml", json!({"profil":"r05/p1.toml"}))["xml"]
        .as_str()
        .unwrap()
        .to_string();
    for morceau in [
        "<ScheduleByWeek><DaysOfWeek><Monday /><Thursday /></DaysOfWeek>",
        "<StartBoundary>2030-01-07T21:30:00</StartBoundary>",
        "<LogonType>InteractiveToken</LogonType>",
        "<ExecutionTimeLimit>PT45M</ExecutionTimeLimit>",
        "<UserId>&lt;utilisateur&gt;</UserId>",
        "--executer &quot;r05/p1.toml&quot; --declencheur planificateur",
        "--racine &quot;.&quot;",
    ] {
        assert!(x.contains(morceau), "absent : {morceau}\n{x}");
    }
    // Le profil n'a pas été modifié (pas d'id ajouté par le XML).
    let texte = std::fs::read_to_string(t.path().join("r05/p1.toml")).unwrap();
    assert!(texte.starts_with("# Profil de recette"));
}

#[test]
fn cycle_complet_diagnostic_et_confinement() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    let mut s = Serveur::lancer(r, &["--autoriser-planificateur"]);
    profil(&mut s, r, "p1", PLANIF);
    // P9 : mot_de_passe refusé.
    let e = s.err(
        "syncrust_planifier",
        json!({"profil":"r05/p1.toml","compte":"mot_de_passe"}),
    );
    assert!(e.contains("non disponible par MCP"), "{e}");
    // Un dossier demandé est ignoré : toujours \SyncRust\Tests.
    let v = s.ok(
        "syncrust_planifier",
        json!({"profil":"r05/p1.toml","dossier":"\\Autre"}),
    );
    assert_eq!(v["id_ajoute"], json!(true));
    let id = v["id"].as_str().unwrap().to_string();
    let tache = v["tache"].as_str().unwrap().to_string();
    assert_eq!(tache, format!(r"\SyncRust\Tests\p1 ({})", &id[..8]));
    assert_eq!(v["etat"], json!("ok"));
    assert_eq!(v["prochaine_execution"], json!("2030-01-07T21:30:00"));
    // P7 : id en tête, commentaire conservé.
    let texte = std::fs::read_to_string(r.join("r05/p1.toml")).unwrap();
    assert!(
        texte.starts_with(&format!("id = \"{id}\"\n# Profil de recette\n")),
        "{texte}"
    );
    // Replanifier : même tâche, pas de nouvel id.
    let v2 = s.ok("syncrust_planifier", json!({"profil":"r05/p1.toml"}));
    assert_eq!(v2["id_ajoute"], json!(false));
    assert_eq!(v2["tache"], json!(tache));
    let l = taches(&mut s);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0]["etat"], json!("ok"));
    assert_eq!(l[0]["profil"], json!("r05/p1.toml"));

    // Exécution par la tâche (simulée) : même chemin que --executer.
    std::fs::create_dir_all(r.join("r05/p1/g")).unwrap();
    std::fs::write(r.join("r05/p1/g/x.txt"), "x").unwrap();
    let x = s.ok(
        "syncrust_tache_executer",
        json!({"profil":"r05/p1.toml","attendre_s":5}),
    );
    assert_eq!(x["dernier_resultat"], json!(0), "{x}");
    assert_eq!(x["termine"], json!(true));
    assert!(r.join("r05/p1/d/x.txt").is_file());
    let journaux: Vec<String> = std::fs::read_dir(r.join("r05/journaux"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("p1_") && n.ends_with(".jsonl"))
        .collect();
    assert_eq!(journaux.len(), 1);
    let j = std::fs::read_to_string(r.join("r05/journaux").join(&journaux[0])).unwrap();
    assert!(
        j.lines()
            .next()
            .unwrap()
            .contains(r#""declencheur":{"type":"planificateur"}"#),
        "{j}"
    );
    // Historique réel du profil : pas d'exécution manquée.
    assert!(r
        .join(format!("data/planif/historique/{id}.jsonl"))
        .is_file());

    // P15 : la tâche applique le confinement du serveur (programmes refusés).
    let chemin = r.join("r05/p1.toml");
    let avant = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(
        &chemin,
        avant.replace(
            "\n[planification]",
            "\n[programme_avant]\ncommande = \"cmd\"\n\n[planification]",
        ),
    )
    .unwrap();
    let x = s.ok(
        "syncrust_tache_executer",
        json!({"profil":"r05/p1.toml","attendre_s":5}),
    );
    assert_eq!(x["dernier_resultat"], json!(2), "{x}");
    let refus = std::fs::read_dir(r.join("r05/journaux"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .any(|t| t.contains("--autoriser-programmes"));
    assert!(refus, "journal du refus des programmes");
    std::fs::write(&chemin, &avant).unwrap();

    // Diagnostic : modifiée, ok après replanification, désactivée.
    s.ok(
        "syncrust_tache_modifier_externe",
        json!({"profil":"r05/p1.toml","modification":"heure"}),
    );
    let l = taches(&mut s);
    assert_eq!(l[0]["etat"], json!("modifiee"));
    assert_eq!(l[0]["champs"], json!(["declencheur"]));
    s.ok("syncrust_planifier", json!({"profil":"r05/p1.toml"}));
    assert_eq!(taches(&mut s)[0]["etat"], json!("ok"));
    s.ok(
        "syncrust_tache_modifier_externe",
        json!({"profil":"r05/p1.toml","modification":"action"}),
    );
    let l = taches(&mut s);
    assert_eq!(l[0]["etat"], json!("modifiee"));
    assert_eq!(l[0]["champs"], json!(["action"]));
    s.ok("syncrust_planifier", json!({"profil":"r05/p1.toml"}));
    s.ok(
        "syncrust_tache_modifier_externe",
        json!({"profil":"r05/p1.toml","modification":"desactiver"}),
    );
    assert_eq!(taches(&mut s)[0]["etat"], json!("desactivee"));
    // À mettre à jour : jours changés dans le profil.
    std::fs::write(
        &chemin,
        avant.replace("jours = [\"lun\", \"jeu\"]", "jours = [\"mar\"]"),
    )
    .unwrap();
    assert_eq!(taches(&mut s)[0]["etat"], json!("a_mettre_a_jour"));
    // Orpheline : profil supprimé.
    std::fs::remove_file(&chemin).unwrap();
    let l = taches(&mut s);
    assert_eq!(l[0]["etat"], json!("orpheline"));
    // Les sorties ne citent jamais la racine absolue.
    let brut = serde_json::to_string(&l).unwrap();
    assert!(!brut.contains(&r.to_string_lossy().to_string()));
    std::fs::write(&chemin, &avant).unwrap();

    // Déplanifier puis nettoyer.
    assert_eq!(
        s.ok("syncrust_deplanifier", json!({"profil":"r05/p1.toml"}))["supprimees"],
        json!([tache])
    );
    assert!(taches(&mut s).is_empty());
    s.ok("syncrust_planifier", json!({"profil":"r05/p1.toml"}));
    let n = s.ok("syncrust_taches_nettoyer", json!({}));
    assert_eq!(n["supprimees"].as_array().unwrap().len(), 1);
    assert!(taches(&mut s).is_empty());
}

#[test]
fn comptes_elevation_secrets_et_limite() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    let mut s = Serveur::lancer(r, &["--autoriser-planificateur"]);
    // Compte du profil mot_de_passe : refusé (P9).
    profil(
        &mut s,
        r,
        "mdp",
        &PLANIF.replace("duree_max_min = 30\n", "compte = \"mot_de_passe\"\n"),
    );
    let e = s.err("syncrust_planifier", json!({"profil":"r05/mdp.toml"}));
    assert!(e.contains("non disponible par MCP"), "{e}");
    // S4U accepté.
    profil(
        &mut s,
        r,
        "s4u",
        &PLANIF.replace("duree_max_min = 30\n", "compte = \"sans_mot_de_passe\"\n"),
    );
    s.ok("syncrust_planifier", json!({"profil":"r05/s4u.toml"}));
    let x = s.ok("syncrust_tache_xml", json!({"profil":"r05/s4u.toml"}));
    assert!(x["xml"]
        .as_str()
        .unwrap()
        .contains("<LogonType>S4U</LogonType>"));
    // Élévation : refusée.
    profil(
        &mut s,
        r,
        "elev",
        &format!("elevation = \"toujours\"\n{PLANIF}"),
    );
    let chemin = r.join("r05/elev.toml");
    // `elevation` doit précéder les sections : réécrit en tête.
    let texte = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(
        &chemin,
        format!(
            "elevation = \"toujours\"\n{}",
            texte.replace("elevation = \"toujours\"\n", "")
        ),
    )
    .unwrap();
    let e = s.err("syncrust_planifier", json!({"profil":"r05/elev.toml"}));
    assert!(e.contains("elevation"), "{e}");
    // P8 : secret cité et coffre à mot de passe maître.
    profil(&mut s, r, "sec", PLANIF);
    let chemin = r.join("r05/sec.toml");
    let texte = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(
        &chemin,
        format!(
            "{texte}\n[secrets]\nprotection = \"mot_de_passe\"\n\n[[notifications.webhook]]\n\
             url_coffre = \"hook\"\n"
        ),
    )
    .unwrap();
    let e = s.err("syncrust_planifier", json!({"profil":"r05/sec.toml"}));
    assert!(e.contains("mot de passe maître"), "{e}");
    assert!(
        !std::fs::read_to_string(&chemin)
            .unwrap()
            .starts_with("id ="),
        "refus avant toute modification du profil"
    );
    // une_fois passé : refus.
    profil(
        &mut s,
        r,
        "passe",
        "\n[planification]\ntype = \"une_fois\"\ndebut = \"2020-01-01T10:00\"\n",
    );
    assert!(s
        .err("syncrust_planifier", json!({"profil":"r05/passe.toml"}))
        .contains("passé"));
    // Au plus 10 tâches.
    for i in 0..9 {
        profil(&mut s, r, &format!("n{i}"), PLANIF);
        s.ok(
            "syncrust_planifier",
            json!({"profil":format!("r05/n{i}.toml")}),
        );
    }
    assert_eq!(taches(&mut s).len(), 10);
    profil(&mut s, r, "n9", PLANIF);
    let e = s.err("syncrust_planifier", json!({"profil":"r05/n9.toml"}));
    assert!(e.contains("au plus 10"), "{e}");
    // Une tâche existante peut toujours être remplacée.
    s.ok("syncrust_planifier", json!({"profil":"r05/n0.toml"}));
    s.ok("syncrust_taches_nettoyer", json!({}));
}

#[test]
fn executions_manquees_r17() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    let mut s = Serveur::lancer(r, &[]);
    let id = "m1-0000-0000";
    profil(
        &mut s,
        r,
        "m1",
        "\n[planification]\ntype = \"quotidien\"\ndebut = \"2026-12-01T10:00\"\n",
    );
    let chemin = r.join("r05/m1.toml");
    let texte = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(&chemin, format!("id = \"{id}\"\n{texte}")).unwrap();
    let local = |t: &str| {
        use chrono::TimeZone;
        chrono::Local
            .from_local_datetime(
                &chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").unwrap(),
            )
            .earliest()
            .unwrap()
            .to_rfc3339()
    };
    let h = r.join("data/planif/historique");
    std::fs::create_dir_all(&h).unwrap();
    std::fs::write(
        h.join(format!("{id}.jsonl")),
        format!(
            "{}\n{}\n",
            json!({"debut":local("2026-12-02T10:05"),"code":0,"declencheur":{"type":"planificateur"},"simulation":false}),
            json!({"debut":local("2026-12-03T10:00"),"code":0,"declencheur":{"type":"planificateur"},"simulation":true}),
        ),
    )
    .unwrap();
    let v = s.ok(
        "syncrust_executions_manquees",
        json!({"profil":"r05/m1.toml","maintenant":"2026-12-04T10:13"}),
    );
    assert_eq!(
        v["manquees"],
        json!(["2026-12-03T10:00", "2026-12-04T10:00"]),
        "{v}"
    );
    assert_eq!(v["base"], json!("historique"));
    let v = s.ok(
        "syncrust_executions_manquees",
        json!({"profil":"r05/m1.toml","maintenant":"2026-12-04T10:11"}),
    );
    assert_eq!(v["manquees"], json!(["2026-12-03T10:00"]));
    let v = s.ok(
        "syncrust_executions_manquees",
        json!({"profil":"r05/m1.toml","maintenant":"2026-12-04T10:13","depuis":"2026-11-30T00:00"}),
    );
    assert_eq!(
        v["manquees"],
        json!(["2026-12-01T10:00", "2026-12-03T10:00", "2026-12-04T10:00"])
    );
}

#[test]
fn mode_executer_applique_le_confinement() {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    {
        let mut s = Serveur::lancer(r, &[]);
        profil(&mut s, r, "p1", PLANIF);
    }
    std::fs::create_dir_all(r.join("r05/p1/g")).unwrap();
    std::fs::write(r.join("r05/p1/g/a.txt"), "a").unwrap();
    let lancer = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(r)
            .args(options)
            .args([
                "--executer",
                "r05/p1.toml",
                "--declencheur",
                "planificateur",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let o = lancer(&[]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(r.join("r05/p1/d/a.txt").is_file());
    // Programme « avant » : refusé sans --autoriser-programmes (code 2,
    // journal écrit), accepté avec.
    let chemin = r.join("r05/p1.toml");
    let texte = std::fs::read_to_string(&chemin).unwrap();
    std::fs::write(
        &chemin,
        texte.replace(
            "\n[planification]",
            "\n[programme_avant]\ncommande = \"true\"\n\n[planification]",
        ),
    )
    .unwrap();
    let o = lancer(&[]);
    assert_eq!(o.status.code(), Some(2));
    let erreur = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(erreur.contains("--autoriser-programmes"), "{erreur}");
    assert!(
        !erreur.contains(&r.to_string_lossy().to_string()),
        "racine absolue jamais citée"
    );
    // Profil hors de la racine : refusé.
    let o = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
        .arg("--racine")
        .arg(r)
        .args(["--executer", "../ailleurs.toml"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}
