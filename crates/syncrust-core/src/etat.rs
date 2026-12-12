//! État de base d'une synchronisation bidirectionnelle : liste des éléments
//! vus identiques à la fin du dernier passage, liée au couple de dossiers.

use crate::comparaison::{comparer, EtatComparaison, Tolerance};
use crate::erreur::{Erreur, Result};
use crate::liens::{empreinte_lien, liens_equivalents};
use crate::plan::{Action, Plan};
use crate::profil::Profil;
use crate::scan::{cle, scanner_profil, CarteEntrees};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Élément vu identique des deux côtés lors du dernier passage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FichierVu {
    pub est_dossier: bool,
    pub taille: u64,
    pub mtime: i64,
}

/// État de base sérialisé en JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Etat {
    pub gauche: PathBuf,
    pub droite: PathBuf,
    /// Éléments vus, indexés par chemin relatif en minuscules.
    pub fichiers_vus: BTreeMap<String, FichierVu>,
}

impl Etat {
    /// État vide pour le couple de dossiers du profil.
    pub fn vide(profil: &Profil) -> Self {
        Etat {
            gauche: profil.gauche.clone(),
            droite: profil.droite.clone(),
            fichiers_vus: BTreeMap::new(),
        }
    }

    /// Charge l'état du profil. Renvoie `None` s'il n'existe pas ou si le couple
    /// de dossiers a changé. Ne modifie jamais le disque : l'ancien état n'est
    /// remplacé que par un `sauver`, donc seulement lors d'une exécution réelle
    /// (une simulation ou un plan ne détruisent rien).
    pub fn charger(profil: &Profil) -> Result<Option<Etat>> {
        let Some(chemin) = chemin_etat(profil) else {
            return Ok(None);
        };
        if !chemin.is_file() {
            return Ok(None);
        }
        let texte = fs::read_to_string(&chemin).map_err(|e| Erreur::io(&chemin, e))?;
        let etat: Etat = serde_json::from_str(&texte)?;
        if etat.gauche != profil.gauche || etat.droite != profil.droite {
            return Ok(None);
        }
        Ok(Some(etat))
    }

    /// Enregistre l'état (sans effet si aucun emplacement n'est déterminable).
    pub fn sauver(&self, profil: &Profil) -> Result<()> {
        let Some(chemin) = chemin_etat(profil) else {
            return Ok(());
        };
        if let Some(parent) = chemin.parent() {
            fs::create_dir_all(parent).map_err(|e| Erreur::io(parent, e))?;
        }
        let tmp = chemin.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?).map_err(|e| Erreur::io(&tmp, e))?;
        fs::rename(&tmp, &chemin).map_err(|e| Erreur::io(&chemin, e))
    }
}

/// Emplacement du fichier d'état : `dossier_etat` du profil, sinon à côté du
/// fichier de profil ; `None` si aucun des deux n'est connu.
pub fn chemin_etat(profil: &Profil) -> Option<PathBuf> {
    let dossier: PathBuf = match (&profil.dossier_etat, &profil.chemin_fichier) {
        (Some(d), _) => d.clone(),
        (None, Some(f)) => f.parent().map(Path::to_path_buf).unwrap_or_default(),
        (None, None) => return None,
    };
    Some(dossier.join(format!("{}.etat.json", profil.nom_fichier())))
}

/// Met à jour l'état de base après une exécution : rescanne les deux côtés et
/// retient les éléments identiques. Les conflits non résolus conservent leur
/// ancienne entrée afin de rester détectés au passage suivant.
pub fn enregistrer_apres_execution(profil: &Profil, plan: &Plan) -> Result<()> {
    if chemin_etat(profil).is_none() {
        return Ok(());
    }
    let (g, d) = scanner_profil(profil)?;
    enregistrer_depuis_cartes(profil, plan, &g, &d)
}

/// Comme [`enregistrer_apres_execution`], à partir des deux côtés déjà
/// relistés (v0.4 : emplacements distants, dates substituées par la table des
/// dates). Retient les éléments identiques ; les conflits non résolus et les
/// actions sautées gardent leur ancienne entrée. Sans emplacement d'état, ne
/// fait rien.
pub fn enregistrer_depuis_cartes(
    profil: &Profil,
    plan: &Plan,
    g: &CarteEntrees,
    d: &CarteEntrees,
) -> Result<()> {
    if chemin_etat(profil).is_none() {
        return Ok(());
    }
    let ancien = Etat::charger(profil)?;
    let tol = Tolerance::depuis_profil(profil);
    let mut nouvel = Etat::vide(profil);
    for (k, eg) in g {
        let Some(ed) = d.get(k) else { continue };
        if eg.est_dossier && ed.est_dossier {
            nouvel.fichiers_vus.insert(
                k.clone(),
                FichierVu {
                    est_dossier: true,
                    taille: 0,
                    mtime: 0,
                },
            );
        } else if let (Some(lg), Some(ld)) = (&eg.lien, &ed.lien) {
            // Un lien se range sous la forme { taille: empreinte, mtime: 0 } :
            // le format de l'état de base reste celui de la v0.2.
            if liens_equivalents(
                lg,
                ld,
                &profil.gauche.to_string_lossy(),
                &profil.droite.to_string_lossy(),
                profil.liens.corriger_cible,
            ) {
                nouvel.fichiers_vus.insert(
                    k.clone(),
                    FichierVu {
                        est_dossier: false,
                        taille: empreinte_lien(lg),
                        mtime: 0,
                    },
                );
            }
        } else if !eg.est_dossier
            && !ed.est_dossier
            && eg.lien.is_none()
            && ed.lien.is_none()
            && comparer(eg, ed, &tol) == EtatComparaison::Identique
        {
            // v0.4 : avec une date non fiable (jugée identique sur la taille), on
            // retient la date du côté fiable ; le côté fiable reste ainsi vu
            // « inchangé » au passage suivant.
            let mtime = if eg.date_approx && !ed.date_approx {
                ed.mtime
            } else {
                eg.mtime
            };
            nouvel.fichiers_vus.insert(
                k.clone(),
                FichierVu {
                    est_dossier: false,
                    taille: eg.taille,
                    mtime,
                },
            );
        }
    }
    if let Some(ancien) = ancien {
        // Conflits non résolus et actions sautées : on garde l'ancienne entrée
        // (s'il n'y en avait pas, on n'en crée pas).
        let sautees = plan.base_conservee.iter().cloned();
        let conflits = plan.actions.iter().filter_map(|a| match a {
            Action::Conflit(chemin, _) => Some(cle(chemin)),
            _ => None,
        });
        for k in conflits.chain(sautees) {
            if let Some(vu) = ancien.fichiers_vus.get(&k) {
                nouvel.fichiers_vus.entry(k).or_insert_with(|| vu.clone());
            }
        }
    }
    nouvel.sauver(profil)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    fn profil(dir: &Path) -> Profil {
        let mut p = Profil::nouveau("essai", "G", "D", Mode::Synchro);
        p.dossier_etat = Some(dir.to_path_buf());
        p
    }

    #[test]
    fn aller_retour_json() {
        let d = tempfile::tempdir().unwrap();
        let p = profil(d.path());
        assert!(Etat::charger(&p).unwrap().is_none());
        let mut e = Etat::vide(&p);
        e.fichiers_vus.insert(
            "a".into(),
            FichierVu {
                est_dossier: false,
                taille: 3,
                mtime: 9,
            },
        );
        e.sauver(&p).unwrap();
        assert_eq!(Etat::charger(&p).unwrap(), Some(e));
    }

    #[test]
    fn ignore_sans_effacer_si_le_couple_change() {
        let d = tempfile::tempdir().unwrap();
        let p = profil(d.path());
        Etat::vide(&p).sauver(&p).unwrap();
        let avant = fs::read(chemin_etat(&p).unwrap()).unwrap();
        let mut autre = p.clone();
        autre.droite = PathBuf::from("AUTRE");
        assert!(Etat::charger(&autre).unwrap().is_none());
        assert_eq!(fs::read(chemin_etat(&p).unwrap()).unwrap(), avant);
        // Le couple d'origine retrouve son état.
        assert!(Etat::charger(&p).unwrap().is_some());
    }

    #[test]
    fn a_cote_du_profil() {
        let mut p = Profil::nouveau("x", "g", "d", Mode::Synchro);
        assert!(chemin_etat(&p).is_none());
        p.chemin_fichier = Some(PathBuf::from("dossier").join("x.toml"));
        assert_eq!(
            chemin_etat(&p),
            Some(PathBuf::from("dossier").join("x.etat.json"))
        );
    }
}
