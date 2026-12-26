//! Calendrier des occurrences (lot C, `PLAN_v0.5.md` §5.3) : tables, dont les
//! changements d'heure de mars et d'octobre (Europe/Paris), le 31 du mois,
//! `dernier`, une répétition qui traverse minuit.

mod commun;

use commun::{paris, rendu};
use syncrust_core::{Planification, Profil};
use syncrust_planif::occurrences_tz;

fn planif(suite: &str) -> Planification {
    let t = format!(
        "nom = \"p\"\ngauche = 'g'\ndroite = 'd'\nmode = \"miroir\"\n[planification]\n{suite}"
    );
    let p = Profil::depuis_texte(&t).unwrap();
    p.verifier_coherence().unwrap();
    p.planification.unwrap()
}

fn occ(suite: &str, de: &str, a: &str) -> Vec<String> {
    rendu(&occurrences_tz(&planif(suite), &paris(de), &paris(a)).unwrap())
}

#[test]
fn passage_a_l_heure_d_ete_decale_d_une_heure() {
    // 28/03/2027 : 02:00 → 03:00 ; 02:30 n'existe pas.
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-03-26T02:30\"\n",
            "2027-03-26T00:00",
            "2027-03-29T23:59"
        ),
        [
            "2027-03-26 02:30+01:00",
            "2027-03-27 02:30+01:00",
            "2027-03-28 03:30+02:00",
            "2027-03-29 02:30+02:00",
        ]
    );
}

#[test]
fn retour_a_l_heure_d_hiver_premiere_occurrence_seulement() {
    // 31/10/2027 : 03:00 → 02:00 ; 02:30 existe deux fois.
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-10-30T02:30\"\n",
            "2027-10-30T00:00",
            "2027-11-01T23:59"
        ),
        [
            "2027-10-30 02:30+02:00",
            "2027-10-31 02:30+02:00",
            "2027-11-01 02:30+01:00",
        ]
    );
    // Répétition à travers l'heure répétée : chaque heure locale une fois.
    assert_eq!(
        occ(
            "type = \"une_fois\"\ndebut = \"2027-10-31T01:00\"\nrepeter_toutes_min = 30\n\
             repeter_pendant_min = 180\n",
            "2027-10-31T00:00",
            "2027-10-31T23:59"
        ),
        [
            "2027-10-31 01:00+02:00",
            "2027-10-31 01:30+02:00",
            "2027-10-31 02:00+02:00",
            "2027-10-31 02:30+02:00",
            "2027-10-31 03:00+01:00",
            "2027-10-31 03:30+01:00",
        ]
    );
}

#[test]
fn le_31_et_le_dernier_jour_du_mois() {
    assert_eq!(
        occ(
            "type = \"mensuel\"\ndebut = \"2027-01-01T08:00\"\njours_du_mois = [31]\n",
            "2027-01-01T00:00",
            "2027-05-31T23:59"
        ),
        [
            "2027-01-31 08:00+01:00",
            "2027-03-31 08:00+02:00",
            "2027-05-31 08:00+02:00",
        ]
    );
    assert_eq!(
        occ(
            "type = \"mensuel\"\ndebut = \"2028-01-01T08:00\"\njours_du_mois = [\"dernier\", 15]\n\
             mois = [\"fev\", \"avr\"]\n",
            "2028-01-01T00:00",
            "2028-12-31T23:59"
        ),
        [
            "2028-02-15 08:00+01:00",
            "2028-02-29 08:00+01:00",
            "2028-04-15 08:00+02:00",
            "2028-04-30 08:00+02:00",
        ]
    );
}

#[test]
fn jour_de_semaine_du_mois() {
    assert_eq!(
        occ(
            "type = \"mensuel\"\ndebut = \"2027-01-01T12:00\"\nsemaine_du_mois = \"derniere\"\n\
             jours = [\"ven\"]\n",
            "2027-01-01T00:00",
            "2027-03-31T23:59"
        ),
        [
            "2027-01-29 12:00+01:00",
            "2027-02-26 12:00+01:00",
            "2027-03-26 12:00+01:00",
        ]
    );
    assert_eq!(
        occ(
            "type = \"mensuel\"\ndebut = \"2027-01-01T12:00\"\nsemaine_du_mois = \"premiere\"\n\
             jours = [\"lun\"]\n",
            "2027-01-01T00:00",
            "2027-02-28T23:59"
        ),
        ["2027-01-04 12:00+01:00", "2027-02-01 12:00+01:00"]
    );
}

#[test]
fn repetition_qui_traverse_minuit() {
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-01-04T23:00\"\nrepeter_toutes_min = 60\n\
             repeter_pendant_min = 180\n",
            "2027-01-05T00:30",
            "2027-01-05T23:30"
        ),
        ["2027-01-05 01:00+01:00", "2027-01-05 23:00+01:00"]
    );
    // Sans durée : jusqu'à minuit.
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-01-04T22:00\"\nrepeter_toutes_min = 30\n",
            "2027-01-04T00:00",
            "2027-01-05T21:00"
        ),
        [
            "2027-01-04 22:00+01:00",
            "2027-01-04 22:30+01:00",
            "2027-01-04 23:00+01:00",
            "2027-01-04 23:30+01:00",
        ]
    );
}

#[test]
fn hebdomadaire_une_fois_et_fin() {
    assert_eq!(
        occ(
            "type = \"hebdomadaire\"\ndebut = \"2027-01-04T21:30\"\njours = [\"lun\", \"jeu\"]\n\
             tous_les = 2\n",
            "2027-01-01T00:00",
            "2027-01-31T23:59"
        ),
        [
            "2027-01-04 21:30+01:00",
            "2027-01-07 21:30+01:00",
            "2027-01-18 21:30+01:00",
            "2027-01-21 21:30+01:00",
        ]
    );
    assert_eq!(
        occ(
            "type = \"une_fois\"\ndebut = \"2027-01-04T21:30\"\n",
            "2027-01-01T00:00",
            "2028-01-01T00:00"
        ),
        ["2027-01-04 21:30+01:00"]
    );
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-01-04T10:00\"\nfin = \"2027-01-06T10:00\"\n",
            "2027-01-01T00:00",
            "2027-01-31T00:00"
        ),
        ["2027-01-04 10:00+01:00", "2027-01-05 10:00+01:00"]
    );
    assert!(occ(
        "type = \"ouverture_session\"\n",
        "2027-01-01T00:00",
        "2027-01-31T00:00"
    )
    .is_empty());
    // Bornes incluses ; plage inversée vide.
    assert_eq!(
        occ(
            "type = \"quotidien\"\ndebut = \"2027-01-04T10:00\"\n",
            "2027-01-05T10:00",
            "2027-01-06T10:00"
        ),
        ["2027-01-05 10:00+01:00", "2027-01-06 10:00+01:00"]
    );
    assert!(occ(
        "type = \"quotidien\"\ndebut = \"2027-01-04T10:00\"\n",
        "2027-01-06T10:00",
        "2027-01-05T10:00"
    )
    .is_empty());
}
