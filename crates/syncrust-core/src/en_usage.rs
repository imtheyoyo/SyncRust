//! Fichiers que SyncRust écrit pendant l'exécution, quand ils se trouvent dans
//! un côté du profil (journaux rangés à côté d'un profil lui-même sauvegardé,
//! application portable dans le dossier source…).
//!
//! Le journal est ouvert avant le scan : sans précaution, un miroir le
//! supprimerait (absent de la source) et une synchro le verrait changer à chaque
//! passage. Ces fichiers sont donc écartés des DEUX côtés, comme un élément
//! écarté par ses attributs : ni copiés, ni supprimés.
//!
//! Seuls sont écartés :
//! - dans le dossier des journaux en usage (pas ses sous-dossiers), les fichiers
//!   au nom exact d'un journal ([`rotation::est_nom_de_journal`]), de ce profil ou
//!   d'un autre qui partage le dossier ; le dossier lui-même s'il ne contient
//!   rien d'autre ;
//! - l'historique des exécutions du profil.
//!
//! Tout autre fichier de ces dossiers reste sauvegardé et synchronisé.

use crate::distant::{CoteProfil, Racine};
use crate::journal::rotation;
use crate::moteur::{chemin_absolu_normalise, relatif_sous};
use crate::profil::{ModeCompression, Profil};
use crate::scan::{CarteEntrees, ResultatScan};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Emplacements écrits par l'exécution en cours (non sérialisé, posé par le
/// moteur sur sa copie du profil).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnUsage {
    /// Dossier des journaux.
    pub journaux: Option<PathBuf>,
    /// Fichiers exacts (historique).
    pub fichiers: Vec<PathBuf>,
}

/// Chemins relatifs (clés, en minuscules) de `chemin` dans les côtés locaux du
/// profil. La droite d'une compression n'est pas une arborescence de fichiers
/// ordinaires : elle est ignorée.
fn cles_dans_les_cotes(profil: &Profil, chemin: &std::path::Path) -> Vec<String> {
    let absolu = chemin_absolu_normalise(chemin);
    [CoteProfil::Gauche, CoteProfil::Droite]
        .into_iter()
        .filter(|c| *c == CoteProfil::Gauche || profil.compression.mode == ModeCompression::Aucune)
        .filter_map(|c| match profil.racine(c) {
            Ok(Racine::Locale(r)) => relatif_sous(&absolu, &chemin_absolu_normalise(&r)),
            _ => None,
        })
        .collect()
}

/// Écarte des deux côtés les fichiers en usage du profil (`Profil::en_usage`).
/// Appelé au début de `scan::combiner_scans`.
pub(crate) fn ecarter(profil: &Profil, g: &mut ResultatScan, d: &mut ResultatScan) {
    let mut cles: BTreeSet<String> = BTreeSet::new();
    for f in &profil.en_usage.fichiers {
        cles.extend(cles_dans_les_cotes(profil, f));
    }
    if let Some(j) = &profil.en_usage.journaux {
        for dossier in cles_dans_les_cotes(profil, j) {
            let mut autre_contenu = false;
            for carte in [&g.entrees, &d.entrees] {
                autre_contenu |= ajouter_journaux(carte, &dossier, &mut cles);
            }
            if !autre_contenu && !dossier.is_empty() {
                cles.insert(dossier);
            }
        }
    }
    let presentes = cles
        .into_iter()
        .filter(|k| g.entrees.contains_key(k) || d.entrees.contains_key(k));
    let mut nb = 0;
    for k in presentes {
        if [&g.entrees, &d.entrees]
            .iter()
            .any(|c| c.get(&k).is_some_and(|e| !e.est_dossier))
        {
            nb += 1;
        }
        g.ecartes_attributs.push(k);
    }
    if nb > 0 {
        g.avertissements.push(format!(
            "{nb} fichier(s) écrit(s) par SyncRust (journaux, historique) écarté(s) des deux \
             côtés : ni copié(s), ni supprimé(s)"
        ));
    }
}

/// Ajoute à `cles` les journaux de `dossier` ; vrai si le dossier contient
/// autre chose (retenu, ou écarté par un filtre dans un sous-dossier).
fn ajouter_journaux(carte: &CarteEntrees, dossier: &str, cles: &mut BTreeSet<String>) -> bool {
    let prefixe = if dossier.is_empty() {
        String::new()
    } else {
        format!("{dossier}/")
    };
    let mut autre = false;
    for (k, e) in carte
        .range(prefixe.clone()..)
        .take_while(|(k, _)| k.starts_with(&prefixe))
    {
        let nom = &k[prefixe.len()..];
        if !nom.contains('/') && !e.est_dossier && rotation::est_nom_de_journal(nom) {
            cles.insert(k.clone());
        } else {
            autre = true;
        }
    }
    autre
}
