//! Chemins UNC et connexions réseau temporaires (`WNetAddConnection2W`).
//!
//! Lot 0 : [`racine_unc`] est complet (il sert au confinement MCP) ;
//! [`Connexion`] et [`connecter_profil`] sont des BOUCHONS écrits par le lot C.
//!
//! Invariants (plan v0.3 §3.1) : connexion temporaire sans nom local
//! (`CONNECT_TEMPORARY`), jamais `CONNECT_UPDATE_PROFILE` ; on ne déconnecte que
//! ce qu'on a créé, sans déconnexion forcée ; échec = arrêt avant le scan, le
//! mot de passe n'apparaît jamais dans un message.

use crate::erreur::{Erreur, Result};
use crate::journal::Journal;
use crate::profil::Profil;
use crate::secrets::Coffre;
use crate::session::OptionsLancement;

/// Connexion réseau créée par SyncRust ; elle est fermée à la destruction
/// (lot C), sauf `ne_pas_deconnecter`.
#[derive(Debug)]
pub struct Connexion {
    /// Racine UNC connectée (`\\hote\partage`).
    pub racine: String,
}

/// Racine UNC (`\\hote\partage`) d'un chemin, `None` si ce n'est pas un chemin
/// UNC. Accepte `\\hote\partage\…`, `//hote/partage/…` et `\\?\UNC\hote\partage\…` ;
/// l'hôte et le partage ne peuvent être vides.
pub fn racine_unc(chemin: &str) -> Option<String> {
    let norm = chemin.replace('/', "\\");
    let reste = if let Some(r) = norm.strip_prefix("\\\\?\\") {
        let (tete, reste) = (r.get(..4)?, r.get(4..)?);
        if !tete.eq_ignore_ascii_case("UNC\\") {
            return None;
        }
        reste
    } else {
        norm.strip_prefix("\\\\")?
    };
    let mut morceaux = reste.split('\\');
    let hote = morceaux
        .next()
        .filter(|h| !h.is_empty() && *h != "?" && *h != ".")?;
    let partage = morceaux.next().filter(|s| !s.is_empty())?;
    Some(format!("\\\\{hote}\\{partage}"))
}

/// Connecte les partages du profil (`reseau.gauche`, `reseau.droite`) AVANT tout
/// accès aux dossiers. Bouchon : sans section `reseau`, aucune connexion ; avec
/// une section, erreur (la fonction n'est pas encore disponible).
pub fn connecter_profil(
    p: &Profil,
    coffre: Option<&Coffre>,
    o: &OptionsLancement,
    j: &mut Journal,
) -> Result<Vec<Connexion>> {
    let _ = (coffre, o, j);
    if p.reseau.gauche.is_some() || p.reseau.droite.is_some() {
        return Err(Erreur::Reseau(
            "les connexions réseau avec identifiants ne sont pas encore disponibles dans cette version"
                .into(),
        ));
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::{ConnexionReseau, Mode};

    #[test]
    fn racines_unc() {
        assert_eq!(
            racine_unc("\\\\nas\\save\\d\\f").as_deref(),
            Some("\\\\nas\\save")
        );
        assert_eq!(racine_unc("//nas/save").as_deref(), Some("\\\\nas\\save"));
        assert_eq!(
            racine_unc("\\\\?\\UNC\\nas\\save\\x").as_deref(),
            Some("\\\\nas\\save")
        );
        assert_eq!(
            racine_unc("\\\\?\\unc\\nas\\save").as_deref(),
            Some("\\\\nas\\save")
        );
    }

    #[test]
    fn pas_unc() {
        for t in [
            "C:\\a",
            "a\\b",
            "\\\\nas",
            "\\\\nas\\",
            "\\\\\\save",
            "\\\\?\\C:\\a",
            "\\\\.\\pipe\\x",
            "",
            "/usr/bin",
        ] {
            assert_eq!(racine_unc(t), None, "{t}");
        }
    }

    #[test]
    fn bouchon_de_connexion() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        let mut j = Journal::new();
        let o = OptionsLancement::default();
        assert!(connecter_profil(&p, None, &o, &mut j).unwrap().is_empty());
        p.reseau.droite = Some(ConnexionReseau::default());
        assert!(matches!(
            connecter_profil(&p, None, &o, &mut j),
            Err(Erreur::Reseau(_))
        ));
    }
}
