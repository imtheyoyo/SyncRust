//! Sécurité NTFS : lecture et écriture des descripteurs, empreinte normalisée,
//! déclassement des composants selon les privilèges.
//!
//! Lot 0 : types et signatures figés, corps en BOUCHON. Le lot A écrit le
//! code réel (`GetNamedSecurityInfoW` / `SetNamedSecurityInfoW`, SDDL).
//!
//! Invariants à respecter (plan v0.3 §3.1) :
//! - la sécurité est appliquée au temporaire AVANT le renommage ;
//! - un échec de DACL sur un fichier laisse la destination inchangée (erreur) ;
//! - un système de fichiers sans ACL persistantes, ou un premier
//!   `ERROR_NOT_SUPPORTED`/`ERROR_INVALID_FUNCTION`, donne UN avertissement et
//!   désactive la copie pour la suite de l'exécution ;
//! - propriétaire, groupe ou SACL sans le privilège : déclassement avec UN
//!   avertissement, puis DACL seule ;
//! - jamais d'ACL modifiée sur les racines, ni sur la source en
//!   sauvegarde/miroir.

use crate::profil::Profil;
use std::path::Path;

/// Composants de sécurité copiés ou comparés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Composants {
    pub proprietaire: bool,
    pub groupe: bool,
    pub dacl: bool,
    pub sacl: bool,
}

/// Capacités de sécurité du processus pour une exécution (résultat de
/// [`preparer`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capacites {
    /// La sécurité est-elle copiée pendant cette exécution ?
    pub actif: bool,
    /// Composants effectivement copiés (après déclassement).
    pub composants: Composants,
    /// Avertissements de préparation (déclassement, système de fichiers sans
    /// ACL…), à reporter dans le journal et le rapport par le moteur.
    pub avertissements: Vec<String>,
}

impl Capacites {
    /// Aucune copie de sécurité (comportement v0.2).
    pub fn inactives() -> Self {
        Capacites::default()
    }
}

/// Prépare la copie de sécurité d'un profil (privilèges, déclassement des
/// composants). Ne modifie rien sur le disque.
///
/// Bouchon : sans `securite.copier`, renvoie [`Capacites::inactives`] ; avec
/// `securite.copier`, reste inactif et avertit que la fonction n'est pas encore
/// disponible (la sécurité n'est pas copiée).
pub fn preparer(p: &Profil, simulation: bool) -> Capacites {
    let _ = simulation;
    let mut c = Capacites::inactives();
    if p.securite.copier {
        c.avertissements.push(
            "sécurité NTFS : la copie n'est pas encore disponible dans cette version, \
             la sécurité n'est pas copiée"
                .to_string(),
        );
    }
    c
}

/// Copie la sécurité de `source` vers `cible` (les composants de `c`).
/// `Ok(())` sans effet si `c.actif` est faux. Bouchon.
pub fn appliquer(source: &Path, cible: &Path, c: &Capacites) -> Result<(), String> {
    let _ = (source, cible);
    if c.actif {
        Err("copie de la sécurité NTFS non disponible dans cette version".to_string())
    } else {
        Ok(())
    }
}

/// Empreinte de la sécurité de `chemin` (SDDL normalisé, voir
/// [`normaliser_sddl`]). Bouchon : toujours en erreur `Unsupported`.
pub fn empreinte(chemin: &Path, c: Composants) -> std::io::Result<u64> {
    let _ = (chemin, c);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "empreinte de sécurité non disponible dans cette version",
    ))
}

/// Normalise un SDDL pour la comparaison (fonction pure) : retire les ACE
/// héritées (drapeau « ID »), garde l'ordre et le drapeau protégé « P ».
/// Bouchon : renvoie le texte inchangé.
pub fn normaliser_sddl(sddl: &str, c: Composants) -> String {
    let _ = c;
    sddl.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    #[test]
    fn inactif_par_defaut_et_sans_effet() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        let c = preparer(&p, false);
        assert!(!c.actif && c.avertissements.is_empty());
        assert!(appliquer(Path::new("a"), Path::new("b"), &c).is_ok());
    }

    #[test]
    fn securite_demandee_avertit_dans_le_bouchon() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.securite.copier = true;
        let c = preparer(&p, true);
        assert!(!c.actif);
        assert_eq!(c.avertissements.len(), 1);
    }
}
