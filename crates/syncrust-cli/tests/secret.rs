//! `syncrust secret` : ajouter, lister, supprimer ; deux protections ; aucune
//! valeur n'est jamais affichée ni écrite en clair.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const MOT_DE_PASSE: &str = "Zq7-tres-secret-unique";
const MAITRE: &str = "maitre-Kj4-unique";

/// Lance `syncrust secret …` avec `entree` sur l'entrée standard et `env` en plus.
fn secret(args: &[&str], entree: &str, env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_syncrust"));
    cmd.arg("secret")
        .args(args)
        .env_remove("SYNCRUST_MOT_DE_PASSE_MAITRE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut enfant = cmd.spawn().unwrap();
    enfant
        .stdin
        .take()
        .unwrap()
        .write_all(entree.as_bytes())
        .unwrap();
    enfant.wait_with_output().unwrap()
}

fn texte(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn tout_le_dossier(d: &Path) -> Vec<u8> {
    let mut tout = Vec::new();
    for e in fs::read_dir(d).unwrap().flatten() {
        tout.extend(fs::read(e.path()).unwrap());
    }
    tout
}

fn contient(octets: &[u8], motif: &str) -> bool {
    octets.windows(motif.len()).any(|w| w == motif.as_bytes())
}

#[test]
fn ajouter_lister_supprimer_en_mode_fichier_cle() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("secrets");
    let dossier = d.to_str().unwrap();

    // Liste vide : rien n'est créé.
    let o = secret(&["lister", "--dossier", dossier], "", &[]);
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(texte(&o).contains("Aucun secret"));
    assert!(!d.exists());

    let o = secret(
        &[
            "ajouter",
            "nas",
            "--utilisateur",
            "DOM\\alice",
            "--dossier",
            dossier,
        ],
        &format!("{MOT_DE_PASSE}\n"),
        &[],
    );
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(texte(&o).contains("« nas » enregistré"));
    assert!(!texte(&o).contains(MOT_DE_PASSE));

    // `definir` : alias ; remplacement.
    let o = secret(
        &["definir", "nas", "--dossier", dossier],
        &format!("{MOT_DE_PASSE}\r\n"),
        &[],
    );
    assert!(texte(&o).contains("remplacé"), "{}", texte(&o));
    let o = secret(
        &["ajouter", "archive", "--dossier", dossier],
        "autre-mdp\n",
        &[],
    );
    assert_eq!(o.status.code(), Some(0));

    let o = secret(&["lister", "--dossier", dossier], "", &[]);
    let sortie = texte(&o);
    assert_eq!(sortie.lines().collect::<Vec<_>>(), ["archive", "nas"]);
    assert!(!sortie.contains(MOT_DE_PASSE) && !sortie.contains("alice"));

    // Aucun fichier ne contient le mot de passe en clair.
    let tout = tout_le_dossier(&d);
    assert!(!contient(&tout, MOT_DE_PASSE) && !contient(&tout, "autre-mdp"));
    assert!(d.join("coffre.cle").exists() && d.join("coffre.toml").exists());

    let o = secret(&["supprimer", "nas", "--dossier", dossier], "", &[]);
    assert_eq!(o.status.code(), Some(0));
    let o = secret(&["supprimer", "nas", "--dossier", dossier], "", &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(texte(&o).contains("introuvable"));
    let o = secret(&["lister", "--dossier", dossier], "", &[]);
    assert_eq!(texte(&o).trim(), "archive");
}

#[test]
fn mot_de_passe_vide_ou_absent_refuse() {
    let t = tempfile::tempdir().unwrap();
    let dossier = t.path().join("s");
    let o = secret(
        &["ajouter", "x", "--dossier", dossier.to_str().unwrap()],
        "",
        &[],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(texte(&o).contains("aucun mot de passe"), "{}", texte(&o));
    assert!(!dossier.exists());
}

#[test]
fn mode_mot_de_passe_maitre_par_variable_d_environnement() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("s");
    let dossier = d.to_str().unwrap();
    let env = [("SYNCRUST_MOT_DE_PASSE_MAITRE", MAITRE)];

    let o = secret(
        &[
            "ajouter",
            "nas",
            "--protection",
            "mot-de-passe",
            "--dossier",
            dossier,
        ],
        &format!("{MOT_DE_PASSE}\n"),
        &env,
    );
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(d.join("coffre-maitre.toml").exists());
    assert!(
        !d.join("coffre.cle").exists(),
        "pas de fichier-clé en mode maître"
    );
    let tout = tout_le_dossier(&d);
    assert!(!contient(&tout, MOT_DE_PASSE) && !contient(&tout, MAITRE));

    // Avec le bon mot de passe maître.
    let o = secret(
        &[
            "lister",
            "--protection",
            "mot-de-passe",
            "--dossier",
            dossier,
        ],
        "",
        &env,
    );
    assert_eq!(texte(&o).trim(), "nas", "{}", texte(&o));

    // Sans la variable (non interactif) : message clair qui nomme la variable.
    let o = secret(
        &[
            "lister",
            "--protection",
            "mot-de-passe",
            "--dossier",
            dossier,
        ],
        "",
        &[],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        texte(&o).contains("SYNCRUST_MOT_DE_PASSE_MAITRE"),
        "{}",
        texte(&o)
    );

    // Mauvais mot de passe maître : erreur claire, sans fuite.
    let o = secret(
        &[
            "lister",
            "--protection",
            "mot-de-passe",
            "--dossier",
            dossier,
        ],
        "",
        &[("SYNCRUST_MOT_DE_PASSE_MAITRE", "mauvais-mdp")],
    );
    assert_eq!(o.status.code(), Some(2));
    let m = texte(&o);
    assert!(m.contains("mot de passe maître incorrect"), "{m}");
    assert!(!m.contains("mauvais-mdp") && !m.contains(MOT_DE_PASSE));
}

#[test]
fn protection_prise_dans_le_profil() {
    let t = tempfile::tempdir().unwrap();
    let profil = t.path().join("p.toml");
    fs::write(
        &profil,
        "nom = \"p\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n[secrets]\nprotection = \"mot_de_passe\"\n",
    )
    .unwrap();
    let d = t.path().join("s");
    let o = secret(
        &[
            "ajouter",
            "x",
            "--profil",
            profil.to_str().unwrap(),
            "--dossier",
            d.to_str().unwrap(),
        ],
        "mdp\n",
        &[("SYNCRUST_MOT_DE_PASSE_MAITRE", MAITRE)],
    );
    assert_eq!(o.status.code(), Some(0), "{}", texte(&o));
    assert!(d.join("coffre-maitre.toml").exists());

    // --profil et --protection s'excluent.
    let o = secret(
        &[
            "lister",
            "--profil",
            profil.to_str().unwrap(),
            "--protection",
            "fichier-cle",
        ],
        "",
        &[],
    );
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn coffre_altere_erreur_claire() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("s");
    let dossier = d.to_str().unwrap();
    secret(&["ajouter", "x", "--dossier", dossier], "mdp\n", &[]);
    fs::write(d.join("coffre.toml"), "pas un coffre").unwrap();
    let o = secret(&["lister", "--dossier", dossier], "", &[]);
    assert_eq!(o.status.code(), Some(2));
    assert!(texte(&o).contains("illisible ou altéré"), "{}", texte(&o));
}
