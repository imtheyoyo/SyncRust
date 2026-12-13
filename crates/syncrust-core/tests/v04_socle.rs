//! Lot 0 v0.4 : socle (branche distante du moteur, compatibilité v0.3).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use syncrust_core::distant::memoire::{EmplacementMemoire, FabriqueMemoire};
use syncrust_core::{
    calculer_plan, lancer_avec_options, Coffre, Erreur, Mode, OptionsDistant, OptionsLancement,
    PrefixeDistant, Profil, Secret,
};

fn journaux(dossier: &Path) -> Vec<String> {
    fs::read_dir(dossier)
        .map(|d| {
            d.map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                .map(|p| fs::read_to_string(p).unwrap())
                .collect()
        })
        .unwrap_or_default()
}

/// Liste récursive (chemins relatifs) d'un dossier.
fn contenu(racine: &Path) -> Vec<String> {
    fn marcher(r: &Path, d: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            out.push(p.strip_prefix(r).unwrap().to_string_lossy().into_owned());
            if p.is_dir() {
                marcher(r, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    marcher(racine, racine, &mut out);
    out.sort();
    out
}

#[test]
fn profil_distant_sans_fabrique_refuse_sans_rien_creer() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    fs::create_dir(&g).unwrap();
    let j = t.path().join("journaux");
    for (gauche, droite) in [
        (
            g.to_string_lossy().into_owned(),
            "sftp://nas/srv/x".to_string(),
        ),
        (
            "ftp://nas/pub".to_string(),
            t.path().join("d").to_string_lossy().into_owned(),
        ),
    ] {
        let mut p = Profil::nouveau("distant", &gauche, &droite, Mode::Sauvegarde);
        if droite.starts_with("sftp") {
            p.distant.droite = Some(OptionsDistant {
                identifiant: "nas".into(),
                ..Default::default()
            });
        }
        for simulation in [true, false] {
            let e =
                lancer_avec_options(&p, simulation, &j, &OptionsLancement::default()).unwrap_err();
            assert!(
                matches!(&e, Erreur::Distant(m) if m.contains("pas de client distant")),
                "{e}"
            );
        }
        let e = calculer_plan(&p, &OptionsLancement::default()).unwrap_err();
        assert!(matches!(e, Erreur::Distant(_)), "{e}");
    }
    let js = journaux(&j);
    assert_eq!(js.len(), 4);
    assert!(js.iter().all(|x| x.contains("Fin (échec)")), "{js:?}");
    // Rien d'autre n'a été créé : ni « d », ni « sftp: », ni « ftp: ».
    let mut attendu = vec!["g".to_string(), "journaux".to_string()];
    attendu.extend(
        fs::read_dir(&j)
            .unwrap()
            .map(|e| format!("journaux/{}", e.unwrap().file_name().to_string_lossy()))
            .map(|x| x.replace('/', std::path::MAIN_SEPARATOR_STR)),
    );
    attendu.sort();
    assert_eq!(contenu(t.path()), attendu);
    assert!(!Path::new("sftp:").exists() && !Path::new("ftp:").exists());
}

#[test]
fn hote_non_autorise_refuse_avant_toute_connexion() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    fs::create_dir(&g).unwrap();
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    fabrique
        .enregistrer("ftp://127.0.0.1:2121/x", &EmplacementMemoire::nouveau("m"))
        .unwrap();
    let p = Profil::nouveau("p", &g, "ftp://127.0.0.1:2121/x", Mode::Sauvegarde);
    let o = OptionsLancement {
        distant: Some(fabrique.clone()),
        hotes_autorises: Some(vec![
            PrefixeDistant::analyser("ftp://127.0.0.1:52121").unwrap(),
            PrefixeDistant::analyser("sftp://127.0.0.1:2121").unwrap(),
        ]),
        ..Default::default()
    };
    let e = lancer_avec_options(&p, false, &t.path().join("j"), &o).unwrap_err();
    assert!(
        matches!(&e, Erreur::Distant(m) if m.contains("non autorisé")),
        "{e}"
    );
    assert!(calculer_plan(&p, &o).is_err());
    assert!(fabrique.ouvertures().is_empty(), "aucune connexion tentée");
    // Préfixe exact : autorisé (gauche vide, simulation sans action).
    let o = OptionsLancement {
        hotes_autorises: Some(vec![
            PrefixeDistant::analyser("ftp://127.0.0.1:2121/x").unwrap()
        ]),
        ..o
    };
    let r = lancer_avec_options(&p, true, &t.path().join("j"), &o).unwrap();
    assert!(r.abandon.is_none() && r.erreurs.is_empty(), "{r:?}");
    assert_eq!(fabrique.ouvertures().len(), 1);
}

#[test]
fn secret_cite_absent_refuse_avant_le_programme_avant() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path().join("g");
    fs::create_dir(&g).unwrap();
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    let mut p = Profil::nouveau("p", &g, "ftp://nas/x", Mode::Sauvegarde);
    p.distant.droite = Some(OptionsDistant {
        identifiant: "ftp-nas".into(),
        ..Default::default()
    });
    let sans_coffre = OptionsLancement {
        distant: Some(fabrique.clone()),
        ..Default::default()
    };
    let e = lancer_avec_options(&p, true, &t.path().join("j"), &sans_coffre).unwrap_err();
    assert!(matches!(e, Erreur::Secret(_)), "{e}");
    let mut coffre = Coffre::en_memoire();
    coffre.definir("autre", Secret::nouveau("u", "m")).unwrap();
    let o = OptionsLancement {
        coffre: Some(Arc::new(coffre)),
        ..sans_coffre
    };
    let e = lancer_avec_options(&p, true, &t.path().join("j"), &o).unwrap_err();
    assert!(
        matches!(&e, Erreur::Secret(m) if m.contains("ftp-nas")),
        "{e}"
    );
    assert!(fabrique.ouvertures().is_empty());
}

#[test]
fn echec_de_connexion_ne_cree_rien() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("d");
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    let p = Profil::nouveau("p", "ftp://inconnu/x", &d, Mode::Miroir);
    let o = OptionsLancement {
        distant: Some(fabrique.clone()),
        ..Default::default()
    };
    let e = lancer_avec_options(&p, false, &t.path().join("j"), &o).unwrap_err();
    assert!(
        matches!(&e, Erreur::Distant(m) if m.contains("connexion refusée")),
        "{e}"
    );
    assert!(
        !d.exists(),
        "la droite n'est pas créée si la connexion échoue"
    );
    let js = journaux(&t.path().join("j"));
    assert!(js[0].contains("Fin (échec)"));
}

#[test]
fn contexte_transmis_a_la_fabrique() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("d");
    let fabrique = Arc::new(FabriqueMemoire::nouvelle());
    fabrique
        .enregistrer("ftp://nas/x", &EmplacementMemoire::nouveau("nas"))
        .unwrap();
    let p = Profil::nouveau("p", "ftp://nas/x", &d, Mode::Sauvegarde);
    let o = OptionsLancement {
        distant: Some(fabrique.clone()),
        ..Default::default()
    };
    // Gauche distante vide : simulation sans effet, plan vide.
    let r = lancer_avec_options(&p, true, &t.path().join("j"), &o).unwrap();
    assert!(r.simulation && r.abandon.is_none(), "{r:?}");
    assert!(!d.exists(), "simulation : rien n'est créé");
    let (plan, _) = calculer_plan(&p, &o).unwrap();
    assert!(plan.actions.is_empty());
    let ouv = fabrique.ouvertures();
    assert_eq!(ouv.len(), 2);
    assert_eq!(ouv[0].description, "ftp://nas:21/x");
    assert!(ouv[0].simulation && !ouv[0].plan_seul);
    assert!(!ouv[1].simulation && ouv[1].plan_seul);
}

#[test]
fn profils_v03_relus_et_reecrits_a_l_identique() {
    let profils = [
        "nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"miroir\"\n",
        r#"
nom = "Documents vers NAS"
gauche = 'D:\Documents'
droite = '\\nas\sauvegardes\Documents'
mode = "miroir"
elevation = "toujours"
[decisions]
seulement_droite = "supprimer"
[securite]
copier = true
comparer = true
[liens]
fichiers = "copier_lien"
dossiers = "copier_lien"
liens_physiques = true
[verrous]
essais = 2
vss = "si_verrouille"
lecture_sauvegarde = true
[reseau.droite]
identifiant = "nas-sauvegarde"
identifiant_d_abord = true
[secrets]
protection = "mot_de_passe"
"#,
        r#"
nom = "Projets chiffrés"
gauche = 'D:\Projets'
droite = '%LABEL=SAUVEGARDE%Archives'
mode = "sauvegarde"
[autoinc]
actif = true
max = 7
[compression]
mode = "unique"
nom_archive = "projets_%AUTOINC%.zip"
chiffrement = "aes256"
mot_de_passe = "archive-projets"
[verrous]
vss = "toujours"
[programme_avant]
commande = "cmd"
codes_acceptes = "0, 1"
"#,
        "nom = \"c\"\ngauche = 'C://dossier'\ndroite = \"relatif/d\"\nmode = \"synchro\"\n",
    ];
    let t = tempfile::tempdir().unwrap();
    for (i, texte) in profils.iter().enumerate() {
        let f = t.path().join(format!("p{i}.toml"));
        fs::write(&f, texte).unwrap();
        let p = Profil::charger(&f).unwrap();
        assert!(p.champs_inconnus.is_empty(), "{:?}", p.champs_inconnus);
        assert!(!p.est_distant(), "profil {i}");
        assert!(p.verifier_coherence().is_ok(), "profil {i}");
        let f2 = t.path().join(format!("p{i}-bis.toml"));
        p.sauver(&f2).unwrap();
        let ecrit = fs::read_to_string(&f2).unwrap();
        assert!(!ecrit.contains("distant"), "{ecrit}");
        let mut relu = Profil::charger(&f2).unwrap();
        relu.chemin_fichier = p.chemin_fichier.clone();
        assert_eq!(relu, p, "profil {i}");
        // Deuxième aller-retour : texte identique à l'octet près.
        let f3 = t.path().join(format!("p{i}-ter.toml"));
        relu.sauver(&f3).unwrap();
        assert_eq!(fs::read_to_string(&f3).unwrap(), ecrit);
    }
}

#[test]
fn encodage_pourcent_des_url_et_variables() {
    use syncrust_core::{developper_verifie, Contexte};
    let p = Profil::nouveau("p", "g", "d", Mode::Sauvegarde);
    let ctx = Contexte::depuis_profil(&p).sans_environnement();
    for url in [
        "ftp://h/a%20b%20c",
        "sftp://h/%C3%A9t%C3%A9/x%2Ay",
        "ftp://h/50%25",
    ] {
        assert_eq!(developper_verifie(url, &ctx).unwrap(), url, "{url}");
    }
}
