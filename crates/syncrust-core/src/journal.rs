//! Journal texte horodaté (UTC).

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Accumule des lignes de journal en mémoire ; peut s'écrire dans un fichier.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    lignes: Vec<String>,
    verbeux: bool,
}

/// Date civile UTC (a, m, j, h, mi, s) à partir de secondes Unix.
pub fn date_utc(secondes: i64) -> (i64, u32, u32, u32, u32, u32) {
    let jours = secondes.div_euclid(86_400);
    let reste = secondes.rem_euclid(86_400);
    // Algorithme de conversion jours -> date civile (calendrier grégorien).
    let z = jours + 719_468;
    let ere = z.div_euclid(146_097);
    let jde = z.rem_euclid(146_097);
    let ae = (jde - jde / 1460 + jde / 36_524 - jde / 146_096) / 365;
    let a = ae + ere * 400;
    let jda = jde - (365 * ae + ae / 4 - ae / 100);
    let mp = (5 * jda + 2) / 153;
    let j = (jda - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let a = if m <= 2 { a + 1 } else { a };
    (
        a,
        m,
        j,
        (reste / 3600) as u32,
        ((reste % 3600) / 60) as u32,
        (reste % 60) as u32,
    )
}

fn maintenant() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Horodatage lisible `AAAA-MM-JJ HH:MM:SS`.
pub fn horodatage(secondes: i64) -> String {
    let (a, m, j, h, mi, s) = date_utc(secondes);
    format!("{a:04}-{m:02}-{j:02} {h:02}:{mi:02}:{s:02}")
}

/// Horodatage compact pour noms de fichier `AAAAMMJJ-HHMMSS`.
pub fn horodatage_compact(secondes: i64) -> String {
    let (a, m, j, h, mi, s) = date_utc(secondes);
    format!("{a:04}{m:02}{j:02}-{h:02}{mi:02}{s:02}")
}

/// Horodatage compact de l'instant présent.
pub fn horodatage_compact_maintenant() -> String {
    horodatage_compact(maintenant())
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
        let ligne = format!("[{}] {}{}", horodatage(maintenant()), niveau, message);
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
    fn conversion_de_dates() {
        assert_eq!(horodatage(0), "1970-01-01 00:00:00");
        assert_eq!(horodatage(951_782_400 + 3661), "2000-02-29 01:01:01");
        assert_eq!(horodatage_compact(1_767_225_600), "20260101-000000");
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
