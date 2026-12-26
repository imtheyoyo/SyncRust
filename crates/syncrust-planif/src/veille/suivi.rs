//! Signalement des exécutions planifiées manquées par la veille
//! (`docs/PLAN_v0.5.md` §5.3, P11).
//!
//! La veille relit les tâches de profil du dossier du Planificateur (tous les
//! profils planifiés, surveillés ou non par ailleurs) au démarrage, à la
//! sortie de veille de l'ordinateur et toutes les 10 min. Une occurrence n'est
//! signalée qu'une fois, même si la veille est relancée : l'heure de la
//! dernière vérification est gardée dans `data\veille\manquees.json`.
//!
//! Rien n'est relancé ici : le rattrapage reste confié au Planificateur
//! (`StartWhenAvailable`).

use super::instance::dossier_veille;
use crate::manquees::{manquees, GRACE};
use crate::tache::{date_enregistrement, gestion::chemin_relocalise, GenreTache, Planificateur};
use chrono::{DateTime, Duration, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::{historique, journal::schema::horodater, Erreur, Profil, Result};

/// Période des vérifications.
pub const PERIODE: std::time::Duration = std::time::Duration::from_secs(600);

/// Connexion au Planificateur (injectée : faux planificateur dans les tests).
pub type Connexion = Arc<dyn Fn() -> Result<Box<dyn Planificateur>> + Send + Sync>;

/// Accès aux tâches planifiées, pour le suivi des exécutions manquées.
#[derive(Clone)]
pub struct AccesTaches {
    pub connecter: Connexion,
    /// Dossier des données où les tâches écrivent leur historique (les tâches
    /// de profil utilisent toujours les données par défaut).
    pub donnees: PathBuf,
    /// Exécutable actuel des tâches (profil relocalisé, clé USB).
    pub exe: PathBuf,
}

/// Exécutions manquées d'un profil.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manquees {
    /// Nom du profil.
    pub profil: String,
    /// Occurrences, de la plus ancienne à la plus récente.
    pub occurrences: Vec<DateTime<Local>>,
    /// `[notifications] signaler_manquees` du profil.
    pub notifier: bool,
    /// Rattrapage par Windows demandé (`[planification] rattrapage`).
    pub rattrapage: bool,
}

impl Manquees {
    /// Occurrences lisibles : les 5 dernières, puis le nombre des autres.
    pub fn liste(&self) -> String {
        let n = self.occurrences.len();
        let autres = n.saturating_sub(5);
        let mut v: Vec<String> = self.occurrences[autres..]
            .iter()
            .map(|d| d.format("%d/%m/%Y %H:%M").to_string())
            .collect();
        if autres > 0 {
            v.push(format!("et {autres} plus ancienne(s)"));
        }
        v.join(", ")
    }
}

/// Contenu de `data\veille\manquees.json`.
#[derive(Debug, Serialize, Deserialize)]
struct Marque {
    derniere_verification: String,
}

fn chemin_marque(donnees: &Path) -> PathBuf {
    dossier_veille(donnees).join("manquees.json")
}

fn lire_marque(donnees: &Path) -> Option<DateTime<Local>> {
    let t = std::fs::read_to_string(chemin_marque(donnees)).ok()?;
    let m: Marque = serde_json::from_str(&t).ok()?;
    DateTime::parse_from_rfc3339(&m.derniere_verification)
        .ok()
        .map(|d| d.with_timezone(&Local))
}

fn ecrire_marque(donnees: &Path, t: &DateTime<Local>) -> Result<()> {
    let c = chemin_marque(donnees);
    let tmp = c.with_extension("json.tmp");
    let texte = serde_json::to_string(&Marque {
        derniere_verification: horodater(t),
    })
    .map_err(|e| Erreur::Planification(e.to_string()))?;
    if let Some(d) = c.parent() {
        std::fs::create_dir_all(d).map_err(|e| Erreur::io(d, e))?;
    }
    std::fs::write(&tmp, texte)
        .and_then(|_| std::fs::rename(&tmp, &c))
        .map_err(|e| Erreur::io(&c, e))
}

/// Exécutions manquées depuis la dernière vérification. `donnees` : dossier
/// des données de la veille (marque). Une tâche sans date d'enregistrement
/// lisible n'est suivie qu'à partir de la première vérification.
pub fn verifier(
    acces: &AccesTaches,
    dossier: &str,
    donnees: &Path,
    maintenant: DateTime<Local>,
) -> Result<Vec<Manquees>> {
    let maintenant = maintenant.with_nanosecond(0).unwrap_or(maintenant);
    // Une vérification couvre les occurrences antérieures à « elle − 12 min » ;
    // la suivante reprend exactement à cette borne (comprise). Une marque dans
    // le futur (horloge reculée) est ignorée.
    let reprise = lire_marque(donnees)
        .filter(|m| *m <= maintenant)
        .map(|m| m - GRACE - Duration::milliseconds(1));
    let dossier = crate::tache::normaliser_dossier(dossier)?;
    let mut v = Vec::new();
    for t in (acces.connecter)()?.lister(&dossier)? {
        let Some(d) = t.donnees.as_ref().filter(|d| d.genre == GenreTache::Profil) else {
            continue;
        };
        let (Some(id), Some(chemin)) = (d.id.as_deref(), d.profil.as_deref()) else {
            continue;
        };
        let charger = |c: &str| Profil::charger(Path::new(c)).ok();
        let Some(p) = charger(chemin).or_else(|| {
            charger(&chemin_relocalise(
                chemin,
                &d.exe,
                &acces.exe.to_string_lossy(),
            )?)
        }) else {
            continue; // Tâche orpheline : signalée par `syncrust taches`.
        };
        let Some(pl) = p
            .planification
            .as_ref()
            .filter(|_| p.id.as_deref() == Some(id))
        else {
            continue;
        };
        let enregistree =
            date_enregistrement(&t.xml).and_then(|e| Local.from_local_datetime(&e).earliest());
        let Some(depuis) = enregistree.max(reprise) else {
            continue;
        };
        let h = historique::lire(&acces.donnees, id).unwrap_or_default();
        let occurrences = manquees(pl, &h, depuis, maintenant)?;
        if !occurrences.is_empty() {
            v.push(Manquees {
                profil: p.nom.clone(),
                occurrences,
                notifier: p.notifications.signaler_manquees,
                rattrapage: pl.rattrapage,
            });
        }
    }
    ecrire_marque(donnees, &maintenant)?;
    Ok(v)
}
