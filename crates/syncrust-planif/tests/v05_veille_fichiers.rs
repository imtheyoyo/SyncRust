//! Lot F : source `notify` réelle (Linux ici, Windows en CI) et chargement
//! des profils de la veille.

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use syncrust_core::{CleProfil, CoteProfil, Profil, VerrouProfil};
use syncrust_planif::veille::fichiers::{cibles_fichiers, SourceFichiers};
use syncrust_planif::veille::pilote::{charger_fichiers, charger_profil, fichiers_des_motifs};
use syncrust_planif::{Evenement, SourceEvenements};

fn ecrire_profil(dossier: &Path, nom: &str, suite: &str) -> std::path::PathBuf {
    let g = dossier.join(format!("{nom}_g"));
    fs::create_dir_all(&g).unwrap();
    let p = dossier.join(format!("{nom}.toml"));
    fs::write(
        &p,
        format!(
            "nom = \"{nom}\"\ngauche = '{}'\ndroite = '{}'\nmode = \"sauvegarde\"\n{suite}",
            g.display(),
            dossier.join(format!("{nom}_d")).display()
        ),
    )
    .unwrap();
    p
}

#[test]
fn notify_signale_un_changement_et_ignore_les_temporaires() {
    let t = tempfile::tempdir().unwrap();
    let chemin = ecrire_profil(
        t.path(),
        "f",
        "[[declencheurs]]\ntype = \"fichiers\"\ncalme_s = 2\n",
    );
    let p = Profil::charger(&chemin).unwrap();
    let cle = VerrouProfil::cle(&p, Some(&chemin));
    let cibles = cibles_fichiers(&[(cle.clone(), &p, chemin.clone())]);
    assert_eq!(cibles.len(), 1);
    assert_eq!(cibles[0].cote, CoteProfil::Gauche);
    let (envoi, reception) = mpsc::channel();
    let mut s = SourceFichiers::nouvelle(cibles);
    s.demarrer(envoi).unwrap();
    assert_eq!(s.surveilles(), 1);
    let g = t.path().join("f_g");
    // Temporaire de copie : ignoré.
    fs::write(g.join("a.txt.syncrust.tmp"), "x").unwrap();
    assert!(reception.recv_timeout(Duration::from_millis(500)).is_err());
    fs::write(g.join("a.txt"), "x").unwrap();
    let e = reception.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        e,
        Evenement::Fichier {
            profil: cle,
            cote: CoteProfil::Gauche
        }
    );
    s.arreter();
}

#[test]
fn motifs_chargement_et_refus_p8() {
    let t = tempfile::tempdir().unwrap();
    let profils = t.path().join("profils");
    fs::create_dir_all(&profils).unwrap();
    ecrire_profil(&profils, "a", "");
    ecrire_profil(&profils, "b", "");
    fs::write(profils.join("notes.txt"), "x").unwrap();
    fs::write(profils.join("casse.toml"), "nom = [").unwrap();
    // Coffre à mot de passe maître + secret cité : refusé (P8).
    ecrire_profil(
        &profils,
        "secret",
        "[secrets]\nprotection = \"mot_de_passe\"\n[reseau.gauche]\nidentifiant = \"partage\"\n",
    );
    let f = fichiers_des_motifs(
        t.path(),
        &[r"profils\*.toml".to_string(), "profils/a.toml".to_string()],
    );
    let noms: Vec<_> = f
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(noms, ["a.toml", "b.toml", "casse.toml", "secret.toml"]);
    let c = charger_fichiers(&f, &|p: &Path| charger_profil(p, None));
    assert_eq!(c.profils.len(), 2);
    assert_eq!(c.invalides.len(), 2);
    let secret = c
        .invalides
        .iter()
        .find(|i| i.chemin.ends_with("secret.toml"))
        .unwrap();
    assert!(
        secret.erreur.contains("mot de passe maître"),
        "{}",
        secret.erreur
    );
    assert_eq!(c.signature.len(), 4);
    assert_ne!(c.profils[0].cle, CleProfil::depuis_id("a"));
}
