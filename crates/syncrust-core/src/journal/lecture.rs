//! Lecture d'un journal `.jsonl` (tolère une fin manquante ou une ligne
//! tronquée) ou d'un ancien `.log` v0.4.
//!
//! Le lot 0 fournit le minimum de compatibilité ([`lire_texte`], utilisé par
//! `syncrust_lire_journal` et par les tests qui lisaient le `.log`) ; le
//! lot A ajoute `lire_journal` (`JournalLu`), `en_html` et `resume`.

use super::schema::{Entete, Evenement, EvenementNotification, Fin, Ligne, Niveau};
use super::{html, texte};
use std::io;
use std::path::{Path, PathBuf};

/// Événements lisibles d'un texte JSONL, et indicateur « incomplet » (pas
/// d'événement `fin`, ou ligne illisible). Les lignes illisibles et les types
/// inconnus sont ignorés.
pub fn evenements_jsonl(contenu: &str) -> (Vec<Evenement>, bool) {
    let mut evenements = Vec::new();
    let mut illisible = false;
    for l in contenu.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<serde_json::Value>(l) {
            Ok(v) => {
                // Types inconnus d'une version plus récente : ignorés.
                if let Ok(e) = serde_json::from_value::<Evenement>(v) {
                    evenements.push(e);
                }
            }
            Err(_) => illisible = true,
        }
    }
    let fin = evenements.iter().any(|e| matches!(e, Evenement::Fin(_)));
    (evenements, illisible || !fin)
}

/// Texte (format v0.4) d'un fichier de journal : rendu des événements pour un
/// `.jsonl`, contenu brut pour tout autre fichier (`.log` v0.4).
pub fn lire_texte(chemin: &Path) -> io::Result<String> {
    let contenu = std::fs::read_to_string(chemin)?;
    if est_jsonl(chemin) {
        Ok(texte::rendre(&evenements_jsonl(&contenu).0))
    } else {
        Ok(contenu)
    }
}

/// Journal lu, tous formats confondus.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalLu {
    pub entete: Option<Entete>,
    pub lignes: Vec<Ligne>,
    pub fin: Option<Fin>,
    pub notifications: Vec<EvenementNotification>,
    /// Pas d'événement `fin`, ou ligne illisible (un `.log` v0.4 n'est jamais « incomplet »).
    pub incomplet: bool,
    /// Tous les événements, dans l'ordre (rendus HTML et JSON).
    pub evenements: Vec<Evenement>,
}

impl JournalLu {
    fn depuis_evenements(evenements: Vec<Evenement>, incomplet: bool) -> JournalLu {
        let mut j = JournalLu {
            entete: None,
            lignes: Vec::new(),
            fin: None,
            notifications: Vec::new(),
            incomplet,
            evenements: Vec::new(),
        };
        for e in &evenements {
            match e {
                Evenement::Debut(d) if j.entete.is_none() => j.entete = Some(d.clone()),
                Evenement::Debut(_) => {}
                Evenement::Ligne(l) => j.lignes.push(l.clone()),
                Evenement::Fin(f) => j.fin = Some(f.clone()),
                Evenement::Notification(n) => j.notifications.push(n.clone()),
            }
        }
        j.evenements = evenements;
        j
    }

    /// Texte au format v0.4.
    pub fn en_texte(&self) -> String {
        texte::rendre(&self.evenements)
    }

    /// Page HTML autonome.
    pub fn en_html(&self) -> crate::erreur::Result<String> {
        html::rendre(&self.evenements)
    }

    /// Tableau JSON des événements (avec `v`).
    pub fn en_json(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.evenements
                .iter()
                .filter_map(|e| {
                    serde_json::to_value(super::schema::LigneJsonl {
                        v: super::schema::VERSION_SCHEMA,
                        e,
                    })
                    .ok()
                })
                .collect(),
        )
    }

    /// Résumé : en-tête et fin.
    pub fn resume(&self) -> String {
        let mut s = String::new();
        if let Some(e) = &self.entete {
            s.push_str(&format!("Profil : {}\n", e.profil));
            s.push_str(&format!(
                "Mode : {}{}\n",
                e.mode,
                if e.simulation { " (simulation)" } else { "" }
            ));
            let d = serde_json::to_value(&e.declencheur)
                .ok()
                .and_then(|v| v.get("type").and_then(|t| t.as_str().map(str::to_string)))
                .unwrap_or_default();
            s.push_str(&format!("Déclencheur : {d}\nDébut : {}\n", e.t));
        }
        match &self.fin {
            Some(f) => {
                s.push_str(&format!(
                    "Fin : {}\nRésultat : {} (code {})\nDurée : {} ms\n",
                    f.t,
                    f.resultat.libelle(),
                    f.code,
                    f.duree_ms
                ));
                for (k, l) in [
                    ("copies", "Copies"),
                    ("suppressions", "Suppressions"),
                    ("erreurs", "Erreurs"),
                    ("avertissements", "Avertissements"),
                    ("conflits", "Conflits"),
                ] {
                    let n = match f.rapport.get(k) {
                        Some(serde_json::Value::Number(n)) => n.as_u64(),
                        Some(serde_json::Value::Array(a)) => Some(a.len() as u64),
                        _ => None,
                    };
                    if let Some(n) = n {
                        s.push_str(&format!("{l} : {n}\n"));
                    }
                }
            }
            None => s.push_str("Résultat : incomplet (pas de fin)\n"),
        }
        s
    }
}

/// Analyse un `.log` v0.4 : `[AAAA-MM-JJ HH:MM:SS] ` + préfixe de niveau.
fn evenements_log(contenu: &str) -> Vec<Evenement> {
    let mut v: Vec<Evenement> = Vec::new();
    for l in contenu.lines() {
        let b = l.as_bytes();
        let entete = b.len() >= 22 && b[0] == b'[' && b[20] == b']' && b[11] == b' ';
        if entete && l.is_char_boundary(22) {
            let t = l[1..20].replacen(' ', "T", 1);
            let reste = &l[22..];
            let (niveau, msg) = if let Some(m) = reste.strip_prefix("AVERTISSEMENT : ") {
                (Niveau::Avertissement, m)
            } else if let Some(m) = reste.strip_prefix("ERREUR : ") {
                (Niveau::Erreur, m)
            } else if let Some(m) = reste.strip_prefix("  ") {
                (Niveau::Detail, m)
            } else {
                (Niveau::Info, reste)
            };
            v.push(Evenement::Ligne(Ligne {
                t,
                niveau,
                msg: msg.to_string(),
            }));
        } else if let Some(Evenement::Ligne(d)) = v.last_mut() {
            d.msg.push('\n');
            d.msg.push_str(l);
        } else {
            v.push(Evenement::Ligne(Ligne {
                t: String::new(),
                niveau: Niveau::Info,
                msg: l.to_string(),
            }));
        }
    }
    v
}

/// Lit un journal `.jsonl` (tolérant) ou un `.log` v0.4.
pub fn lire_journal(chemin: &Path) -> io::Result<JournalLu> {
    let contenu = std::fs::read_to_string(chemin)?;
    if est_jsonl(chemin) {
        let (e, incomplet) = evenements_jsonl(&contenu);
        Ok(JournalLu::depuis_evenements(e, incomplet))
    } else {
        Ok(JournalLu::depuis_evenements(
            evenements_log(&contenu),
            false,
        ))
    }
}

fn est_jsonl(chemin: &Path) -> bool {
    chemin
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
}

/// Dossier des journaux d'un profil : `[journal] dossier` (absolu, ou relatif
/// au dossier du profil), sinon `journaux` à côté du profil.
pub fn dossier_journaux_profil(profil: &crate::Profil, chemin_profil: &Path) -> PathBuf {
    let parent = chemin_profil.parent().unwrap_or_else(|| Path::new("."));
    let d = profil.journal.dossier.trim();
    if d.is_empty() {
        parent.join("journaux")
    } else if Path::new(d).is_absolute() {
        PathBuf::from(d)
    } else {
        parent.join(d)
    }
}

/// Journaux (`.jsonl` et `.log`) d'un dossier, noms triés.
pub fn lister_journaux(dossier: &Path) -> io::Result<Vec<String>> {
    let mut v: Vec<String> = std::fs::read_dir(dossier)?
        .filter_map(|x| x.ok())
        .map(|x| x.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".log") || n.ends_with(".jsonl"))
        .collect();
    v.sort();
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_tronque_incomplet_et_types_inconnus_ignores() {
        let c = "{\"v\":1,\"type\":\"debut\",\"t\":\"2026-01-01T00:00:00.000+01:00\",\"profil\":\"p\",\"mode\":\"miroir\",\"simulation\":true,\"version\":\"0.5.0\"}\n\
                 {\"v\":1,\"type\":\"ligne\",\"t\":\"2026-01-01T00:00:01.000+01:00\",\"niveau\":\"info\",\"msg\":\"Début\"}\n\
                 {\"v\":1,\"type\":\"futur\",\"t\":\"x\"}\n\
                 {\"v\":1,\"type\":\"ligne\",\"t\":\"2026-01-0";
        let (e, incomplet) = evenements_jsonl(c);
        assert_eq!(e.len(), 2);
        assert!(incomplet);
        assert_eq!(texte::rendre(&e), "[2026-01-01 00:00:01] Début\n");
    }
}
