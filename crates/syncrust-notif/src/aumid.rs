//! Identifiant des toasts (AUMID) d'une application portable non empaquetée
//! (`docs/PLAN_v0.5.md` §6.2, décision P1 acceptée par l'utilisateur).
//!
//! Windows n'affiche les toasts d'une application non empaquetée que si son
//! AUMID est inscrit. SyncRust écrit **une seule clé**, sous **HKCU
//! uniquement** (jamais HKLM), et **seulement** sur commande explicite :
//!
//! - `syncrust notifications enregistrer` : crée
//!   `HKCU\Software\Classes\AppUserModelId\<aumid>` (`DisplayName`,
//!   `IconUri` vers `data\syncrust.png`) ;
//! - `syncrust notifications desenregistrer` : retire cette clé.
//!
//! Aucune autre partie de SyncRust n'écrit dans le registre. Le lot 0 fige
//! les signatures ; l'écriture est livrée au lot D.

use std::path::PathBuf;
use syncrust_core::{Erreur, Result};

/// Racine de la clé, relative à HKCU (constante : jamais HKLM).
pub const RACINE_HKCU: &str = r"Software\Classes\AppUserModelId";

/// Inscription demandée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InscriptionAumid {
    /// Identifiant (`[notifications] aumid`, défaut `SyncRust.Portable`).
    pub aumid: String,
    /// Nom affiché dans le toast.
    pub nom_affiche: String,
    /// Icône (`data\syncrust.png`), facultative.
    pub icone: Option<PathBuf>,
}

/// Chemin de la clé sous HKCU pour `aumid` (pur). Refuse un identifiant vide
/// ou qui sortirait de [`RACINE_HKCU`] (`\`, `/`, caractères de contrôle).
pub fn cle_hkcu(aumid: &str) -> Result<String> {
    let valide = !aumid.is_empty()
        && aumid.len() <= 128
        && aumid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if !valide {
        return Err(Erreur::Profil(format!(
            "identifiant des notifications invalide : « {aumid} »"
        )));
    }
    Ok(format!(r"{RACINE_HKCU}\{aumid}"))
}

/// Inscrit l'AUMID sous HKCU (commande explicite seulement). Lot D.
pub fn enregistrer(inscription: &InscriptionAumid) -> Result<()> {
    cle_hkcu(&inscription.aumid)?;
    Err(Erreur::NonImplemente(
        "inscription de l'identifiant des notifications (lot D)".into(),
    ))
}

/// Retire l'inscription de l'AUMID (commande explicite seulement). Lot D.
pub fn desenregistrer(aumid: &str) -> Result<()> {
    cle_hkcu(aumid)?;
    Err(Erreur::NonImplemente(
        "retrait de l'identifiant des notifications (lot D)".into(),
    ))
}

/// Vrai si l'AUMID est inscrit (lecture seule). Lot D.
pub fn est_enregistre(aumid: &str) -> Result<bool> {
    cle_hkcu(aumid)?;
    Err(Erreur::NonImplemente(
        "lecture de l'inscription des notifications (lot D)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cle_sous_hkcu_seulement() {
        assert_eq!(
            cle_hkcu("SyncRust.Portable").unwrap(),
            r"Software\Classes\AppUserModelId\SyncRust.Portable"
        );
        for mauvais in ["", r"..\..\Run", "a/b", "a b", "a\u{0}"] {
            assert!(cle_hkcu(mauvais).is_err(), "{mauvais:?}");
        }
        assert!(matches!(
            enregistrer(&InscriptionAumid {
                aumid: "SyncRust.Portable".into(),
                nom_affiche: "SyncRust".into(),
                icone: None,
            }),
            Err(Erreur::NonImplemente(_))
        ));
        assert!(desenregistrer("x y").is_err());
    }
}
