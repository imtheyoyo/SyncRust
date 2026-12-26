//! Exécutions manquées (lot C, `PLAN_v0.5.md` §5.3) : grâce de 12 min,
//! simulation ignorée, rien avant l'enregistrement.

mod commun;

use commun::{paris, rendu};
use syncrust_core::historique::EntreeHistorique;
use syncrust_core::{Declenchement, Planification, Profil};
use syncrust_planif::manquees_tz;

fn planif(suite: &str) -> Planification {
    let t = format!(
        "nom = \"p\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n[planification]\n{suite}"
    );
    Profil::depuis_texte(&t).unwrap().planification.unwrap()
}

fn entree(debut: &str, simulation: bool) -> EntreeHistorique {
    EntreeHistorique {
        debut: paris(debut).with_timezone(&chrono::Local),
        fin: None,
        code: Some(0),
        declencheur: Declenchement::Planificateur,
        simulation,
    }
}

const QUOTIDIEN: &str = "type = \"quotidien\"\ndebut = \"2026-12-01T10:00\"\n";

fn m(
    p: &Planification,
    h: &[EntreeHistorique],
    enregistree: &str,
    maintenant: &str,
) -> Vec<String> {
    rendu(&manquees_tz(p, h, &paris(enregistree), &paris(maintenant)).unwrap())
}

#[test]
fn grace_de_douze_minutes() {
    let p = planif(QUOTIDIEN);
    // 11 min 59 s : pas encore manquée ; 12 min 01 s : manquée.
    assert!(m(&p, &[], "2026-12-01T09:00", "2026-12-01T10:11:59").is_empty());
    assert!(m(&p, &[], "2026-12-01T09:00", "2026-12-01T10:12:00").is_empty());
    assert_eq!(
        m(&p, &[], "2026-12-01T09:00", "2026-12-01T10:12:01"),
        ["2026-12-01 10:00+01:00"]
    );
}

#[test]
fn execution_reelle_dans_la_fenetre_simulation_ignoree() {
    let p = planif(QUOTIDIEN);
    let h = [
        entree("2026-12-02T10:05", false),
        entree("2026-12-03T10:00", true),
        // Hors fenêtre [t − 1 min, t + 12 min] : ne compte pas.
        entree("2026-12-04T09:58", false),
    ];
    // Enregistrée après l'occurrence du 01/12 : rien avant l'enregistrement.
    assert_eq!(
        m(&p, &h, "2026-12-01T10:00", "2026-12-04T10:13"),
        ["2026-12-03 10:00+01:00", "2026-12-04 10:00+01:00"]
    );
    assert_eq!(
        m(&p, &h, "2026-12-01T10:00", "2026-12-04T10:11"),
        ["2026-12-03 10:00+01:00"]
    );
    // Bords de la fenêtre : t − 1 min et t + 12 min comptent.
    let bords = [
        entree("2026-12-03T09:59", false),
        entree("2026-12-04T10:12", false),
    ];
    assert_eq!(
        m(&p, &bords, "2026-12-02T12:00", "2026-12-05T09:00"),
        Vec::<String>::new()
    );
}

#[test]
fn desactivee_ou_avant_enregistrement() {
    let mut p = planif(QUOTIDIEN);
    assert!(m(&p, &[], "2026-12-05T00:00", "2026-12-05T10:30").len() == 1);
    assert!(m(&p, &[], "2026-12-05T10:30", "2026-12-06T09:00").is_empty());
    p.actif = false;
    assert!(m(&p, &[], "2026-12-01T00:00", "2026-12-10T00:00").is_empty());
    let session = planif("type = \"ouverture_session\"\n");
    assert!(m(&session, &[], "2026-12-01T00:00", "2026-12-10T00:00").is_empty());
}
