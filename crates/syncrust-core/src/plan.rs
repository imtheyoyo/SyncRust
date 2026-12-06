//! Calcul du plan d'actions à partir des deux scans (et de l'état de base).

use crate::comparaison::{comparer, EtatComparaison, Tolerance};
use crate::etat::{Etat, FichierVu};
use crate::profil::{Mode, Profil};
use crate::scan::Entree;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Action élémentaire ; le chemin est relatif, séparé par `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Action {
    CopierGaucheVersDroite(String),
    CopierDroiteVersGauche(String),
    SupprimerGauche(String),
    SupprimerDroite(String),
    CreerDossierGauche(String),
    CreerDossierDroite(String),
    /// Conflit non résolu : chemin et raison.
    Conflit(String, String),
}

/// Conflit signalé (également présent dans les actions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflit {
    pub chemin: String,
    pub raison: String,
}

/// Plan complet : copies/créations dans l'ordre croissant des chemins, puis
/// suppressions dans l'ordre décroissant (contenu avant dossier).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub actions: Vec<Action>,
    pub conflits: Vec<Conflit>,
    pub avertissements: Vec<String>,
}

impl Plan {
    /// Nombre de suppressions prévues (des deux côtés).
    pub fn nb_suppressions(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| matches!(a, Action::SupprimerGauche(_) | Action::SupprimerDroite(_)))
            .count()
    }

    /// Vrai si le plan ne contient aucune action.
    pub fn est_vide(&self) -> bool {
        self.actions.is_empty()
    }
}

struct Contexte<'a> {
    mode: Mode,
    tol: Tolerance,
    base: Option<&'a Etat>,
    ecritures: Vec<Action>,
    suppressions: Vec<Action>,
    conflits: Vec<Conflit>,
}

impl Contexte<'_> {
    fn conflit(&mut self, chemin: &str, raison: &str) {
        self.ecritures
            .push(Action::Conflit(chemin.to_string(), raison.to_string()));
        self.conflits.push(Conflit {
            chemin: chemin.to_string(),
            raison: raison.to_string(),
        });
    }

    fn vu(&self, cle: &str) -> Option<&FichierVu> {
        self.base.and_then(|b| b.fichiers_vus.get(cle))
    }

    /// L'élément est-il inchangé par rapport à l'état de base ?
    fn inchange(&self, e: &Entree, vu: &FichierVu) -> bool {
        if e.est_dossier || vu.est_dossier {
            return e.est_dossier == vu.est_dossier;
        }
        e.taille == vu.taille && self.tol.dates_egales(e.mtime, vu.mtime)
    }
}

/// Calcule le plan. `gauche` et `droite` viennent de [`crate::scan::scanner`] ;
/// `base` n'est utilisé qu'en mode synchro.
pub fn planifier(
    profil: &Profil,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
    base: Option<&Etat>,
) -> Plan {
    let mut ctx = Contexte {
        mode: profil.mode,
        tol: Tolerance::depuis_profil(profil),
        base: if profil.mode == Mode::Synchro {
            base
        } else {
            None
        },
        ecritures: Vec::new(),
        suppressions: Vec::new(),
        conflits: Vec::new(),
    };
    let cles: BTreeSet<&String> = gauche.keys().chain(droite.keys()).collect();
    for cle in cles {
        match (gauche.get(cle), droite.get(cle)) {
            (Some(g), Some(d)) => deux_cotes(&mut ctx, cle, g, d),
            (Some(g), None) => seul_gauche(&mut ctx, cle, g),
            (None, Some(d)) => seul_droite(&mut ctx, cle, d),
            (None, None) => {}
        }
    }
    let mut avertissements = Vec::new();
    let nb = ctx.suppressions.len();
    if nb > 0 {
        avertissements.push(match ctx.mode {
            Mode::Miroir => {
                format!("{nb} élément(s) présent(s) seulement à droite seront supprimé(s)")
            }
            _ => format!("{nb} suppression(s) propagée(s)"),
        });
    }
    ctx.suppressions.reverse();
    let mut actions = ctx.ecritures;
    actions.extend(ctx.suppressions);
    Plan {
        actions,
        conflits: ctx.conflits,
        avertissements,
    }
}

fn copier_g(g: &Entree) -> Action {
    if g.est_dossier {
        Action::CreerDossierDroite(g.chemin_relatif.clone())
    } else {
        Action::CopierGaucheVersDroite(g.chemin_relatif.clone())
    }
}

fn copier_d(d: &Entree) -> Action {
    if d.est_dossier {
        Action::CreerDossierGauche(d.chemin_relatif.clone())
    } else {
        Action::CopierDroiteVersGauche(d.chemin_relatif.clone())
    }
}

fn deux_cotes(ctx: &mut Contexte, cle: &str, g: &Entree, d: &Entree) {
    if g.est_dossier && d.est_dossier {
        return;
    }
    if g.est_dossier != d.est_dossier {
        ctx.conflit(
            &g.chemin_relatif,
            "Un côté est un fichier, l'autre un dossier",
        );
        return;
    }
    let etat = comparer(g, d, &ctx.tol);
    if etat == EtatComparaison::Identique {
        return;
    }
    if ctx.mode != Mode::Synchro {
        // Sauvegarde et miroir : la source écrase toujours la destination.
        ctx.ecritures.push(copier_g(g));
        return;
    }
    if etat == EtatComparaison::TailleDiffMemeDate {
        ctx.conflit(&g.chemin_relatif, "Taille différente à la même date");
        return;
    }
    let plus_recent = if etat == EtatComparaison::GaucheRecent {
        copier_g(g)
    } else {
        copier_d(d)
    };
    let Some(vu) = ctx.vu(cle) else {
        ctx.ecritures.push(plus_recent);
        return;
    };
    let g_modifie = !ctx.inchange(g, vu);
    let d_modifie = !ctx.inchange(d, vu);
    match (g_modifie, d_modifie) {
        (true, true) => ctx.conflit(
            &g.chemin_relatif,
            "Modifié des deux côtés depuis la dernière synchronisation",
        ),
        (true, false) => ctx.ecritures.push(copier_g(g)),
        (false, true) => ctx.ecritures.push(copier_d(d)),
        (false, false) => ctx.ecritures.push(plus_recent),
    }
}

fn seul_gauche(ctx: &mut Contexte, cle: &str, g: &Entree) {
    if ctx.mode == Mode::Synchro {
        if let Some(vu) = ctx.vu(cle) {
            if ctx.inchange(g, vu) {
                ctx.suppressions
                    .push(Action::SupprimerGauche(g.chemin_relatif.clone()));
            } else {
                ctx.conflit(&g.chemin_relatif, "Supprimé à droite mais modifié à gauche");
            }
            return;
        }
    }
    ctx.ecritures.push(copier_g(g));
}

fn seul_droite(ctx: &mut Contexte, cle: &str, d: &Entree) {
    match ctx.mode {
        Mode::Sauvegarde => {}
        Mode::Miroir => ctx
            .suppressions
            .push(Action::SupprimerDroite(d.chemin_relatif.clone())),
        Mode::Synchro => {
            if let Some(vu) = ctx.vu(cle) {
                if ctx.inchange(d, vu) {
                    ctx.suppressions
                        .push(Action::SupprimerDroite(d.chemin_relatif.clone()));
                } else {
                    ctx.conflit(&d.chemin_relatif, "Supprimé à gauche mais modifié à droite");
                }
            } else {
                ctx.ecritures.push(copier_d(d));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fic(nom: &str, taille: u64, mtime: i64) -> (String, Entree) {
        (
            nom.to_lowercase(),
            Entree {
                chemin_relatif: nom.into(),
                est_dossier: false,
                taille,
                mtime,
                attributs: 0,
                lecture_seule: false,
            },
        )
    }
    fn dos(nom: &str) -> (String, Entree) {
        (
            nom.to_lowercase(),
            Entree {
                chemin_relatif: nom.into(),
                est_dossier: true,
                taille: 0,
                mtime: 0,
                attributs: 0,
                lecture_seule: false,
            },
        )
    }
    fn carte(v: Vec<(String, Entree)>) -> BTreeMap<String, Entree> {
        v.into_iter().collect()
    }
    fn profil(mode: Mode) -> Profil {
        Profil::nouveau("t", "g", "d", mode)
    }
    fn base(vus: &[(&str, u64, i64)]) -> Etat {
        let p = profil(Mode::Synchro);
        let mut e = Etat::vide(&p);
        for (n, t, m) in vus {
            e.fichiers_vus.insert(
                n.to_string(),
                FichierVu {
                    est_dossier: false,
                    taille: *t,
                    mtime: *m,
                },
            );
        }
        e
    }

    #[test]
    fn sauvegarde_ecrase_meme_si_destination_plus_recente() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 2, 900), fic("seul", 1, 1)]);
        let p = planifier(&profil(Mode::Sauvegarde), &g, &d, None);
        assert_eq!(p.actions, vec![Action::CopierGaucheVersDroite("a".into())]);
    }

    #[test]
    fn miroir_supprime_et_avertit() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 1, 100), dos("rep"), fic("rep/x", 1, 1)]);
        let p = planifier(&profil(Mode::Miroir), &g, &d, None);
        assert_eq!(
            p.actions,
            vec![
                Action::SupprimerDroite("rep/x".into()),
                Action::SupprimerDroite("rep".into())
            ]
        );
        assert_eq!(p.avertissements.len(), 1);
    }

    #[test]
    fn synchro_premiere_execution_sans_suppression() {
        let g = carte(vec![fic("a", 1, 100), dos("r")]);
        let d = carte(vec![fic("b", 1, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert_eq!(p.nb_suppressions(), 0);
        assert!(p
            .actions
            .contains(&Action::CopierGaucheVersDroite("a".into())));
        assert!(p.actions.contains(&Action::CreerDossierDroite("r".into())));
        assert!(p
            .actions
            .contains(&Action::CopierDroiteVersGauche("b".into())));
    }

    #[test]
    fn synchro_le_plus_recent_gagne() {
        let g = carte(vec![fic("a", 1, 100), fic("b", 1, 500)]);
        let d = carte(vec![fic("a", 1, 900), fic("b", 1, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert!(p
            .actions
            .contains(&Action::CopierDroiteVersGauche("a".into())));
        assert!(p
            .actions
            .contains(&Action::CopierGaucheVersDroite("b".into())));
    }

    #[test]
    fn synchro_suppression_propagee_et_conflits() {
        let b = base(&[("a", 1, 100), ("b", 1, 100), ("c", 1, 100)]);
        // a : supprimé à droite, inchangé à gauche ; b : supprimé à droite, modifié à gauche ;
        // c : modifié des deux côtés.
        let g = carte(vec![fic("a", 1, 100), fic("b", 5, 300), fic("c", 2, 300)]);
        let d = carte(vec![fic("c", 3, 400)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, Some(&b));
        assert!(p.actions.contains(&Action::SupprimerGauche("a".into())));
        assert_eq!(p.conflits.len(), 2);
        assert!(p.conflits.iter().any(|c| c.chemin == "b"));
        assert!(p.conflits.iter().any(|c| c.chemin == "c"));
    }

    #[test]
    fn synchro_taille_differente_meme_date_est_conflit() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 2, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert_eq!(p.conflits.len(), 1);
    }

    #[test]
    fn un_seul_cote_modifie_gagne_meme_sil_est_plus_ancien() {
        let b = base(&[("a", 1, 500)]);
        let g = carte(vec![fic("a", 7, 100)]); // modifié, mais daté plus ancien
        let d = carte(vec![fic("a", 1, 500)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, Some(&b));
        assert_eq!(p.actions, vec![Action::CopierGaucheVersDroite("a".into())]);
    }
}
