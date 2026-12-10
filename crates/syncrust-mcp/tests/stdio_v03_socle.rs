//! Lot 0 v0.3 : confinement MCP des nouveaux champs et de `syncrust_supprimer`.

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

#[cfg(unix)]
#[test]
fn supprimer_un_lien_ne_touche_pas_a_sa_cible() {
    let t = tempfile::tempdir().unwrap();
    let racine = t.path().canonicalize().unwrap();
    let dehors = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(racine.join("g")).unwrap();
    std::fs::write(racine.join("g/f.txt"), "f").unwrap();
    std::fs::create_dir_all(racine.join("d")).unwrap();
    std::os::unix::fs::symlink(racine.join("g"), racine.join("d/lien")).unwrap();
    std::fs::write(dehors.path().join("secret.txt"), "s").unwrap();
    std::os::unix::fs::symlink(dehors.path(), racine.join("d/lien_dehors")).unwrap();
    std::os::unix::fs::symlink(racine.join("g/f.txt"), racine.join("d/lien_fichier")).unwrap();
    let mut s = Serveur::lancer(&racine, &[]);
    for lien in ["d/lien", "d/lien_dehors", "d/lien_fichier"] {
        s.outil("syncrust_supprimer", json!({"chemin": lien}))
            .unwrap();
        assert!(
            std::fs::symlink_metadata(racine.join(lien)).is_err(),
            "{lien}"
        );
    }
    assert!(
        racine.join("g/f.txt").exists(),
        "la cible dans la racine est intacte"
    );
    assert!(
        dehors.path().join("secret.txt").exists(),
        "la cible hors racine est intacte"
    );
    // Un chemin qui traverse un lien sortant de la racine reste refusé.
    std::os::unix::fs::symlink(dehors.path(), racine.join("d/passage")).unwrap();
    assert!(s
        .outil(
            "syncrust_supprimer",
            json!({"chemin":"d/passage/secret.txt"})
        )
        .is_err());
    assert!(dehors.path().join("secret.txt").exists());
    // La racine elle-même ne se supprime pas.
    assert!(s
        .outil("syncrust_supprimer", json!({"chemin":"."}))
        .is_err());
    assert!(s
        .outil(
            "syncrust_supprimer",
            json!({"chemin": racine.to_str().unwrap()})
        )
        .is_err());
    assert!(racine.exists());
    // Un dossier ordinaire se supprime toujours récursivement.
    s.outil("syncrust_supprimer", json!({"chemin":"g"}))
        .unwrap();
    assert!(!racine.join("g").exists());
}

#[test]
fn chemins_reseau_refuses_sauf_prefixe_declare() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let e = s
        .profil("p/a.toml", "g", "\\\\nas\\save\\d", json!({}))
        .unwrap_err();
    assert!(e.contains("--racine-reseau"), "{e}");
    assert!(!e.contains("nas"), "le chemin n'est pas cité : {e}");
    drop(s);

    let mut s = Serveur::lancer(t.path(), &["--racine-reseau", "\\\\NAS\\Save"]);
    // Sous le préfixe (sans casse, séparateurs mixtes) : accepté.
    s.profil("p/a.toml", "g", "\\\\nas\\save\\d", json!({}))
        .unwrap();
    s.profil("p/b.toml", "g", "//nas/SAVE", json!({})).unwrap();
    // Autre partage, autre hôte, remontée : refusés.
    for refus in [
        "\\\\nas\\autre\\d",
        "\\\\autre\\save\\d",
        "\\\\nas\\save\\..\\autre\\d",
        "\\\\nas\\save2\\d",
    ] {
        assert!(
            s.profil("p/c.toml", "g", refus, json!({})).is_err(),
            "{refus}"
        );
    }
    // Une section reseau n'a de sens que sur un partage autorisé.
    assert!(s
        .profil(
            "p/d.toml",
            "g",
            "d",
            json!({"reseau":{"droite":{"identifiant":"x"}}})
        )
        .is_err());
    s.profil(
        "p/e.toml",
        "g",
        "\\\\nas\\save\\d",
        json!({"reseau":{"droite":{"identifiant":"x"}}}),
    )
    .unwrap();
}

#[test]
fn racine_reseau_invalide_arrete_le_serveur() {
    let t = tempfile::tempdir().unwrap();
    for args in [vec!["--racine-reseau", "C:\\x"], vec!["--racine-reseau"]] {
        let sortie = Command::new(env!("CARGO_BIN_EXE_syncrust-mcp"))
            .arg("--racine")
            .arg(t.path())
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(sortie.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn vss_refuse_sans_l_option() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    for mode in ["si_verrouille", "toujours"] {
        let e = s
            .profil("p/v.toml", "g", "d", json!({"verrous":{"vss":mode}}))
            .unwrap_err();
        assert!(e.contains("--autoriser-vss"), "{e}");
    }
    s.profil(
        "p/ok.toml",
        "g",
        "d",
        json!({"verrous":{"vss":"non","essais":2}}),
    )
    .unwrap();
    drop(s);
    let mut s = Serveur::lancer(t.path(), &["--autoriser-vss"]);
    s.profil(
        "p/v.toml",
        "g",
        "d",
        json!({"verrous":{"vss":"si_verrouille"}}),
    )
    .unwrap();
}

#[test]
fn profil_incoherent_et_nom_d_archive_refuses() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let e = s
        .outil(
            "syncrust_creer_profil",
            json!({"profil":"p/a.toml","gauche":"g","droite":"d","mode":"synchro",
                   "options":{"compression":{"mode":"unique"}}}),
        )
        .unwrap_err();
    assert!(e.contains("synchro"), "{e}");
    for nom in ["../evasion.zip", "a/b.zip", "..", "%HOME%.zip"] {
        let r = s.profil(
            "p/b.toml",
            "g",
            "d",
            json!({"compression":{"mode":"unique","nom_archive":nom}}),
        );
        assert!(r.is_err(), "{nom}");
    }
    // Profil v0.3 cohérent : accepté (la compression n'est pas encore active
    // dans le moteur, mais le profil est valide).
    s.profil(
        "p/c.toml",
        "g",
        "d",
        json!({"compression":{"mode":"unique","nom_archive":"%PROFILENAME%.zip"}}),
    )
    .unwrap();
}

#[test]
fn plan_signale_les_nouvelles_options_sans_rien_ecrire() {
    let t = tempfile::tempdir().unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    s.outil(
        "syncrust_ecrire_fichier",
        json!({"chemin":"g/a.txt","contenu":"a"}),
    )
    .unwrap();
    s.profil(
        "p/a.toml",
        "g",
        "d",
        json!({"liens":{"fichiers":"ignorer"}}),
    )
    .unwrap();
    let plan = s
        .outil("syncrust_plan", json!({"profil":"p/a.toml"}))
        .unwrap();
    assert_eq!(plan["actions"][0]["action"], "copier_g_vers_d");
    assert!(!t.path().join("d").exists());
}

#[test]
fn creer_profil_et_plan_renvoient_les_champs_inconnus() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("g")).unwrap();
    std::fs::create_dir_all(t.path().join("d")).unwrap();
    let mut s = Serveur::lancer(t.path(), &[]);
    let r = s
        .profil("p.toml", "g", "d", json!({"liens":{"traitement":"suivre"}}))
        .unwrap();
    assert_eq!(
        r["avertissements"],
        json!(["profil : champ inconnu ignoré : liens.traitement"])
    );
    // Profil valide : aucun avertissement.
    let r = s
        .profil(
            "q.toml",
            "g",
            "d",
            json!({"liens":{"liens_physiques":false}}),
        )
        .unwrap();
    assert_eq!(r["avertissements"], json!([]));
    // Faute écrite directement dans le fichier : le plan la renvoie.
    let texte = std::fs::read_to_string(t.path().join("q.toml")).unwrap();
    std::fs::write(t.path().join("q.toml"), format!("bidule = 1\n{texte}")).unwrap();
    let r = s
        .outil("syncrust_plan", json!({"profil":"q.toml"}))
        .unwrap();
    assert_eq!(
        r["avertissements"],
        json!(["profil : champ inconnu ignoré : bidule"])
    );
}
