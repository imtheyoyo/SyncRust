//! Lot C v0.5 : `syncrust planifier` sans toucher au Planificateur réel
//! (aperçu XML, refus avant toute modification du profil).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const PLANIF: &str = "\n[planification]\ntype = \"hebdomadaire\"\ndebut = \"2030-01-07T21:30\"\n\
                      jours = [\"lun\", \"jeu\"]\n";

fn profil(dossier: &Path, suite: &str) -> std::path::PathBuf {
    let p = dossier.join("p.toml");
    fs::write(
        &p,
        format!(
            "# commentaire\nnom = \"Photos & co\"\ngauche = '{}'\ndroite = '{}'\nmode = \"miroir\"\n{suite}",
            dossier.join("g").display(),
            dossier.join("d").display()
        ),
    )
    .unwrap();
    p
}

fn syncrust(args: &[&str], p: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .args(args)
        .arg(p)
        .output()
        .unwrap()
}

#[test]
fn apercu_xml_sans_modifier_le_profil() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), PLANIF);
    let avant = fs::read_to_string(&p).unwrap();
    let o = syncrust(&["planifier", "--xml", "--compte", "sans_mot_de_passe"], &p);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let x = String::from_utf8_lossy(&o.stdout);
    assert!(x.contains("<LogonType>S4U</LogonType>"), "{x}");
    assert!(x.contains("profil « Photos &amp; co »"));
    assert!(x.contains("--declencheur planificateur"));
    assert_eq!(fs::read_to_string(&p).unwrap(), avant, "profil inchangé");
}

#[test]
fn refus_avant_toute_modification() {
    let t = tempfile::tempdir().unwrap();
    // Sans [planification].
    let p = profil(t.path(), "");
    let o = syncrust(&["planifier", "--oui"], &p);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("[planification]"));
    // une_fois dans le passé.
    let p = profil(
        t.path(),
        "\n[planification]\ntype = \"une_fois\"\ndebut = \"2020-01-01T10:00\"\n",
    );
    let o = syncrust(&["planifier", "--oui"], &p);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("passé"));
    // P8 : secret cité, coffre à mot de passe maître.
    let p = profil(
        t.path(),
        &format!(
            "{PLANIF}\n[secrets]\nprotection = \"mot_de_passe\"\n\n[[notifications.webhook]]\n\
             url_coffre = \"hook\"\n"
        ),
    );
    let o = syncrust(&["planifier", "--oui"], &p);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("mot de passe maître"));
    assert!(fs::read_to_string(&p).unwrap().starts_with("# commentaire"));
}

/// Hors Windows, le Planificateur est absent : l'erreur arrive avant
/// l'insertion de l'identifiant (le profil n'est jamais modifié pour rien).
#[cfg(not(windows))]
#[test]
fn hors_windows_profil_intact() {
    let t = tempfile::tempdir().unwrap();
    let p = profil(t.path(), PLANIF);
    for args in [
        vec!["planifier", "--oui"],
        vec!["deplanifier"],
        vec!["taches", "executer"],
    ] {
        let o = syncrust(&args, &p);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
    assert!(fs::read_to_string(&p).unwrap().starts_with("# commentaire"));
    let o = Command::new(env!("CARGO_BIN_EXE_syncrust"))
        .arg("taches")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("Windows"));
}
