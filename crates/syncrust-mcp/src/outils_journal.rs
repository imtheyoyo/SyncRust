//! Outils MCP de la v0.5, lot A : formats de `syncrust_lire_journal` et
//! `syncrust_journal_purger` (rotation à la demande).

use crate::outils::{charger, relatif, texte, Config};
use serde_json::{json, Value};
use std::path::Path;
use syncrust_core::journal::{dossier_journaux_profil, lire_journal, lister_journaux, rotation};

/// Descriptions des outils de ce module (format `tools/list`).
pub fn liste() -> Vec<Value> {
    vec![json!({
        "name": "syncrust_journal_purger",
        "description": "Applique la rotation des journaux d'un profil ([journal] garder_nombre, garder_jours) ; renvoie les fichiers supprimés.",
        "inputSchema": {"type":"object","properties":{"profil":{"type":"string"}},"required":["profil"]}
    })]
}

/// `syncrust_lire_journal` : dossier (liste), fichier `.jsonl` (selon `format`),
/// autre fichier (brut).
pub fn lire(chemin: &Path, a: &Value) -> Result<Value, String> {
    if chemin.is_dir() {
        return Ok(json!(lister_journaux(chemin).map_err(|e| e.to_string())?));
    }
    let format = a.get("format").and_then(Value::as_str).unwrap_or("texte");
    if !matches!(format, "texte" | "json" | "html" | "resume") {
        return Err(format!(
            "format inconnu : {format} (texte, json, html ou resume)"
        ));
    }
    let brut = !chemin
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"));
    // `.log` v0.4 ou autre fichier : brut, sauf si un autre format est demandé
    // pour un `.log` (analysé).
    if brut && format == "texte" {
        return Ok(json!(
            syncrust_core::journal::lire_texte(chemin).map_err(|e| e.to_string())?
        ));
    }
    let j = lire_journal(chemin).map_err(|e| e.to_string())?;
    Ok(match format {
        "json" => j.en_json(),
        "html" => json!(j.en_html().map_err(|e| e.to_string())?),
        "resume" => json!(j.resume()),
        _ => json!(j.en_texte()),
    })
}

/// Appelle l'outil `nom` s'il appartient à ce module, sinon `None`.
pub fn appeler(
    nom: &str,
    args: &Value,
    racine: &Path,
    cfg: &Config,
) -> Option<Result<Value, String>> {
    match nom {
        "syncrust_journal_purger" => Some(purger(args, racine, cfg)),
        _ => None,
    }
}

fn purger(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    texte(a, "profil")?;
    let (p, chemin) = charger(racine, a, cfg)?;
    let oj = &p.journal;
    let dossier = dossier_journaux_profil(&p, &chemin);
    // Sous confinement : un dossier hors de la racine est refusé.
    let hors = dossier
        .components()
        .any(|c| c == std::path::Component::ParentDir)
        || !dossier.starts_with(racine)
        // Liens résolus : un dossier de la racine qui mène ailleurs.
        || !syncrust_core::est_confine(&dossier, racine);
    if hors {
        return Err("journal.dossier hors du dossier autorisé".into());
    }
    if !dossier.is_dir() {
        return Ok(json!({"supprimes":[],"avertissements":[]}));
    }
    let (supprimes, avert) = rotation::appliquer(
        &dossier,
        &p.nom_fichier(),
        oj.garder_nombre,
        oj.garder_jours,
        None,
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({
        "supprimes": supprimes.iter().map(|f| relatif(racine, f)).collect::<Vec<_>>(),
        "avertissements": avert,
    }))
}
