//! Lot C : coffre de secrets (deux protections), intégration avec le moteur
//! (secret introuvable avant toute action, mot de passe jamais écrit), variable
//! du mot de passe maître retirée de l'environnement des programmes.

use std::fs;
use std::path::Path;
use syncrust_core::secrets::{
    mot_de_passe_maitre_env, ParametresKdf, FICHIER_CLE, FICHIER_COFFRE, FICHIER_COFFRE_MAITRE,
    VARIABLE_MOT_DE_PASSE_MAITRE,
};
#[cfg(unix)]
use syncrust_core::Programme;
use syncrust_core::{
    lancer_avec_options, Coffre, ConnexionReseau, Erreur, Mode, OptionsLancement, Profil,
    Protection, Secret,
};
use zeroize::Zeroizing;

const RAPIDE: ParametresKdf = ParametresKdf {
    m_kib: 8,
    t: 1,
    p: 1,
};

fn mdp(t: &str) -> Protection {
    Protection::MotDePasse(Zeroizing::new(t.to_string()))
}

/// Tout le contenu (noms et octets) d'un dossier, pour y chercher un texte.
fn tout_lire(dossier: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    let mut pile = vec![dossier.to_path_buf()];
    while let Some(d) = pile.pop() {
        for e in fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                pile.push(p);
            } else {
                v.push((p.display().to_string(), fs::read(&p).unwrap()));
            }
        }
    }
    v
}

fn contient(octets: &[u8], motif: &str) -> bool {
    let m = motif.as_bytes();
    octets.windows(m.len()).any(|w| w == m)
}

#[test]
fn mot_de_passe_absent_des_fichiers_du_coffre_dans_les_deux_modes() {
    let tmp = tempfile::tempdir().unwrap();
    for (sous, protection) in [
        ("cle", Protection::FichierCle),
        ("maitre", mdp("maitre-xyz")),
    ] {
        let dossier = tmp.path().join(sous);
        let mut c = Coffre::ouvrir_avec(&dossier, protection, RAPIDE).unwrap();
        c.definir("nas", Secret::nouveau("alice", "Zx9-mot-de-passe-unique"))
            .unwrap();
        for (nom, octets) in tout_lire(&dossier) {
            assert!(!contient(&octets, "Zx9-mot-de-passe-unique"), "{nom}");
            assert!(!contient(&octets, "maitre-xyz"), "{nom}");
            // Le nom d'utilisateur n'est pas en clair non plus.
            assert!(!contient(&octets, "alice"), "{nom}");
        }
    }
}

#[test]
fn coffre_portable_apres_copie_de_data() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("data").join("secrets");
    let mut c = Coffre::ouvrir(&source, Protection::FichierCle).unwrap();
    c.definir("nas", Secret::nouveau("alice", "pw-portable"))
        .unwrap();
    let copie = tmp.path().join("cle-usb").join("data").join("secrets");
    fs::create_dir_all(&copie).unwrap();
    for f in [FICHIER_CLE, FICHIER_COFFRE] {
        fs::copy(source.join(f), copie.join(f)).unwrap();
    }
    let relu = Coffre::ouvrir(&copie, Protection::FichierCle).unwrap();
    assert_eq!(relu.lire("nas").unwrap().mot_de_passe(), "pw-portable");
    // Sans le fichier-clé, le coffre copié seul est inutilisable (erreur claire).
    fs::remove_file(copie.join(FICHIER_CLE)).unwrap();
    let e = Coffre::ouvrir(&copie, Protection::FichierCle)
        .unwrap_err()
        .to_string();
    assert!(e.contains("fichier-clé introuvable"), "{e}");
}

#[test]
fn deux_modes_coexistent_dans_le_meme_dossier() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let mut a = Coffre::ouvrir(d, Protection::FichierCle).unwrap();
    a.definir("a", Secret::nouveau("u", "p-a")).unwrap();
    let mut b = Coffre::ouvrir_avec(d, mdp("m"), RAPIDE).unwrap();
    b.definir("b", Secret::nouveau("u", "p-b")).unwrap();
    assert!(d.join(FICHIER_COFFRE).exists() && d.join(FICHIER_COFFRE_MAITRE).exists());
    assert_eq!(
        Coffre::ouvrir(d, Protection::FichierCle).unwrap().noms(),
        ["a"]
    );
    assert_eq!(Coffre::ouvrir(d, mdp("m")).unwrap().noms(), ["b"]);
}

#[test]
fn parametres_argon2_par_defaut_utilisables() {
    // Un seul essai avec les vrais paramètres (64 Mio, 3 passes).
    let d = ParametresKdf::default();
    assert_eq!((d.m_kib, d.t, d.p), (65_536, 3, 1));
    let tmp = tempfile::tempdir().unwrap();
    let mut c = Coffre::ouvrir(tmp.path(), mdp("maitre")).unwrap();
    c.definir("n", Secret::nouveau("u", "p")).unwrap();
    let texte = fs::read_to_string(tmp.path().join(FICHIER_COFFRE_MAITRE)).unwrap();
    assert!(
        texte.contains("m_kib = 65536") && texte.contains("t = 3"),
        "{texte}"
    );
    assert_eq!(
        Coffre::ouvrir(tmp.path(), mdp("maitre")).unwrap().noms(),
        ["n"]
    );
    assert!(Coffre::ouvrir(tmp.path(), mdp("autre")).is_err());
}

#[test]
fn variable_du_mot_de_passe_maitre() {
    // Seul test du fichier qui touche cette variable d'environnement.
    std::env::remove_var(VARIABLE_MOT_DE_PASSE_MAITRE);
    assert!(mot_de_passe_maitre_env().is_none());
    std::env::set_var(VARIABLE_MOT_DE_PASSE_MAITRE, "");
    assert!(mot_de_passe_maitre_env().is_none(), "vide = absent");
    std::env::set_var(VARIABLE_MOT_DE_PASSE_MAITRE, "depuis-l-env");
    assert_eq!(mot_de_passe_maitre_env().unwrap().as_str(), "depuis-l-env");
    std::env::remove_var(VARIABLE_MOT_DE_PASSE_MAITRE);
    assert_eq!(VARIABLE_MOT_DE_PASSE_MAITRE, "SYNCRUST_MOT_DE_PASSE_MAITRE");
}

fn profil_reseau(tmp: &Path, secret: &str) -> Profil {
    let g = tmp.join("g");
    fs::create_dir_all(&g).unwrap();
    let mut p = Profil::nouveau("essai", &g, "\\\\srv\\partage\\d", Mode::Sauvegarde);
    p.dossier_etat = Some(tmp.join("etat"));
    p.reseau.droite = Some(ConnexionReseau {
        identifiant: secret.into(),
        ..Default::default()
    });
    p
}

fn journaux_en_texte(dossier: &Path) -> String {
    tout_lire(dossier)
        .into_iter()
        .map(|(_, o)| String::from_utf8_lossy(&o).into_owned())
        .collect()
}

#[test]
fn secret_introuvable_erreur_claire_journal_sans_fuite() {
    let tmp = tempfile::tempdir().unwrap();
    let journaux = tmp.path().join("journaux");
    let mut c = Coffre::en_memoire();
    c.definir("autre", Secret::nouveau("u", "pw-de-l-autre"))
        .unwrap();
    let p = profil_reseau(tmp.path(), "absent");
    let o = OptionsLancement {
        coffre: Some(std::sync::Arc::new(c)),
        ..Default::default()
    };
    let e = lancer_avec_options(&p, true, &journaux, &o).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e:?}");
    let m = e.to_string();
    assert!(m.contains("absent") && m.contains("introuvable"), "{m}");
    assert!(!m.contains("pw-de-l-autre"));
    // Le journal d'échec existe et ne contient aucun mot de passe.
    let j = journaux_en_texte(&journaux);
    assert!(
        j.contains("introuvable") && !j.contains("pw-de-l-autre"),
        "{j}"
    );
}

#[cfg(unix)]
#[test]
fn secret_introuvable_arrete_avant_le_programme_avant() {
    let tmp = tempfile::tempdir().unwrap();
    let temoin = tmp.path().join("temoin");
    let mut p = profil_reseau(tmp.path(), "absent");
    p.programme_avant = Some(Programme {
        commande: "touch".into(),
        arguments: vec![temoin.display().to_string()],
        ..Programme::default()
    });
    let o = OptionsLancement {
        coffre: Some(std::sync::Arc::new(Coffre::en_memoire())),
        ..Default::default()
    };
    let e = lancer_avec_options(&p, false, &tmp.path().join("journaux"), &o).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e:?}");
    assert!(
        !temoin.exists(),
        "le programme « avant » ne doit pas avoir tourné"
    );
}

#[cfg(unix)]
#[test]
fn mot_de_passe_maitre_absent_de_l_environnement_des_programmes() {
    use std::collections::BTreeMap;
    use syncrust_core::{lancer_programme_avec_env, Journal};
    let tmp = tempfile::tempdir().unwrap();
    let temoin = tmp.path().join("temoin");
    let prog = Programme {
        commande: "sh".into(),
        arguments: vec![
            "-c".into(),
            format!(
                "if [ -z \"${{SYNCRUST_MOT_DE_PASSE_MAITRE+x}}\" ] && [ -z \"${{SYNCRUST_MOT_DE_PASSE+x}}\" ] \
                 && [ \"$AUTRE\" = ok ]; then touch '{}'; fi",
                temoin.display()
            ),
        ],
        ..Programme::default()
    };
    let mut env = BTreeMap::new();
    env.insert(
        VARIABLE_MOT_DE_PASSE_MAITRE.to_string(),
        "secret".to_string(),
    );
    env.insert("SYNCRUST_MOT_DE_PASSE".to_string(), "secret".to_string());
    env.insert("AUTRE".to_string(), "ok".to_string());
    let mut j = Journal::new();
    lancer_programme_avec_env(&prog, &env, &mut j);
    assert!(
        temoin.exists(),
        "variables présentes dans le programme : {}",
        j.contenu()
    );
}
