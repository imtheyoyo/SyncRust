//! Rotation des journaux d'un profil (`docs/PLAN_v0.5.md` §4.4) : N journaux,
//! D jours distincts, motif de nom exact, jamais le journal en cours, jamais à
//! travers un lien.

use crate::erreur::{Erreur, Result};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Motif des noms de journaux d'un profil : exactement
/// `<base>_AAAAMMJJ-HHMMSS[_n].{jsonl,html,log}`. Le journal de `Photos_NAS`
/// n'est donc jamais pris pour un journal de `Photos`.
#[derive(Debug, Clone)]
pub struct Motif(Regex);

/// Nom de journal analysé. L'ordre est chronologique (horodatage, puis numéro).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NomJournal {
    /// `AAAAMMJJHHMMSS`.
    pub horodatage: String,
    /// Suffixe `_n` (1 sans suffixe).
    pub numero: u32,
    /// Nom de base sans extension.
    pub nom: String,
    pub extension: String,
}

impl Motif {
    /// Motif des journaux de base `base` ([`crate::Profil::nom_fichier`]).
    pub fn nouveau(base: &str) -> Result<Motif> {
        Regex::new(&format!(
            r"^({}_(\d{{8}})-(\d{{6}})(?:_(\d+))?)\.(jsonl|html|log)$",
            regex::escape(base)
        ))
        .map(Motif)
        .map_err(|e| Erreur::Profil(e.to_string()))
    }

    /// `nom` est-il celui d'un journal de cette base ?
    pub fn analyser(&self, nom: &str) -> Option<NomJournal> {
        let c = self.0.captures(nom)?;
        Some(NomJournal {
            horodatage: format!("{}{}", &c[2], &c[3]),
            numero: c.get(4).and_then(|m| m.as_str().parse().ok()).unwrap_or(1),
            nom: c[1].to_string(),
            extension: c[5].to_string(),
        })
    }
}

/// `nom` a-t-il la forme exacte d'un journal, quel que soit le profil ?
/// (Casse indifférente : les clés d'un scan sont en minuscules.)
pub fn est_nom_de_journal(nom: &str) -> bool {
    let nom = nom.to_ascii_lowercase();
    let Some((tige, "jsonl" | "html" | "log")) = nom.rsplit_once('.') else {
        return false;
    };
    let chiffres = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
    let horodate = |t: &str| {
        t.rsplit_once('_').is_some_and(|(base, h)| {
            !base.is_empty()
                && h.split_once('-')
                    .is_some_and(|(j, s)| chiffres(j, 8) && chiffres(s, 6))
        })
    };
    horodate(tige)
        || tige.rsplit_once('_').is_some_and(|(t, n)| {
            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && horodate(t)
        })
}

/// Un groupe = une exécution (même nom de base, extensions `.jsonl`, `.html`, `.log`).
struct Groupe {
    /// Nom de base sans extension.
    nom: String,
    /// `AAAAMMJJ`.
    jour: String,
    fichiers: Vec<PathBuf>,
}

/// Applique la rotation dans `dossier` aux journaux de base `base`
/// (`<base>_AAAAMMJJ-HHMMSS[_n].{jsonl,html,log}`), en gardant au plus
/// `garder_nombre` exécutions (0 = illimité) et celles des `garder_jours`
/// derniers jours distincts (0 = illimité). Le groupe `en_cours` (nom de base
/// sans extension) n'est jamais supprimé. Renvoie les fichiers supprimés et
/// les avertissements (suppressions impossibles).
pub fn appliquer(
    dossier: &Path,
    base: &str,
    garder_nombre: u32,
    garder_jours: u32,
    en_cours: Option<&str>,
) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let mut supprimes = Vec::new();
    let mut avertissements = Vec::new();
    if garder_nombre == 0 && garder_jours == 0 {
        return Ok((supprimes, avertissements));
    }
    let motif = Motif::nouveau(base)?;

    // Clé de tri : (date-heure, numéro de suffixe).
    let mut groupes: BTreeMap<(String, u32), Groupe> = BTreeMap::new();
    for entree in std::fs::read_dir(dossier)
        .map_err(|e| Erreur::Profil(format!("lecture du dossier des journaux : {e}")))?
    {
        let Ok(entree) = entree else { continue };
        let nom = entree.file_name().to_string_lossy().into_owned();
        let Some(j) = motif.analyser(&nom) else {
            continue;
        };
        // Fichiers ordinaires seulement : jamais un lien, jamais un dossier.
        match std::fs::symlink_metadata(entree.path()) {
            Ok(m) if m.file_type().is_file() => {}
            _ => continue,
        }
        groupes
            .entry((j.horodatage.clone(), j.numero))
            .or_insert_with(|| Groupe {
                nom: j.nom,
                jour: j.horodatage[..8].to_string(),
                fichiers: Vec::new(),
            })
            .fichiers
            .push(entree.path());
    }
    // Du plus récent au plus ancien.
    let ordonnes: Vec<&Groupe> = groupes.values().rev().collect();

    let jours_gardes: Option<BTreeSet<&str>> = (garder_jours > 0).then(|| {
        let distincts: BTreeSet<&str> = ordonnes.iter().map(|g| g.jour.as_str()).collect();
        distincts
            .into_iter()
            .rev()
            .take(garder_jours as usize)
            .collect()
    });

    for (rang, g) in ordonnes.iter().enumerate() {
        if en_cours == Some(g.nom.as_str()) {
            continue;
        }
        let garde_n = garder_nombre == 0 || rang < garder_nombre as usize;
        let garde_j = jours_gardes
            .as_ref()
            .is_none_or(|j| j.contains(g.jour.as_str()));
        if garde_n && garde_j {
            continue;
        }
        for f in &g.fichiers {
            match std::fs::remove_file(f) {
                Ok(()) => supprimes.push(f.clone()),
                Err(e) => avertissements.push(format!(
                    "Rotation : suppression impossible de {} : {e}",
                    f.file_name().unwrap_or_default().to_string_lossy()
                )),
            }
        }
    }
    supprimes.sort();
    Ok((supprimes, avertissements))
}
