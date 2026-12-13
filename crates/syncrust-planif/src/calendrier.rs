//! Occurrences d'une planification entre deux instants, en heure locale
//! (`PLAN_v0.5.md` §5.3).
//!
//! Règles (comparées à `NextRunTime` du Planificateur en CI, R7) :
//! - l'heure de `debut` est une heure **locale** : elle suit les changements
//!   d'heure ;
//! - heure locale inexistante (passage à l'heure d'été) : décalée de +1 h ;
//! - heure ambiguë (retour à l'heure d'hiver) : première occurrence seulement ;
//! - un jour du mois absent (31 avril) est sauté ; `dernier` vaut le dernier
//!   jour du mois ;
//! - répétition : `debut + k × intervalle` tant que `k × intervalle` est
//!   strictement inférieur à la durée (`repeter_pendant_min`, sinon jusqu'à
//!   minuit) ; une répétition peut traverser minuit ;
//! - `fin` : aucune occurrence à partir de cette date ;
//! - hebdomadaire toutes les N semaines : semaines comptées depuis le lundi de
//!   la semaine de `debut` ;
//! - ouverture de session : aucune occurrence calculable (liste vide).

use crate::tache::xml::duree_repetition;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use syncrust_core::profil_v05::{JourDuMois, SemaineDuMois};
use syncrust_core::{Erreur, Planification, Result, TypePlanification};

/// Plus grand nombre d'occurrences rendues (garde contre une plage démesurée).
pub const OCCURRENCES_MAX: usize = 100_000;

/// Occurrences de `p` dans `[depuis, jusqu_a]`, triées, en heure locale du
/// système.
///
/// Écart au plan §9 (qui rendait `Vec`) : `Result`, car une planification
/// sans `debut` est invalide.
pub fn occurrences(
    p: &Planification,
    depuis: DateTime<Local>,
    jusqu_a: DateTime<Local>,
) -> Result<Vec<DateTime<Local>>> {
    occurrences_tz(p, &depuis, &jusqu_a)
}

/// Comme [`occurrences`], dans un fuseau quelconque (tests des changements
/// d'heure sans dépendre du fuseau de la machine).
pub fn occurrences_tz<Tz: TimeZone>(
    p: &Planification,
    depuis: &DateTime<Tz>,
    jusqu_a: &DateTime<Tz>,
) -> Result<Vec<DateTime<Tz>>> {
    if p.type_ == TypePlanification::OuvertureSession {
        return Ok(Vec::new());
    }
    let debut = p
        .debut
        .ok_or_else(|| Erreur::Planification("planification : debut est exigé".into()))?;
    if jusqu_a < depuis {
        return Ok(Vec::new());
    }
    let tz = depuis.timezone();
    let pas = i64::from(p.repeter_toutes_min);
    let duree = i64::from(duree_repetition(p, Some(debut)));
    // Une répétition commencée la veille (ou avant) peut tomber dans la plage.
    let marge_jours = if pas > 0 { duree / 1440 + 1 } else { 0 };
    let premier = (depuis.naive_local().date() - Duration::days(marge_jours)).max(debut.date());
    let dernier = jusqu_a.naive_local().date() + Duration::days(1);
    let dernier = match p.type_ {
        TypePlanification::UneFois => dernier.min(debut.date()),
        _ => dernier,
    };
    let mut v: Vec<DateTime<Tz>> = Vec::new();
    let mut jour = premier;
    while jour <= dernier {
        if jour_eligible(p, debut.date(), jour) {
            let base = jour.and_time(debut.time());
            let mut k = 0i64;
            loop {
                let ndt = base + Duration::minutes(k * pas);
                if p.fin.is_some_and(|f| ndt >= f) {
                    break;
                }
                if let Some(t) = vers_local(&tz, &ndt) {
                    if &t >= depuis && &t <= jusqu_a {
                        v.push(t);
                        if v.len() >= OCCURRENCES_MAX {
                            return Err(Erreur::Planification(
                                "plage de calcul des occurrences trop grande".into(),
                            ));
                        }
                    }
                }
                k += 1;
                if pas == 0 || k * pas >= duree {
                    break;
                }
            }
        }
        jour = match jour.succ_opt() {
            Some(j) => j,
            None => break,
        };
    }
    v.sort();
    v.dedup();
    Ok(v)
}

/// Heure locale vers instant : inexistante, +1 h ; ambiguë, la première.
fn vers_local<Tz: TimeZone>(tz: &Tz, ndt: &NaiveDateTime) -> Option<DateTime<Tz>> {
    tz.from_local_datetime(ndt).earliest().or_else(|| {
        tz.from_local_datetime(&(*ndt + Duration::hours(1)))
            .earliest()
    })
}

fn dernier_jour_du_mois(d: NaiveDate) -> u32 {
    let (a, m) = if d.month() == 12 {
        (d.year() + 1, 1)
    } else {
        (d.year(), d.month() + 1)
    };
    NaiveDate::from_ymd_opt(a, m, 1)
        .and_then(|x| x.pred_opt())
        .map_or(31, |x| x.day())
}

/// Le calendrier de `p` (commencé le `debut`) déclenche-t-il le jour `d` ?
fn jour_eligible(p: &Planification, debut: NaiveDate, d: NaiveDate) -> bool {
    if d < debut {
        return false;
    }
    let mois_ok = || p.mois.is_empty() || p.mois.iter().any(|m| m.numero() == d.month());
    let jour_ok = || p.jours.iter().any(|j| j.chrono() == d.weekday());
    let n = i64::from(p.tous_les.max(1));
    match p.type_ {
        TypePlanification::OuvertureSession => false,
        TypePlanification::UneFois => d == debut,
        TypePlanification::Quotidien => (d - debut).num_days() % n == 0,
        TypePlanification::Hebdomadaire => {
            let lundi =
                |x: NaiveDate| x - Duration::days(i64::from(x.weekday().num_days_from_monday()));
            let semaines = (lundi(d) - lundi(debut)).num_days() / 7;
            jour_ok() && semaines % n == 0
        }
        TypePlanification::Mensuel => {
            if !mois_ok() {
                return false;
            }
            match p.semaine_du_mois {
                Some(s) => {
                    if !jour_ok() {
                        return false;
                    }
                    let rang = (d.day() - 1) / 7 + 1;
                    match s {
                        SemaineDuMois::Premiere => rang == 1,
                        SemaineDuMois::Deuxieme => rang == 2,
                        SemaineDuMois::Troisieme => rang == 3,
                        SemaineDuMois::Quatrieme => rang == 4,
                        SemaineDuMois::Derniere => d.day() + 7 > dernier_jour_du_mois(d),
                    }
                }
                None => p.jours_du_mois.iter().any(|j| match j {
                    JourDuMois::Numero(n) => *n == d.day(),
                    JourDuMois::Dernier => d.day() == dernier_jour_du_mois(d),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDateTime};

    fn nd(t: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").unwrap()
    }

    #[test]
    fn quotidien_tous_les_deux_jours_en_utc() {
        let tz = FixedOffset::east_opt(0).unwrap();
        let p = Planification {
            debut: Some(nd("2026-12-01T10:00")),
            tous_les: 2,
            ..Default::default()
        };
        let a = tz.from_local_datetime(&nd("2026-12-01T00:00")).unwrap();
        let b = tz.from_local_datetime(&nd("2026-12-07T23:59")).unwrap();
        let v: Vec<String> = occurrences_tz(&p, &a, &b)
            .unwrap()
            .iter()
            .map(|d| d.format("%d %H:%M").to_string())
            .collect();
        assert_eq!(v, ["01 10:00", "03 10:00", "05 10:00", "07 10:00"]);
    }

    #[test]
    fn dernier_jour() {
        assert_eq!(
            dernier_jour_du_mois(NaiveDate::from_ymd_opt(2028, 2, 3).unwrap()),
            29
        );
        assert_eq!(
            dernier_jour_du_mois(NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()),
            31
        );
        assert_eq!(
            dernier_jour_du_mois(NaiveDate::from_ymd_opt(2026, 4, 3).unwrap()),
            30
        );
    }
}
