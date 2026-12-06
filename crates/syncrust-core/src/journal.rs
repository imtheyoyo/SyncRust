//! Journal texte horodaté (heure locale).

use std::fs;
use std::io;
use std::path::Path;

use chrono::{DateTime, Local, TimeZone};

/// Accumule des lignes de journal en mémoire ; peut s'écrire dans un fichier.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    lignes: Vec<String>,
    verbeux: bool,
}

/// Date locale au format `AAAA-MM-JJ HH:MM:SS`.
pub fn formater(date: &DateTime<Local>) -> String {
    date.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Date locale au format compact `AAAAMMJJ-HHMMSS`.
pub fn formater_compact(date: &DateTime<Local>) -> String {
    date.format("%Y%m%d-%H%M%S").to_string()
}

/// Instant correspondant à des secondes Unix, en heure locale.
fn local_depuis(secondes: i64) -> DateTime<Local> {
    Local
        .timestamp_opt(secondes, 0)
        .single()
        .unwrap_or_else(Local::now)
}

/// Horodatage lisible `AAAA-MM-JJ HH:MM:SS`, en heure locale.
pub fn horodatage(secondes: i64) -> String {
    formater(&local_depuis(secondes))
}

/// Horodatage compact pour noms de fichier `AAAAMMJJ-HHMMSS`, en heure locale.
pub fn horodatage_compact(secondes: i64) -> String {
    formater_compact(&local_depuis(secondes))
}

/// Horodatage compact de l'instant présent (heure locale).
pub fn horodatage_compact_maintenant() -> String {
    formater_compact(&Local::now())
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Active ou non les lignes détaillées (une par fichier).
    pub fn avec_verbeux(mut self, verbeux: bool) -> Self {
        self.verbeux = verbeux;
        self
    }

    pub fn est_verbeux(&self) -> bool {
        self.verbeux
    }

    fn ajouter(&mut self, niveau: &str, message: &str) {
        let ligne = format!("[{}] {}{}", formater(&Local::now()), niveau, message);
        self.lignes.push(ligne);
    }

    /// Ligne d'information.
    pub fn info(&mut self, message: &str) {
        self.ajouter("", message);
    }

    /// Ligne d'avertissement.
    pub fn avertissement(&mut self, message: &str) {
        self.ajouter("AVERTISSEMENT : ", message);
    }

    /// Ligne d'erreur.
    pub fn erreur(&mut self, message: &str) {
        self.ajouter("ERREUR : ", message);
    }

    /// Ligne détaillée, écrite seulement en mode verbeux.
    pub fn detail(&mut self, message: &str) {
        if self.verbeux {
            self.ajouter("  ", message);
        }
    }

    pub fn lignes(&self) -> &[String] {
        &self.lignes
    }

    /// Contenu complet, une ligne par entrée.
    pub fn contenu(&self) -> String {
        let mut s = self.lignes.join("\n");
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }

    /// Écrit le journal dans un fichier (le dossier parent est créé au besoin).
    pub fn ecrire_fichier(&self, chemin: &Path) -> io::Result<()> {
        if let Some(parent) = chemin.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(chemin, self.contenu())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_en_heure_locale() {
        let date = Local.with_ymd_and_hms(2000, 2, 29, 1, 1, 1).unwrap();
        assert_eq!(formater(&date), "2000-02-29 01:01:01");
        assert_eq!(formater_compact(&date), "20000229-010101");
        let date = Local.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        assert_eq!(formater_compact(&date), "20260101-000000");
    }

    #[test]
    fn horodatage_depuis_secondes_est_local() {
        let attendu = Local.timestamp_opt(1_767_225_600, 0).unwrap();
        assert_eq!(horodatage(1_767_225_600), formater(&attendu));
        assert_eq!(
            horodatage_compact(1_767_225_600),
            formater_compact(&attendu)
        );
    }

    #[test]
    fn lignes_horodatees() {
        let mut j = Journal::new();
        j.info("x");
        let l = &j.lignes()[0];
        assert!(l.starts_with('[') && l.as_bytes()[11] == b' ' && l.contains("] x"));
    }

    #[test]
    fn detail_seulement_en_verbeux() {
        let mut j = Journal::new();
        j.info("début");
        j.detail("copie a");
        assert_eq!(j.lignes().len(), 1);
        let mut v = Journal::new().avec_verbeux(true);
        v.detail("copie a");
        v.erreur("oups");
        assert_eq!(v.lignes().len(), 2);
        assert!(v.lignes()[1].contains("ERREUR : oups"));
    }

    #[test]
    fn ecriture_fichier() {
        let d = tempfile::tempdir().unwrap();
        let mut j = Journal::new();
        j.info("bonjour");
        let f = d.path().join("sous").join("j.log");
        j.ecrire_fichier(&f).unwrap();
        assert!(std::fs::read_to_string(f).unwrap().contains("bonjour"));
    }
}
