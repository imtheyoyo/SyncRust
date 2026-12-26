//! Fuseau « Europe/Paris » écrit à la main pour les tests (règle de l'Union
//! européenne : heure d'été du dernier dimanche de mars à 01:00 UTC au dernier
//! dimanche d'octobre à 01:00 UTC), sans dépendre du fuseau de la machine.

#![allow(dead_code)]

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, TimeZone,
    Weekday,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paris;

fn dernier_dimanche(annee: i32, mois: u32) -> NaiveDate {
    let mut d = NaiveDate::from_ymd_opt(annee, mois + 1, 1)
        .unwrap()
        .pred_opt()
        .unwrap();
    while d.weekday() != Weekday::Sun {
        d = d.pred_opt().unwrap();
    }
    d
}

fn ete_utc(utc: &NaiveDateTime) -> bool {
    let a = utc.year();
    let debut = dernier_dimanche(a, 3).and_hms_opt(1, 0, 0).unwrap();
    let fin = dernier_dimanche(a, 10).and_hms_opt(1, 0, 0).unwrap();
    *utc >= debut && *utc < fin
}

fn hiver() -> FixedOffset {
    FixedOffset::east_opt(3600).unwrap()
}
fn ete() -> FixedOffset {
    FixedOffset::east_opt(7200).unwrap()
}

impl TimeZone for Paris {
    type Offset = FixedOffset;
    fn from_offset(_: &FixedOffset) -> Self {
        Paris
    }
    #[allow(deprecated)]
    fn offset_from_local_date(&self, local: &NaiveDate) -> LocalResult<FixedOffset> {
        self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
    }
    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
        let candidats: Vec<FixedOffset> = [hiver(), ete()]
            .into_iter()
            .filter(|o| {
                let utc = *local - Duration::seconds(i64::from(o.local_minus_utc()));
                self.offset_from_utc_datetime(&utc) == *o
            })
            .collect();
        match candidats.as_slice() {
            [] => LocalResult::None,
            [o] => LocalResult::Single(*o),
            // Ambiguë : la première occurrence est à l'heure d'été.
            [a, b] => {
                if a.local_minus_utc() > b.local_minus_utc() {
                    LocalResult::Ambiguous(*a, *b)
                } else {
                    LocalResult::Ambiguous(*b, *a)
                }
            }
            _ => unreachable!(),
        }
    }
    #[allow(deprecated)]
    fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&utc.and_hms_opt(12, 0, 0).unwrap())
    }
    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        if ete_utc(utc) {
            ete()
        } else {
            hiver()
        }
    }
}

/// Instant à Paris depuis `AAAA-MM-JJTHH:MM` (première occurrence si ambiguë).
pub fn paris(t: &str) -> DateTime<Paris> {
    let n = NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S"))
        .unwrap();
    Paris.from_local_datetime(&n).earliest().unwrap()
}

/// Rendu `AAAA-MM-JJ HH:MM+HH:MM` (décalage visible).
pub fn rendu(v: &[DateTime<Paris>]) -> Vec<String> {
    v.iter()
        .map(|d| d.format("%Y-%m-%d %H:%M%:z").to_string())
        .collect()
}
