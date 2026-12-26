//! Source « changements de fichiers » de la veille (`docs/PLAN_v0.5.md` §5.4) :
//! surveillance `notify` récursive de la racine locale de chaque côté
//! surveillé. Le délai de calme est appliqué par le moteur
//! ([`super::MoteurVeille`]) ; cette source ne fait que filtrer et signaler.
//!
//! Événements ignorés : lectures (accès), fichiers temporaires
//! `*.syncrust.tmp`, dossiers de versions `$SRV$`, dossier des journaux du
//! profil, fichier d'état, éléments exclus par le filtre du profil. Un
//! débordement du tampon (`Rescan`) compte comme un changement.

use super::{Evenement, SourceEvenements};
use notify::{EventKind, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use syncrust_core::distant::Racine;
use syncrust_core::profil_v05::{CotesSurveilles, GenreDeclencheur};
use syncrust_core::{CleProfil, Contexte, CoteProfil, Erreur, Filtre, Profil, Result};

/// Un côté surveillé d'un profil.
#[derive(Debug, Clone)]
pub struct CibleFichiers {
    pub profil: CleProfil,
    pub cote: CoteProfil,
    /// Racine locale surveillée (récursivement).
    pub racine: PathBuf,
    /// Dossiers et fichiers ignorés (journaux, état), absolus.
    pub ignores: Vec<PathBuf>,
    /// Filtre complet du profil (fichiers).
    pub filtre: Filtre,
    /// Exclusions seules (dossiers : les inclusions ne portent que sur les
    /// fichiers).
    pub filtre_dossiers: Filtre,
}

impl CibleFichiers {
    /// Vrai si un changement de `chemin` doit être ignoré.
    pub fn ignore(&self, chemin: &Path) -> bool {
        if self.ignores.iter().any(|i| chemin.starts_with(i)) {
            return true;
        }
        let Ok(relatif) = chemin.strip_prefix(&self.racine) else {
            return true;
        };
        let noms: Vec<String> = relatif
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if noms.is_empty() {
            return false;
        }
        if noms.iter().any(|n| {
            n.eq_ignore_ascii_case(syncrust_core::versions::NOM_DOSSIER_VERSIONS)
                || n.to_ascii_lowercase().ends_with(".syncrust.tmp")
        }) {
            return true;
        }
        // Filtre du profil : chaque dossier parent, puis l'élément.
        for k in 1..noms.len() {
            if !self.filtre_dossiers.retenir(&noms[..k].join("/"), true) {
                return true;
            }
        }
        if chemin.is_dir() {
            !self.filtre_dossiers.retenir(&noms.join("/"), true)
        } else {
            !self.filtre.retenir(&noms.join("/"), false)
        }
    }
}

/// Côtés à surveiller des profils actifs (déclencheurs `fichiers` actifs,
/// côtés locaux ou UNC seulement : un côté distant est refusé par
/// `verifier_v05`).
pub fn cibles_fichiers(profils: &[(CleProfil, &Profil, PathBuf)]) -> Vec<CibleFichiers> {
    let mut v: Vec<CibleFichiers> = Vec::new();
    for (cle, profil, chemin) in profils {
        let p = syncrust_core::developper_profil(profil, &Contexte::depuis_profil(profil));
        let mut p = p;
        if p.chemin_fichier.is_none() {
            p.chemin_fichier = Some(chemin.clone());
        }
        let filtre = Filtre::depuis_profil(&p).unwrap_or_else(|_| Filtre::aucun());
        let filtre_dossiers =
            Filtre::nouveau(p.type_filtre, &[], &p.exclusions).unwrap_or_else(|_| Filtre::aucun());
        let dossier_profil = chemin.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut ignores = vec![dossier_profil.join("journaux")];
        let d = p.journal.dossier.trim();
        if !d.is_empty() {
            ignores.push(dossier_profil.join(d));
        }
        if let Some(e) = syncrust_core::etat::chemin_etat(&p) {
            ignores.push(e);
        }
        let ignores: Vec<PathBuf> = ignores.iter().map(|i| canonique(i)).collect();
        for d in p.declencheurs.iter().filter(|d| d.actif) {
            let GenreDeclencheur::Fichiers(x) = &d.genre else {
                continue;
            };
            let cotes: &[CoteProfil] = match x.cotes {
                CotesSurveilles::Gauche => &[CoteProfil::Gauche],
                CotesSurveilles::Droite => &[CoteProfil::Droite],
                CotesSurveilles::LesDeux => &[CoteProfil::Gauche, CoteProfil::Droite],
            };
            for cote in cotes {
                let Ok(Racine::Locale(r)) = p.racine(*cote) else {
                    continue;
                };
                if v.iter().any(|c| &c.profil == cle && c.cote == *cote) {
                    continue;
                }
                v.push(CibleFichiers {
                    profil: cle.clone(),
                    cote: *cote,
                    racine: canonique(&r),
                    ignores: ignores.clone(),
                    filtre: filtre.clone(),
                    filtre_dossiers: filtre_dossiers.clone(),
                });
            }
        }
    }
    v
}

/// Chemin canonique s'il existe (les événements de `notify` portent des
/// chemins canoniques, y compris sous Windows : `\\?\`, noms longs), sinon
/// absolu.
fn canonique(p: &Path) -> PathBuf {
    p.canonicalize()
        .or_else(|_| std::path::absolute(p))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// Source `notify` pour une liste de cibles.
pub struct SourceFichiers {
    cibles: Vec<CibleFichiers>,
    surveillants: Vec<notify::RecommendedWatcher>,
    /// Erreurs de mise en place (racine absente…), pour le journal.
    pub erreurs: Vec<String>,
}

impl SourceFichiers {
    pub fn nouvelle(cibles: Vec<CibleFichiers>) -> Self {
        SourceFichiers {
            cibles,
            surveillants: Vec::new(),
            erreurs: Vec::new(),
        }
    }

    /// Nombre de côtés effectivement surveillés.
    pub fn surveilles(&self) -> usize {
        self.surveillants.len()
    }
}

impl SourceEvenements for SourceFichiers {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        self.arreter();
        for c in &self.cibles {
            let cible = c.clone();
            let envoi = envoi.clone();
            let gestionnaire = move |r: notify::Result<notify::Event>| {
                let Ok(e) = r else {
                    // Erreur de surveillance (tampon perdu…) : changement.
                    let _ = envoi.send(Evenement::Fichier {
                        profil: cible.profil.clone(),
                        cote: cible.cote,
                    });
                    return;
                };
                let pertinent = e.need_rescan()
                    || (!matches!(e.kind, EventKind::Access(_))
                        && e.paths.iter().any(|p| !cible.ignore(p)));
                if pertinent {
                    let _ = envoi.send(Evenement::Fichier {
                        profil: cible.profil.clone(),
                        cote: cible.cote,
                    });
                }
            };
            let mut w = match notify::recommended_watcher(gestionnaire) {
                Ok(w) => w,
                Err(e) => {
                    self.erreurs
                        .push(format!("surveillance des fichiers impossible : {e}"));
                    continue;
                }
            };
            match w.watch(&c.racine, RecursiveMode::Recursive) {
                Ok(()) => self.surveillants.push(w),
                Err(e) => self.erreurs.push(format!(
                    "surveillance de {} impossible : {e}",
                    c.racine.display()
                )),
            }
        }
        if !self.cibles.is_empty() && self.surveillants.is_empty() {
            return Err(Erreur::Planification(self.erreurs.join(" ; ")));
        }
        Ok(())
    }

    fn arreter(&mut self) {
        // La destruction d'un surveillant arrête sa surveillance.
        self.surveillants.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cible(racine: &Path, exclusions: &[&str]) -> CibleFichiers {
        let ex: Vec<String> = exclusions.iter().map(|s| s.to_string()).collect();
        let f = |inc: &[String]| Filtre::nouveau(syncrust_core::TypeFiltre::Dos, inc, &ex).unwrap();
        CibleFichiers {
            profil: CleProfil::depuis_id("p"),
            cote: CoteProfil::Gauche,
            racine: racine.to_path_buf(),
            ignores: vec![racine.join("journaux"), racine.join("p.etat.json")],
            filtre: f(&["*.txt".to_string()]),
            filtre_dossiers: f(&[]),
        }
    }

    #[test]
    fn chemins_ignores() {
        let r = PathBuf::from("/r");
        let c = cible(&r, &["*.bak", "\\cache\\"]);
        assert!(!c.ignore(&r.join("a.txt")));
        assert!(!c.ignore(&r.join("sous").join("b.txt")));
        assert!(c.ignore(&r.join("a.txt.syncrust.tmp")));
        assert!(c.ignore(&r.join("x.ancien.SYNCRUST.TMP")));
        assert!(c.ignore(&r.join("$SRV$").join("a.txt")));
        assert!(c.ignore(&r.join("sous").join("$srv$")));
        assert!(c.ignore(&r.join("journaux").join("p_1.jsonl")));
        assert!(c.ignore(&r.join("p.etat.json")));
        assert!(c.ignore(&r.join("a.bak")));
        // Inclusion `*.txt` : fichiers seulement ; dossier exclu : tout dessous.
        assert!(c.ignore(&r.join("a.doc")));
        assert!(c.ignore(&r.join("cache").join("c.txt")));
        assert!(!c.ignore(&r.join("cachette").join("c.txt")));
        assert!(c.ignore(&PathBuf::from("/ailleurs/a.txt")));
        assert!(!c.ignore(&r));
    }
}
