//! Lecture d'un journal `.jsonl` (tolère une fin manquante ou une ligne
//! tronquée) ou d'un ancien `.log` v0.4.
//!
//! Le lot 0 fournit le minimum de compatibilité ([`lire_texte`], utilisé par
//! `syncrust_lire_journal` et par les tests qui lisaient le `.log`) ; le
//! lot A ajoute `lire_journal` (`JournalLu`), `en_html` et `resume`.

use super::schema::Evenement;
use super::texte;
use std::io;
use std::path::Path;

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
    let jsonl = chemin
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"));
    if jsonl {
        Ok(texte::rendre(&evenements_jsonl(&contenu).0))
    } else {
        Ok(contenu)
    }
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
