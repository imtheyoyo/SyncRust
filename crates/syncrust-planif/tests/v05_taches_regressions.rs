//! Non-régression des tâches planifiées (relecture indépendante de la v0.5) :
//! profil dupliqué, autre installation, profil illisible.

use std::fs;
use std::path::{Path, PathBuf};
use syncrust_core::Profil;
use syncrust_planif::tache::gestion::{self, charger_profil_tache};
use syncrust_planif::tache::SID_FICTIF;
use syncrust_planif::{
    CibleAction, CompteTache, EtatDiagnostic, FormeAction, Planificateur, PlanificateurMemoire,
    TacheLue,
};

const DOSSIER: &str = r"\SyncRust";

struct Banc {
    _t: tempfile::TempDir,
    base: PathBuf,
    pl: PlanificateurMemoire,
}

impl Banc {
    fn nouveau() -> Banc {
        let t = tempfile::tempdir().unwrap();
        // Forme longue, sans `\\?\`, comme les chemins des tâches.
        let base = t.path().canonicalize().unwrap();
        let base = PathBuf::from(base.to_string_lossy().replace(r"\\?\", ""));
        Banc {
            _t: t,
            base,
            pl: PlanificateurMemoire::nouveau(),
        }
    }

    /// Installation de SyncRust dans `nom` (exécutable factice).
    fn installation(&self, nom: &str) -> CibleAction {
        let d = self.base.join(nom);
        fs::create_dir_all(d.join("profils")).unwrap();
        fs::write(d.join("syncrustw.exe"), "").unwrap();
        CibleAction {
            exe: d.join("syncrustw.exe"),
            dossier_travail: d,
            forme: FormeAction::Cli {
                journaux: None,
                donnees: None,
            },
        }
    }

    fn profil(&self, c: &CibleAction, fichier: &str, nom: &str, id: &str) -> PathBuf {
        let p = c.dossier_travail.join("profils").join(fichier);
        fs::write(
            &p,
            format!(
                "id = \"{id}\"\nnom = \"{nom}\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n\
                 [planification]\ntype = \"quotidien\"\ndebut = \"2030-01-07T21:30\"\n"
            ),
        )
        .unwrap();
        p
    }

    fn planifier(&self, c: &CibleAction, p: &Path) -> syncrust_core::Result<TacheLue> {
        gestion::planifier(
            &self.pl,
            &gestion::Demande {
                profil: &Profil::charger(p).unwrap(),
                chemin_profil: p,
                config: None,
                dossier: DOSSIER,
                cible: c,
                sid: SID_FICTIF,
                compte: &CompteTache::Connecte,
                maintenant: chrono::NaiveDate::from_ymd_opt(2026, 12, 14)
                    .unwrap()
                    .and_hms_opt(8, 0, 0)
                    .unwrap(),
            },
        )
    }

    fn etats(&self, c: &CibleAction) -> Vec<EtatDiagnostic> {
        gestion::diagnostiquer_dossier(&self.pl, DOSSIER, c, &|d| charger_profil_tache(d, &c.exe))
            .unwrap()
            .into_iter()
            .map(|t| t.diagnostic.etat)
            .collect()
    }

    fn taches(&self) -> Vec<TacheLue> {
        self.pl.lister(DOSSIER).unwrap()
    }
}

#[test]
fn copie_d_un_profil_ne_remplace_pas_la_tache_de_l_original() {
    // B5.
    let b = Banc::nouveau();
    let c = b.installation("sr");
    let original = b.profil(&c, "p.toml", "p", "dup-0001");
    let t = b.planifier(&c, &original).unwrap();
    // Même nom ou nom changé dans la copie : même refus.
    for nom in ["p", "p2"] {
        let copie = b.profil(&c, "p - Copie.toml", nom, "dup-0001");
        let e = b.planifier(&c, &copie).unwrap_err().to_string();
        assert!(
            e.contains("même identifiant") && e.contains("p.toml") && e.contains("id = \""),
            "{e}"
        );
        assert!(gestion::deplanifier(&b.pl, DOSSIER, "dup-0001", &copie).is_err());
        assert_eq!(b.taches(), std::slice::from_ref(&t));
    }
    // L'identifiant proposé est utilisable.
    let copie = c.dossier_travail.join("profils").join("p - Copie.toml");
    let e = b.planifier(&c, &copie).unwrap_err().to_string();
    let id = e
        .rsplit("id = \"")
        .next()
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let copie = b.profil(&c, "p - Copie.toml", "p2", id);
    b.planifier(&c, &copie).unwrap();
    assert_eq!(b.taches().len(), 2);
    // Original renommé ou déplacé (ancien fichier disparu) : remplacé.
    let ailleurs = c.dossier_travail.join("profils").join("q.toml");
    fs::rename(&original, &ailleurs).unwrap();
    b.planifier(&c, &ailleurs).unwrap();
    assert_eq!(b.taches().len(), 2);
    assert_eq!(
        gestion::deplanifier(&b.pl, DOSSIER, "dup-0001", &ailleurs)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn tache_d_une_autre_installation_jamais_detournee() {
    // I2.
    let b = Banc::nouveau();
    let (un, deux) = (b.installation("un"), b.installation("deux"));
    let p = b.profil(&un, "p.toml", "p", "inst-0001");
    b.profil(&deux, "p.toml", "p", "inst-0001");
    b.planifier(&un, &p).unwrap();
    assert_eq!(b.etats(&un), [EtatDiagnostic::Ok]);
    assert_eq!(b.etats(&deux), [EtatDiagnostic::AutreInstallation]);
    // Même dossier, autre nom d'exécutable : la même installation.
    let mut console = un.clone();
    console.exe = un.dossier_travail.join("syncrust.exe");
    assert_eq!(b.etats(&console), [EtatDiagnostic::CheminObsolete]);
    // Son exécutable a disparu : chemin obsolète, réparable.
    fs::remove_file(&un.exe).unwrap();
    assert_eq!(b.etats(&deux), [EtatDiagnostic::CheminObsolete]);
}

#[test]
fn profil_illisible_ou_lecteur_absent_n_est_pas_orphelin() {
    // Mineur 5.
    let b = Banc::nouveau();
    let c = b.installation("sr");
    let p = b.profil(&c, "p.toml", "p", "ill-0001");
    let t = b.planifier(&c, &p).unwrap();
    let texte = fs::read_to_string(&p).unwrap();
    fs::write(&p, "nom = [").unwrap();
    assert_eq!(b.etats(&c), [EtatDiagnostic::Illisible]);
    fs::write(&p, texte).unwrap();
    assert_eq!(b.etats(&c), [EtatDiagnostic::Ok]);
    fs::remove_file(&p).unwrap();
    assert_eq!(b.etats(&c), [EtatDiagnostic::Orpheline]);
    // L'exécutable manque aussi : installation déplacée, pas profil supprimé.
    let mut d = t.donnees.clone().unwrap();
    d.exe = b.base.join("ailleurs.exe").to_string_lossy().into_owned();
    assert!(matches!(
        charger_profil_tache(&d, &c.exe),
        gestion::ProfilTache::Illisible(_)
    ));
    // Clé débranchée ou partage coupé (sous Windows, la recherche d'un serveur
    // inexistant est trop lente pour un test).
    let mut absents = vec![r"B:\SR\p.toml"];
    if !cfg!(windows) {
        absents.push(r"\\serveur\partage\p.toml");
    }
    for absent in absents {
        let mut d = t.donnees.clone().unwrap();
        d.profil = Some(absent.into());
        assert!(
            matches!(
                charger_profil_tache(&d, &c.exe),
                gestion::ProfilTache::Illisible(_)
            ),
            "{absent}"
        );
    }
}
