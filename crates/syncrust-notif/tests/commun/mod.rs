//! Outils communs aux tests des notifications.
#![allow(dead_code)]

use chrono::{Local, TimeZone};
use std::path::PathBuf;
use std::sync::Arc;
use syncrust_core::{Coffre, Declenchement, FinExecution, Mode, Profil, Rapport, Secret};

/// Données d'une fin d'exécution fictive.
pub struct Donnees {
    pub profil: Profil,
    pub rapport: Rapport,
    pub code: i32,
    pub simulation: bool,
    pub declencheur: Declenchement,
    pub jsonl: Option<PathBuf>,
    pub html: Option<PathBuf>,
}

impl Donnees {
    pub fn nouvelles(nom: &str) -> Donnees {
        Donnees {
            profil: Profil::nouveau(nom, "g", "d", Mode::Miroir),
            rapport: Rapport {
                copies: 3,
                suppressions: 1,
                octets: 1234,
                ..Rapport::default()
            },
            code: 0,
            simulation: false,
            declencheur: Declenchement::Planificateur,
            jsonl: None,
            html: None,
        }
    }

    pub fn fin(&self) -> FinExecution<'_> {
        FinExecution {
            profil: &self.profil,
            rapport: &self.rapport,
            code: self.code,
            declencheur: &self.declencheur,
            simulation: self.simulation,
            debut: Local.with_ymd_and_hms(2026, 12, 14, 21, 30, 0).unwrap(),
            fin: Local.with_ymd_and_hms(2026, 12, 14, 21, 31, 5).unwrap(),
            journal_jsonl: self.jsonl.as_deref(),
            journal_html: self.html.as_deref(),
        }
    }
}

/// Coffre en mémoire avec des entrées `(nom, utilisateur, mot de passe)`.
pub fn coffre(entrees: &[(&str, &str, &str)]) -> Arc<Coffre> {
    let mut c = Coffre::en_memoire();
    for (n, u, m) in entrees {
        c.definir(n, Secret::nouveau(u, m)).unwrap();
    }
    Arc::new(c)
}
