//! Accroche des notifications de fin d'exécution (v0.5,
//! `docs/PLAN_v0.5.md` §6 et §9).
//!
//! Le cœur reste sans réseau : il appelle un [`Notificateur`] injecté
//! ([`crate::OptionsLancement::notificateur`]) après l'événement `fin` du
//! journal, et écrit chaque [`ResultatNotification`] dans le JSONL. Le
//! notificateur réel (toasts, webhooks, e-mail) est dans le crate
//! `syncrust-notif` ; [`NotificateurMemoire`] sert aux tests.

use crate::executer::Rapport;
use crate::profil::Profil;
use crate::session::Declenchement;
use chrono::{DateTime, Local};
use std::path::Path;
use std::sync::Mutex;

/// Tout ce qu'un notificateur sait d'une exécution terminée.
#[derive(Debug, Clone, Copy)]
pub struct FinExecution<'a> {
    /// Profil tel que chargé (variables non développées).
    pub profil: &'a Profil,
    pub rapport: &'a Rapport,
    /// Code de retour (0 à 3).
    pub code: i32,
    pub declencheur: &'a Declenchement,
    pub simulation: bool,
    pub debut: DateTime<Local>,
    pub fin: DateTime<Local>,
    /// JSONL de l'exécution (état AVANT les événements `notification`).
    pub journal_jsonl: Option<&'a Path>,
    /// Rendu HTML, s'il a été produit.
    pub journal_html: Option<&'a Path>,
}

/// Résultat d'un canal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultatNotification {
    /// `toast`, `webhook`, `email`…
    pub canal: String,
    pub reussi: bool,
    /// Message court, sans aucun secret (URL réduite, jeton masqué).
    pub message: String,
}

/// Canal(aux) de notification injecté(s) dans le moteur.
pub trait Notificateur: Send + Sync {
    /// Notifie la fin d'une exécution. Ne panique pas, ne bloque pas plus que
    /// les délais configurés ; jamais de secret dans `message`. Un échec est
    /// un résultat `reussi: false`, jamais une erreur : le code de retour de
    /// l'exécution ne change pas (P5).
    fn notifier(&self, fin: &FinExecution<'_>) -> Vec<ResultatNotification>;
}

/// Appel reçu par [`NotificateurMemoire`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppelNotification {
    pub profil: String,
    pub code: i32,
    pub declencheur: Declenchement,
    pub simulation: bool,
    /// Vrai si l'événement `fin` était déjà dans le JSONL au moment de l'appel.
    pub fin_ecrite: bool,
}

/// Faux notificateur (tests) : mémorise les appels et rend des résultats fixés.
#[derive(Debug, Default)]
pub struct NotificateurMemoire {
    resultats: Vec<ResultatNotification>,
    appels: Mutex<Vec<AppelNotification>>,
}

impl NotificateurMemoire {
    /// Notificateur qui rend `resultats` à chaque appel.
    pub fn nouveau(resultats: Vec<ResultatNotification>) -> Self {
        NotificateurMemoire {
            resultats,
            appels: Mutex::new(Vec::new()),
        }
    }

    /// Appels reçus, dans l'ordre.
    pub fn appels(&self) -> Vec<AppelNotification> {
        self.appels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Notificateur for NotificateurMemoire {
    fn notifier(&self, fin: &FinExecution<'_>) -> Vec<ResultatNotification> {
        let fin_ecrite = fin
            .journal_jsonl
            .and_then(|j| std::fs::read_to_string(j).ok())
            .is_some_and(|t| t.contains("\"type\":\"fin\""));
        self.appels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(AppelNotification {
                profil: fin.profil.nom.clone(),
                code: fin.code,
                declencheur: fin.declencheur.clone(),
                simulation: fin.simulation,
                fin_ecrite,
            });
        self.resultats.clone()
    }
}
