//! Historique des exécutions d'un profil identifié (v0.5,
//! `docs/PLAN_v0.5.md` §1.5 et §5.3) : `data\planif\historique\<id>.jsonl`.
//!
//! Le moteur ajoute une ligne au début de chaque exécution (réelle ou
//! simulée) et une à la fin (avec le code). Il sert au calcul des exécutions
//! manquées (`syncrust-planif`) et à `syncrust taches`. Chaque ligne est
//! ajoutée d'un seul `write` en mode ajout : une exécution concurrente
//! (autre profil, même fichier impossible : un fichier par `id`) ou un
//! processus tué ne laissent au pire qu'une dernière ligne tronquée, ignorée
//! à la lecture.

use crate::profil_v05::id_valide;
use crate::session::Declenchement;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Dates RFC 3339 locales (chrono est compilé sans `serde`).
mod rfc3339 {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &DateTime<Local>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::journal::schema::horodater(d))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Local>, D::Error> {
        let t = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&t)
            .map(|x| x.with_timezone(&Local))
            .map_err(serde::de::Error::custom)
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            d: &Option<DateTime<Local>>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            match d {
                Some(d) => super::serialize(d, s),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<DateTime<Local>>, D::Error> {
            let t = Option::<String>::deserialize(d)?;
            t.map(|t| {
                DateTime::parse_from_rfc3339(&t)
                    .map(|x| x.with_timezone(&Local))
                    .map_err(serde::de::Error::custom)
            })
            .transpose()
        }
    }
}

/// Une exécution : ligne de début (`fin` et `code` absents) ou de fin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntreeHistorique {
    #[serde(with = "rfc3339")]
    pub debut: DateTime<Local>,
    #[serde(default, with = "rfc3339::option")]
    pub fin: Option<DateTime<Local>>,
    #[serde(default)]
    pub code: Option<i32>,
    #[serde(default)]
    pub declencheur: Declenchement,
    pub simulation: bool,
}

/// Fichier d'historique d'un profil : `<dossier_donnees>\planif\historique\<id>.jsonl`.
pub fn chemin(dossier_donnees: &Path, id: &str) -> io::Result<PathBuf> {
    if !id_valide(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("identifiant de profil invalide pour l'historique : « {id} »"),
        ));
    }
    Ok(dossier_donnees
        .join("planif")
        .join("historique")
        .join(format!("{id}.jsonl")))
}

/// Ajoute une ligne à l'historique du profil `id` (dossiers créés au besoin).
pub fn ajouter(dossier_donnees: &Path, id: &str, e: &EntreeHistorique) -> io::Result<()> {
    let chemin = chemin(dossier_donnees, id)?;
    if let Some(parent) = chemin.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut ligne = serde_json::to_string(e).map_err(io::Error::other)?;
    ligne.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&chemin)?;
    f.write_all(ligne.as_bytes())
}

/// Lit l'historique du profil `id` (absent : vide). Une ligne de fin complète
/// la ligne de début de même `debut` ; les lignes illisibles sont ignorées.
/// Ordre : celui des débuts dans le fichier.
pub fn lire(dossier_donnees: &Path, id: &str) -> io::Result<Vec<EntreeHistorique>> {
    let chemin = chemin(dossier_donnees, id)?;
    let texte = match std::fs::read_to_string(&chemin) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut v: Vec<EntreeHistorique> = Vec::new();
    for l in texte.lines() {
        let Ok(e) = serde_json::from_str::<EntreeHistorique>(l) else {
            continue;
        };
        match v
            .iter_mut()
            .rev()
            .find(|x| x.debut == e.debut && x.fin.is_none())
        {
            Some(x) if e.fin.is_some() => {
                x.fin = e.fin;
                x.code = e.code;
            }
            _ => v.push(e),
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn debut_puis_fin_fusionnes() {
        let d = tempfile::tempdir().unwrap();
        let t0 = Local.with_ymd_and_hms(2026, 12, 2, 10, 5, 0).unwrap();
        let t1 = Local.with_ymd_and_hms(2026, 12, 2, 10, 6, 0).unwrap();
        let debut = EntreeHistorique {
            debut: t0,
            fin: None,
            code: None,
            declencheur: Declenchement::Planificateur,
            simulation: false,
        };
        ajouter(d.path(), "abc", &debut).unwrap();
        assert_eq!(lire(d.path(), "abc").unwrap(), vec![debut.clone()]);
        ajouter(
            d.path(),
            "abc",
            &EntreeHistorique {
                fin: Some(t1),
                code: Some(0),
                ..debut.clone()
            },
        )
        .unwrap();
        // Ligne tronquée (processus tué) : ignorée.
        let f = chemin(d.path(), "abc").unwrap();
        let mut texte = std::fs::read_to_string(&f).unwrap();
        texte.push_str("{\"debut\":\"2026-12-0");
        std::fs::write(&f, texte).unwrap();
        let h = lire(d.path(), "abc").unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].fin, h[0].code), (Some(t1), Some(0)));
        assert!(lire(d.path(), "absent").unwrap().is_empty());
        assert!(
            f.ends_with("planif/historique/abc.jsonl")
                || f.ends_with("planif\\historique\\abc.jsonl")
        );
    }

    #[test]
    fn identifiant_invalide_refuse() {
        let d = tempfile::tempdir().unwrap();
        assert!(chemin(d.path(), "../x").is_err());
        assert!(lire(d.path(), "a/b").is_err());
    }
}
