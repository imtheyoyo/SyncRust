//! XML des tâches (lot C, `PLAN_v0.5.md` §5.2) : fichiers attendus pour chaque
//! type, chaque compte, répétition, `dernier` jour du mois, ouverture de
//! session, échappement, chemins avec espaces et accents ; relecture et
//! diagnostic.
//!
//! Régénérer les fichiers attendus : `SYNCRUST_REGENERER=1 cargo test -p
//! syncrust-planif --test v05_xml` (puis relire le diff).

use std::path::{Path, PathBuf};
use syncrust_core::Profil;
use syncrust_planif::tache::{analyser, gestion};
use syncrust_planif::{
    diagnostiquer, generer_xml, CibleAction, CompteTache, EtatDiagnostic, FormeAction,
    Planificateur, PlanificateurMemoire,
};

const SID: &str = "S-1-5-21-1-2-3-1001";
const ID: &str = "9f1c2b7e-4a3d-4e8b-9c51-0d2f6a7b8c90";

fn profil(nom: &str, planification: &str) -> Profil {
    let texte = format!(
        "id = \"{ID}\"\nnom = \"{}\"\ngauche = 'C:\\g'\ndroite = 'D:\\d'\nmode = \"miroir\"\n\
         [planification]\n{planification}",
        nom.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut p = Profil::depuis_texte(&texte).unwrap();
    p.verifier_coherence().unwrap();
    p.chemin_fichier = Some(PathBuf::from(r"C:\Outils\SyncRust\profils\p1.toml"));
    p
}

fn cible() -> CibleAction {
    CibleAction {
        exe: PathBuf::from(r"C:\Outils\SyncRust\syncrustw.exe"),
        dossier_travail: PathBuf::from(r"C:\Outils\SyncRust"),
        forme: FormeAction::Cli {
            journaux: None,
            donnees: None,
        },
    }
}

fn xml(p: &Profil) -> String {
    generer_xml(p, p.chemin_fichier.as_deref().unwrap(), &cible(), SID).unwrap()
}

/// Compare au fichier attendu `tests/donnees/<nom>.xml` (régénéré sur demande).
fn attendu(nom: &str, obtenu: &str) {
    let chemin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/donnees")
        .join(format!("{nom}.xml"));
    if std::env::var_os("SYNCRUST_REGENERER").is_some() {
        std::fs::create_dir_all(chemin.parent().unwrap()).unwrap();
        std::fs::write(&chemin, obtenu).unwrap();
    }
    let attendu = std::fs::read_to_string(&chemin)
        .unwrap_or_else(|_| panic!("fichier attendu absent : {}", chemin.display()))
        .replace("\r\n", "\n");
    assert_eq!(obtenu, attendu, "XML différent de {nom}.xml");
    roxmltree::Document::parse(obtenu).expect("XML bien formé");
}

#[test]
fn fichiers_attendus_par_type_et_compte() {
    let cas = [
        (
            "quotidien",
            "type = \"quotidien\"\ndebut = \"2027-01-04T21:30\"\ntous_les = 2\n",
        ),
        (
            "hebdomadaire",
            "type = \"hebdomadaire\"\ndebut = \"2027-01-04T21:30\"\njours = [\"jeu\", \"lun\"]\n\
             rattrapage = true\nduree_max_min = 30\n",
        ),
        (
            "mensuel_dernier",
            "type = \"mensuel\"\ndebut = \"2027-01-31T08:00\"\njours_du_mois = [15, \"dernier\"]\n\
             mois = [\"jan\", \"juil\"]\ncompte = \"sans_mot_de_passe\"\n",
        ),
        (
            "mensuel_semaine",
            "type = \"mensuel\"\ndebut = \"2027-01-01T12:00\"\nsemaine_du_mois = \"derniere\"\n\
             jours = [\"ven\"]\ncompte = \"mot_de_passe\"\nreveiller = true\nsecteur_seulement = true\n",
        ),
        (
            "une_fois_repetee",
            "type = \"une_fois\"\ndebut = \"2027-03-01T09:00\"\nfin = \"2027-03-02T09:00\"\n\
             repeter_toutes_min = 30\nrepeter_pendant_min = 180\nrattrapage = false\nactif = false\n",
        ),
        (
            "ouverture_session",
            "type = \"ouverture_session\"\ndelai_ouverture_min = 5\n",
        ),
    ];
    for (nom, pl) in cas {
        attendu(nom, &xml(&profil("Photos", pl)));
    }
}

#[test]
fn contenu_du_xml_hebdomadaire() {
    let x = xml(&profil(
        "Photos",
        "type = \"hebdomadaire\"\ndebut = \"2027-01-04T21:30\"\njours = [\"lun\", \"jeu\"]\n\
         duree_max_min = 30\n",
    ));
    for morceau in [
        "<ScheduleByWeek><DaysOfWeek><Monday /><Thursday /></DaysOfWeek>",
        "<StartBoundary>2027-01-04T21:30:00</StartBoundary>",
        "<LogonType>InteractiveToken</LogonType>",
        "<RunLevel>LeastPrivilege</RunLevel>",
        "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
        "<StartWhenAvailable>true</StartWhenAvailable>",
        "<ExecutionTimeLimit>PT45M</ExecutionTimeLimit>",
        "--declencheur planificateur",
        "&quot;syncrust&quot;:1",
        ID,
    ] {
        assert!(x.contains(morceau), "absent : {morceau}\n{x}");
    }
    let d = syncrust_planif::DonneesSyncRust::depuis_xml(&x).unwrap();
    assert_eq!(d.id.as_deref(), Some(ID));
    assert_eq!(d.exe, r"C:\Outils\SyncRust\syncrustw.exe");
}

#[test]
fn echappement_et_chemins_accentues() {
    let mut p = profil(
        "A & <B>",
        "type = \"quotidien\"\ndebut = \"2027-01-04T21:30\"\n",
    );
    p.elevation = syncrust_core::Elevation::Toujours;
    let chemin = PathBuf::from(r"C:\Mes Documents\Été 2026\A & B.toml");
    p.chemin_fichier = Some(chemin.clone());
    let c = CibleAction {
        exe: PathBuf::from(r"C:\Program Files\Sauvegarde é\syncrustw.exe"),
        dossier_travail: PathBuf::from(r"C:\Program Files\Sauvegarde é"),
        forme: FormeAction::Cli {
            journaux: Some(PathBuf::from(r"C:\Journaux\")),
            donnees: Some(PathBuf::from(r"E:\data")),
        },
    };
    let x = generer_xml(&p, &chemin, &c, SID).unwrap();
    attendu("echappement", &x);
    assert!(x.contains("profil « A &amp; &lt;B&gt; »"));
    assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
    // Le dossier des journaux finit par « \ » : doublé avant le guillemet.
    assert!(x.contains(r"--journaux &quot;C:\Journaux\\&quot;"));
    assert_eq!(gestion::refus_secrets(&p, None), None, "aucun secret cité");
    // Guillemet ou saut de ligne dans un chemin : refus.
    let p2 = PathBuf::from("C:\\a\"b.toml");
    assert!(generer_xml(&p, &p2, &c, SID).is_err());
    // Sans identifiant ni planification : refus.
    let mut sans_id = p.clone();
    sans_id.id = None;
    assert!(generer_xml(&sans_id, &chemin, &c, SID).is_err());
    let mut sans_planif = p.clone();
    sans_planif.planification = None;
    assert!(generer_xml(&sans_planif, &chemin, &c, SID).is_err());
}

#[test]
fn action_de_recette_mcp() {
    let p = profil("p1", "type = \"quotidien\"\ndebut = \"2027-01-04T21:30\"\n");
    let c = CibleAction {
        exe: PathBuf::from(r"C:\Recette\syncrust-mcp.exe"),
        dossier_travail: PathBuf::from(r"C:\Recette"),
        forme: FormeAction::Mcp {
            racine: PathBuf::from(r"C:\Recette\_tests"),
            options: vec!["--serveurs-test".into(), "--autoriser-planificateur".into()],
            profil_relatif: "r05/p1.toml".into(),
        },
    };
    let x = generer_xml(&p, Path::new(r"C:\Recette\_tests\r05\p1.toml"), &c, SID).unwrap();
    assert!(x.contains(
        "<Arguments>--racine &quot;C:\\Recette\\_tests&quot; --serveurs-test \
         --autoriser-planificateur --executer &quot;r05/p1.toml&quot; --declencheur \
         planificateur</Arguments>"
    ));
}

/// Reformate un XML comme le ferait le Planificateur : retours à la ligne,
/// valeurs par défaut explicites, durées longues, secondes.
fn reformater(x: &str) -> String {
    x.replace("><", ">\n    <")
        .replace("<ExecutionTimeLimit>PT45M</ExecutionTimeLimit>", "<ExecutionTimeLimit>PT0H45M0S</ExecutionTimeLimit>")
        .replace(
            "<AllowHardTerminate>true</AllowHardTerminate>",
            "<AllowHardTerminate>true</AllowHardTerminate><Priority>7</Priority><RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>",
        )
}

#[test]
fn diagnostic_complet() {
    let p = profil(
        "Photos",
        "type = \"hebdomadaire\"\ndebut = \"2027-01-04T21:30\"\njours = [\"lun\", \"jeu\"]\n\
         duree_max_min = 30\n",
    );
    let c = cible();
    let pl = PlanificateurMemoire::nouveau();
    let demande = gestion::Demande {
        profil: &p,
        chemin_profil: p.chemin_fichier.as_deref().unwrap(),
        config: None,
        dossier: r"\SyncRust",
        cible: &c,
        sid: SID,
        compte: &CompteTache::Connecte,
        maintenant: chrono::NaiveDate::from_ymd_opt(2026, 12, 13)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap(),
    };
    let t = gestion::planifier(&pl, &demande).unwrap();
    assert_eq!(t.chemin, r"\SyncRust\Photos (9f1c2b7e)");
    let diag = |xml: &str, prof: Option<&Profil>, cible: &CibleAction| {
        let mut t2 = t.clone();
        t2.xml = xml.to_string();
        t2.donnees = syncrust_planif::DonneesSyncRust::depuis_xml(xml);
        diagnostiquer(&t2, prof, cible).unwrap()
    };
    // Ok, aussi après reformatage.
    assert_eq!(diag(&t.xml, Some(&p), &c).etat, EtatDiagnostic::Ok);
    let reformate = reformater(&t.xml);
    assert_ne!(reformate, t.xml);
    assert_eq!(
        diag(&reformate, Some(&p), &c).etat,
        EtatDiagnostic::Ok,
        "{reformate}"
    );
    assert_eq!(
        analyser(&reformate).unwrap().enregistree,
        analyser(&t.xml).unwrap().enregistree
    );
    // Chaque champ modifié est cité.
    for (avant, apres, champ) in [
        (
            "T21:30:00</StartBoundary>",
            "T22:30:00</StartBoundary>",
            "declencheur",
        ),
        ("<Thursday />", "<Friday />", "declencheur"),
        ("InteractiveToken", "S4U", "compte"),
        ("LeastPrivilege", "HighestAvailable", "niveau"),
        ("<WakeToRun>false", "<WakeToRun>true", "reglages"),
        ("PT45M", "PT2H", "reglages"),
        (
            "--declencheur planificateur",
            "--declencheur manuel",
            "action",
        ),
        ("<Command>C:\\Outils", "<Command>C:\\Autre", "action"),
    ] {
        let x = t.xml.replacen(avant, apres, 1);
        assert_ne!(x, t.xml, "{avant}");
        let d = diag(&x, Some(&p), &c);
        assert_eq!(d.etat, EtatDiagnostic::Modifiee, "{avant} -> {apres}");
        assert_eq!(d.champs, vec![champ.to_string()], "{avant}");
    }
    // Désactivée hors SyncRust.
    pl.activer(&t.chemin, false).unwrap();
    let lue = pl.lister(r"\SyncRust").unwrap().remove(0);
    assert_eq!(
        diagnostiquer(&lue, Some(&p), &c).unwrap().etat,
        EtatDiagnostic::Desactivee
    );
    // Planification changée dans le profil : à mettre à jour.
    let mut p2 = p.clone();
    p2.planification.as_mut().unwrap().jours = vec![syncrust_core::profil_v05::JourSemaine::Mar];
    assert_eq!(
        diag(&t.xml, Some(&p2), &c).etat,
        EtatDiagnostic::AMettreAJour
    );
    // Élévation changée : à mettre à jour aussi.
    let mut p3 = p.clone();
    p3.elevation = syncrust_core::Elevation::Toujours;
    assert_eq!(
        diag(&t.xml, Some(&p3), &c).etat,
        EtatDiagnostic::AMettreAJour
    );
    // Orpheline : profil absent, autre id, sans [planification].
    assert_eq!(diag(&t.xml, None, &c).etat, EtatDiagnostic::Orpheline);
    let mut autre = p.clone();
    autre.id = Some("autre".into());
    assert_eq!(
        diag(&t.xml, Some(&autre), &c).etat,
        EtatDiagnostic::Orpheline
    );
    let mut sans = p.clone();
    sans.planification = None;
    assert_eq!(
        diag(&t.xml, Some(&sans), &c).etat,
        EtatDiagnostic::Orpheline
    );
    // Chemin obsolète : exécutable ou profil déplacés (clé USB).
    let mut deplace = p.clone();
    deplace.chemin_fichier = Some(PathBuf::from(r"F:\Outils\SyncRust\profils\p1.toml"));
    let d = diag(&t.xml, Some(&deplace), &c);
    assert_eq!(d.etat, EtatDiagnostic::CheminObsolete);
    assert_eq!(d.champs, vec!["profil"]);
    let mut c2 = c.clone();
    c2.exe = PathBuf::from(r"F:\Outils\SyncRust\syncrustw.exe");
    assert_eq!(
        diag(&t.xml, Some(&p), &c2).etat,
        EtatDiagnostic::CheminObsolete
    );
    // Casse différente : même chemin.
    let mut c3 = c.clone();
    c3.exe = PathBuf::from(r"c:\outils\syncrust\SYNCRUSTW.EXE");
    assert_eq!(diag(&t.xml, Some(&p), &c3).etat, EtatDiagnostic::Ok);
    // Étrangère : pas de <Data>.
    let etrangere = t.xml.replace(
        &t.xml[t.xml.find("<Data>").unwrap()..t.xml.find("</Data>").unwrap() + 7],
        "",
    );
    assert_eq!(
        diag(&etrangere, Some(&p), &c).etat,
        EtatDiagnostic::Etrangere
    );
}

#[test]
fn planifier_deplanifier_renommage_et_etrangeres() {
    let pl = PlanificateurMemoire::nouveau();
    let c = cible();
    let maintenant = chrono::NaiveDate::from_ymd_opt(2026, 12, 13)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap();
    let p = profil(
        "Photos",
        "type = \"quotidien\"\ndebut = \"2027-01-04T21:30\"\n",
    );
    let d = |p: &Profil| -> syncrust_core::Result<syncrust_planif::TacheLue> {
        gestion::planifier(
            &pl,
            &gestion::Demande {
                profil: p,
                chemin_profil: p.chemin_fichier.as_deref().unwrap(),
                config: None,
                dossier: r"\SyncRust",
                cible: &c,
                sid: SID,
                compte: &CompteTache::SansMotDePasse,
                maintenant,
            },
        )
    };
    let t = d(&p).unwrap();
    assert!(
        t.xml.contains("<LogonType>S4U</LogonType>"),
        "compte demandé"
    );
    assert_eq!(pl.compte(&t.chemin), Some("sans_mot_de_passe"));
    // Tâche étrangère dans le même dossier : jamais touchée.
    pl.enregistrer(r"\SyncRust\Autre", "<Task/>", &CompteTache::Connecte)
        .unwrap();
    // Renommage : l'ancienne tâche est remplacée.
    let mut renomme = p.clone();
    renomme.nom = "Photos 2".into();
    let t2 = d(&renomme).unwrap();
    let noms: Vec<String> = pl
        .lister(r"\SyncRust")
        .unwrap()
        .into_iter()
        .map(|t| t.chemin)
        .collect();
    assert_eq!(noms, [r"\SyncRust\Autre", r"\SyncRust\Photos 2 (9f1c2b7e)"]);
    assert_eq!(t2.chemin, r"\SyncRust\Photos 2 (9f1c2b7e)");
    // une_fois passé : refus.
    let passe = profil(
        "Photos",
        "type = \"une_fois\"\ndebut = \"2026-12-01T10:00\"\n",
    );
    assert!(d(&passe).unwrap_err().to_string().contains("passé"));
    // Déplanifier : seulement la tâche du profil ; le dossier reste (étrangère).
    let supprimees = gestion::deplanifier(
        &pl,
        r"\SyncRust",
        ID,
        renomme.chemin_fichier.as_deref().unwrap(),
    )
    .unwrap();
    assert_eq!(supprimees, [r"\SyncRust\Photos 2 (9f1c2b7e)"]);
    assert_eq!(pl.lister(r"\SyncRust").unwrap().len(), 1);
    assert_eq!(pl.dossiers(), [r"\SyncRust"]);
}

#[test]
fn p8_secrets_et_mot_de_passe_maitre() {
    let base = "type = \"quotidien\"\ndebut = \"2027-01-04T21:30\"\n";
    let mut p = profil("Photos", base);
    p.secrets.protection = syncrust_core::ProtectionSecrets::MotDePasse;
    assert_eq!(gestion::refus_secrets(&p, None), None, "aucun secret cité");
    p.notifications
        .webhook
        .push(serde_json::from_value(serde_json::json!({"url_coffre":"hook"})).unwrap());
    let m = gestion::refus_secrets(&p, None).unwrap();
    assert!(m.contains("webhook") && m.contains("fichier_cle"), "{m}");
    p.secrets.protection = syncrust_core::ProtectionSecrets::FichierCle;
    assert_eq!(gestion::refus_secrets(&p, None), None);
}

fn cible_veille(donnees: Option<&str>) -> CibleAction {
    CibleAction {
        forme: FormeAction::Veille {
            donnees: donnees.map(PathBuf::from),
        },
        ..cible()
    }
}

#[test]
fn veille_xml_diagnostic_installation() {
    use syncrust_planif::tache::{chemin_tache_veille, generer_xml_veille};
    let x = generer_xml_veille(&cible_veille(None), SID).unwrap();
    attendu("veille", &x);
    assert!(generer_xml_veille(&cible(), SID).is_err());
    assert_eq!(
        chemin_tache_veille(r"\SyncRust").unwrap(),
        r"\SyncRust\Veille"
    );
    assert_eq!(chemin_tache_veille(r"\").unwrap(), r"\SyncRust - Veille");

    let pl = PlanificateurMemoire::nouveau();
    let quand = chrono::NaiveDate::from_ymd_opt(2026, 12, 14)
        .unwrap()
        .and_hms_opt(8, 0, 0)
        .unwrap();
    let installer = |donnees| {
        gestion::installer_veille(&pl, r"\SyncRust", &cible_veille(donnees), SID, quand).unwrap()
    };
    let diag = |c: &CibleAction| {
        let v = gestion::diagnostiquer_dossier(&pl, r"\SyncRust", c, &|_| {
            panic!("aucun profil à charger pour la veille")
        })
        .unwrap();
        assert_eq!(v.len(), 1);
        v[0].diagnostic.clone()
    };
    assert_eq!(installer(None).chemin, r"\SyncRust\Veille");
    assert_eq!(diag(&cible()).etat, EtatDiagnostic::Ok);
    // Remplacée, avec un autre dossier de données : toujours « ok ».
    let t = installer(Some(r"D:\Données"));
    assert!(t.xml.contains(r"veille --donnees &quot;D:\Données&quot;"));
    assert_eq!(diag(&cible()).etat, EtatDiagnostic::Ok);
    // Exécutable déplacé, tâche modifiée, tâche désactivée.
    let ailleurs = CibleAction {
        exe: PathBuf::from(r"F:\SyncRust\syncrustw.exe"),
        ..cible()
    };
    assert_eq!(diag(&ailleurs).etat, EtatDiagnostic::CheminObsolete);
    let modifie = t
        .xml
        .replace("<Arguments>veille", "<Arguments>run x")
        .replace("PT0S", "PT1H");
    pl.modifier_xml(&t.chemin, &modifie).unwrap();
    let d = diag(&cible());
    assert_eq!(d.etat, EtatDiagnostic::Modifiee);
    assert_eq!(d.champs, ["reglages", "action"]);
    installer(None);
    pl.activer(&t.chemin, false).unwrap();
    assert_eq!(diag(&cible()).etat, EtatDiagnostic::Desactivee);
    // Autre utilisateur, puis tâche étrangère : jamais touchées.
    for (sid, morceau) in [("S-1-5-21-9-9-9-1002", "autre utilisateur"), (SID, "")] {
        let r = gestion::desinstaller_veille(&pl, r"\SyncRust", sid);
        if morceau.is_empty() {
            assert_eq!(r.unwrap().as_deref(), Some(r"\SyncRust\Veille"));
        } else {
            assert!(r.unwrap_err().to_string().contains(morceau));
        }
    }
    assert!(pl.dossiers().is_empty(), "dossier vide supprimé");
    assert_eq!(
        gestion::desinstaller_veille(&pl, r"\SyncRust", SID).unwrap(),
        None
    );
    let i = x.find("  <Data>").unwrap();
    let j = x.find("</Data>").unwrap() + "</Data>\n".len();
    let etrangere = format!("{}{}", &x[..i], &x[j..]);
    pl.enregistrer(r"\SyncRust\Veille", &etrangere, &CompteTache::Connecte)
        .unwrap();
    assert!(gestion::desinstaller_veille(&pl, r"\SyncRust", SID).is_err());
    assert!(gestion::installer_veille(&pl, r"\SyncRust", &cible_veille(None), SID, quand).is_err());
}
