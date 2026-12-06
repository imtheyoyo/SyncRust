//! Garde-fous : abandon avant toute écriture si le plan semble dangereux.

use crate::plan::{Action, Plan};
use crate::profil::Profil;
use crate::scan::{cle, Entree};
use std::collections::BTreeMap;
use std::fmt;

/// Garde-fou qui a déclenché l'abandon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GardeFou {
    /// Principal : suppressions sur le total gauche + droite.
    Suppression,
    SuppressionGauche,
    SuppressionDroite,
    RemplacementGauche,
    RemplacementDroite,
    Copie,
}

impl GardeFou {
    fn libelle(&self) -> &'static str {
        match self {
            GardeFou::Suppression => "Trop de fichiers seront supprimés",
            GardeFou::SuppressionGauche => "Trop de fichiers seront supprimés à gauche",
            GardeFou::SuppressionDroite => "Trop de fichiers seront supprimés à droite",
            GardeFou::RemplacementGauche => "Trop de fichiers seront remplacés à gauche",
            GardeFou::RemplacementDroite => "Trop de fichiers seront remplacés à droite",
            GardeFou::Copie => "Trop de fichiers seront copiés",
        }
    }

    fn consequence(&self) -> &'static str {
        match self {
            GardeFou::Suppression => "rien n'a été supprimé",
            _ => "rien n'a été modifié",
        }
    }
}

/// Abandon décidé par un garde-fou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Abandon {
    /// Garde-fou déclenché.
    pub garde: GardeFou,
    /// Nombre d'éléments concernés par le plan.
    pub nombre: usize,
    /// Dénominateur du ratio.
    pub total: usize,
    /// Seuil configuré, en %.
    pub pct: u32,
}

impl fmt::Display for Abandon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({} sur {}, seuil {} %) : exécution abandonnée, {}",
            self.garde.libelle(),
            self.nombre,
            self.total,
            self.pct,
            self.garde.consequence()
        )
    }
}

impl std::error::Error for Abandon {}

/// Seuil atteint ? Avec 100 % (ou plus), dès que tout est concerné ; en
/// dessous, quand le ratio dépasse `pct` % (0 = dès le premier cas).
fn depasse(nombre: usize, total: usize, pct: u32) -> bool {
    if nombre == 0 || total == 0 {
        return false;
    }
    if pct >= 100 {
        nombre >= total
    } else {
        nombre * 100 > total * pct as usize
    }
}

/// Vérifie le plan. `nb_total` est le nombre d'éléments concernés par les
/// suppressions ; `pct` le seuil (0 = désactivé). Avec 100 %, on n'abandonne
/// que si tous les éléments concernés seraient supprimés ; en dessous, dès
/// que les suppressions dépassent `pct` % du total.
pub fn verifier(plan: &Plan, nb_total: usize, pct: u32) -> Result<(), Abandon> {
    let suppressions = plan.nb_suppressions();
    if pct == 0 || !depasse(suppressions, nb_total, pct) {
        return Ok(());
    }
    Err(Abandon {
        garde: GardeFou::Suppression,
        nombre: suppressions,
        total: nb_total,
        pct,
    })
}

/// Alias accentué de [`verifier`].
pub fn vérifier(plan: &Plan, nb_total: usize, pct: u32) -> Result<(), Abandon> {
    verifier(plan, nb_total, pct)
}

/// Applique le garde-fou principal (`garde_suppression_pct`, sur le total
/// gauche + droite) puis chaque garde-fou optionnel de `profil.garde`
/// renseigné. Pour ces derniers, 0 = alerte dès le premier cas. Un
/// dénominateur nul n'abandonne jamais.
pub fn verifier_tout(
    profil: &Profil,
    plan: &Plan,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
) -> Result<(), Abandon> {
    verifier(
        plan,
        gauche.len() + droite.len(),
        profil.garde_suppression_pct,
    )?;

    let mut suppr_g = 0;
    let mut suppr_d = 0;
    let mut remplace_g = 0;
    let mut remplace_d = 0;
    let mut copies = 0;
    for action in &plan.actions {
        match action {
            Action::SupprimerGauche(_) => suppr_g += 1,
            Action::SupprimerDroite(_) => suppr_d += 1,
            Action::CopierGaucheVersDroite(c) => {
                copies += 1;
                if droite.get(&cle(c)).is_some_and(|e| !e.est_dossier) {
                    remplace_d += 1;
                }
            }
            Action::CopierDroiteVersGauche(c) => {
                copies += 1;
                if gauche.get(&cle(c)).is_some_and(|e| !e.est_dossier) {
                    remplace_g += 1;
                }
            }
            // Un lien recréé compte comme une copie, et comme un remplacement
            // si un élément existe déjà à la destination.
            Action::CopierLienGaucheVersDroite(c) => {
                copies += 1;
                if droite.contains_key(&cle(c)) {
                    remplace_d += 1;
                }
            }
            Action::CopierLienDroiteVersGauche(c) => {
                copies += 1;
                if gauche.contains_key(&cle(c)) {
                    remplace_g += 1;
                }
            }
            // Une sécurité seule ne remplace aucun contenu : elle ne compte pas.
            Action::CopierSecuriteGaucheVersDroite(_)
            | Action::CopierSecuriteDroiteVersGauche(_)
            | Action::CreerDossierGauche(_)
            | Action::CreerDossierDroite(_)
            | Action::Conflit(_, _) => {}
        }
    }
    let communs = gauche
        .iter()
        .filter(|(k, e)| !e.est_dossier && droite.get(*k).is_some_and(|d| !d.est_dossier))
        .count();

    let g = &profil.garde;
    let controles = [
        (
            GardeFou::SuppressionGauche,
            g.suppression_gauche_pct,
            suppr_g,
            gauche.len(),
        ),
        (
            GardeFou::SuppressionDroite,
            g.suppression_droite_pct,
            suppr_d,
            droite.len(),
        ),
        (
            GardeFou::RemplacementGauche,
            g.remplacement_gauche_pct,
            remplace_g,
            communs,
        ),
        (
            GardeFou::RemplacementDroite,
            g.remplacement_droite_pct,
            remplace_d,
            communs,
        ),
        (
            GardeFou::Copie,
            g.copie_pct,
            copies,
            gauche.len() + droite.len(),
        ),
    ];
    for (garde, seuil, nombre, total) in controles {
        if let Some(pct) = seuil {
            if depasse(nombre, total, pct) {
                return Err(Abandon {
                    garde,
                    nombre,
                    total,
                    pct,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Action;

    fn plan(n: usize) -> Plan {
        Plan {
            actions: (0..n)
                .map(|i| Action::SupprimerDroite(format!("f{i}")))
                .collect(),
            ..Plan::default()
        }
    }

    #[test]
    fn tout_supprimer_abandonne_a_100() {
        let e = verifier(&plan(4), 4, 100).unwrap_err();
        assert!(e.to_string().contains("Trop de fichiers seront supprimés"));
        assert!(verifier(&plan(3), 4, 100).is_ok());
    }

    #[test]
    fn seuil_en_pourcentage() {
        assert!(verifier(&plan(5), 10, 50).is_ok());
        assert!(verifier(&plan(6), 10, 50).is_err());
    }

    #[test]
    fn desactive_a_zero() {
        assert!(verifier(&plan(4), 4, 0).is_ok());
    }

    #[test]
    fn rien_a_supprimer() {
        assert!(verifier(&plan(0), 0, 100).is_ok());
    }

    fn ent(nom: &str, taille: u64) -> (String, Entree) {
        (
            nom.to_string(),
            Entree {
                chemin_relatif: nom.to_string(),
                est_dossier: false,
                taille,
                mtime: 0,
                attributs: 0,
                lecture_seule: false,
                ..Default::default()
            },
        )
    }

    fn carte(noms: &[&str]) -> BTreeMap<String, Entree> {
        noms.iter().map(|n| ent(n, 1)).collect()
    }

    fn profil_garde(f: impl FnOnce(&mut Profil)) -> Profil {
        let mut p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Sauvegarde);
        f(&mut p);
        p
    }

    fn copies(chemins: &[&str]) -> Plan {
        Plan {
            actions: chemins
                .iter()
                .map(|c| Action::CopierGaucheVersDroite(c.to_string()))
                .collect(),
            ..Plan::default()
        }
    }

    #[test]
    fn verifier_tout_desactive_par_defaut() {
        let p = profil_garde(|_| {});
        let g = carte(&["a", "b"]);
        assert!(verifier_tout(&p, &copies(&["a", "b"]), &g, &BTreeMap::new()).is_ok());
    }

    #[test]
    fn verifier_tout_seuil_a_100_abandonne_quand_tout_est_concerne() {
        let p = profil_garde(|p| p.garde.copie_pct = Some(100));
        let g = carte(&["a", "b"]);
        let d = carte(&["c"]);
        // 2 copies sur 3 éléments : toléré ; 3 copies sur 3 impossible ici
        assert!(verifier_tout(&p, &copies(&["a", "b"]), &g, &d).is_ok());
        let e = verifier_tout(&p, &copies(&["a", "b"]), &g, &BTreeMap::new()).unwrap_err();
        assert_eq!(e.garde, GardeFou::Copie);
        assert_eq!((e.nombre, e.total, e.pct), (2, 2, 100));
    }

    #[test]
    fn verifier_tout_seuil_strict_en_dessous_de_100() {
        let p = profil_garde(|p| p.garde.copie_pct = Some(50));
        let g = carte(&["a", "b", "c", "d"]);
        assert!(verifier_tout(&p, &copies(&["a", "b"]), &g, &BTreeMap::new()).is_ok());
        assert!(verifier_tout(&p, &copies(&["a", "b", "c"]), &g, &BTreeMap::new()).is_err());
    }

    #[test]
    fn verifier_tout_denominateur_nul_et_message() {
        let p = profil_garde(|p| p.garde.remplacement_droite_pct = Some(0));
        // aucun fichier commun : dénominateur nul
        let plan = copies(&["a"]);
        assert!(verifier_tout(&p, &plan, &carte(&["a"]), &BTreeMap::new()).is_ok());
        // un fichier commun remplacé : alerte dès le premier cas
        let e = verifier_tout(&p, &plan, &carte(&["a"]), &carte(&["a"])).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Trop de fichiers seront remplacés à droite (1 sur 1, seuil 0 %) : exécution abandonnée, rien n'a été modifié"
        );
    }
}
