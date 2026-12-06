//! Volumes : énumération et résolution des variables `%LABEL=…%` et voisines.
//!
//! Lot 0 : types et signature figés, corps en BOUCHON. Le lot C écrit
//! l'énumération Windows (`FindFirstVolumeW`…) et la résolution.

/// Un volume du système.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoVolume {
    /// Chemin `\\?\Volume{GUID}\`.
    pub chemin_guid: String,
    /// Points de montage (`E:\`, dossiers montés).
    pub points_montage: Vec<String>,
    pub etiquette: String,
    /// Numéro de série du volume.
    pub serie: u32,
}

/// Résout une variable de volume (`LABEL=x`, `SERIAL=x`, `LABELOF=E:`…)
/// d'après `volumes`. `None` : ce n'est pas une variable de volume ; `Some(Err)` :
/// volume introuvable ou ambigu (sauf `ignorer_err`). Fonction pure.
/// Bouchon : `None` pour tout.
pub fn resoudre(
    variable: &str,
    volumes: &[InfoVolume],
    ignorer_err: bool,
) -> Option<Result<String, String>> {
    let _ = (variable, volumes, ignorer_err);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bouchon_ne_resout_rien() {
        assert!(resoudre("LABEL=SAUVEGARDE", &[], false).is_none());
    }
}
