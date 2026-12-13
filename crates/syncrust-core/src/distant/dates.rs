//! Table des dates distantes (lot A, `docs/PLAN_v0.4.md` §4.3) :
//! `<dossier_etat>/<nom>.dates_distantes.json`, à côté de l'état de base.
//!
//! Quand un serveur ne conserve pas la date posée (ou ne la liste qu'à la
//! minute), la table associe à chaque fichier écrit sa **date observée** sur le
//! serveur et sa **date de référence** (celle du contenu source). Au scan,
//! [`TableDates::substituer`] remplace la date observée par la date de référence
//! tant que le fichier n'a pas changé sur le serveur.
//!
//! # Règles
//!
//! - Une ligne est `{taille, observe, reference}`, par côté et par clé de
//!   chemin (minuscules, `/`).
//! - **Substitution** : si la taille et la date observée de l'entrée
//!   correspondent à la ligne (à la minute près quand la date de l'entrée est
//!   approximative, au jour près pour une ligne `LIST` sans heure), `mtime` devient `reference` et `date_approx` passe à faux.
//!   Si la taille ou la date a changé, le fichier a été modifié sur le
//!   serveur : l'entrée garde sa date observée, plus récente, et sa date est
//!   considérée comme fiable (`date_approx` faux) ; elle est donc vue comme
//!   modifiée. Une date inconnue (0) n'est jamais jugée fiable.
//! - **Écriture** ([`TableDates::noter`]) : une ligne n'est retenue que si la
//!   date observée diffère de la date de référence au-delà de la tolérance.
//! - **Adoption** ([`TableDates::adopter`]) : un fichier à date non fiable
//!   jugé identique par le plan (tailles égales, décision P4) reçoit une ligne,
//!   pour que sa date soit fiable au passage suivant.
//! - **Nettoyage** : à l'enregistrement, les lignes d'un côté dont le fichier
//!   n'apparaît plus dans les scans de l'exécution (et n'a pas été écrit
//!   pendant celle-ci) sont retirées. Sans scan de ce côté, rien n'est retiré.
//! - Aucune écriture hors de [`TableDates::enregistrer`], appelé par le moteur
//!   en exécution réelle seulement (jamais en simulation ni pour un plan).
//! - Sans emplacement d'état (ni fichier de profil, ni `dossier_etat`) : pas de
//!   table, rien n'est lu ni écrit.
//! - Une table écrite pour un autre couple `gauche`/`droite` est ignorée (comme
//!   l'état de base) et remplacée à l'enregistrement.

use crate::distant::CoteProfil;
use crate::erreur::{Erreur, Result};
use crate::etat::chemin_etat;
use crate::plan::IdentiquePresume;
use crate::profil::Profil;
use crate::scan::{cle, CarteEntrees};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Version du format du fichier.
const VERSION: u32 = 1;

/// Ce que la table sait d'un fichier d'un emplacement distant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LigneDate {
    pub taille: u64,
    /// Date (secondes Unix) que le serveur liste pour ce fichier.
    pub observe: i64,
    /// Date que ce fichier a vraiment (celle du contenu source).
    pub reference: i64,
}

/// Les lignes des deux côtés.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cotes {
    #[serde(default)]
    gauche: BTreeMap<String, LigneDate>,
    #[serde(default)]
    droite: BTreeMap<String, LigneDate>,
}

impl Cotes {
    fn carte(&self, c: CoteProfil) -> &BTreeMap<String, LigneDate> {
        match c {
            CoteProfil::Gauche => &self.gauche,
            CoteProfil::Droite => &self.droite,
        }
    }

    fn carte_mut(&mut self, c: CoteProfil) -> &mut BTreeMap<String, LigneDate> {
        match c {
            CoteProfil::Gauche => &mut self.gauche,
            CoteProfil::Droite => &mut self.droite,
        }
    }
}

/// Contenu du fichier JSON.
#[derive(Debug, Serialize, Deserialize)]
struct Fichier {
    version: u32,
    gauche: PathBuf,
    droite: PathBuf,
    #[serde(default)]
    cotes: Cotes,
}

/// Clés vues par les scans de l'exécution, par côté (`None` : côté non scanné).
/// Mémoire d'observation, derrière un verrou pour que
/// [`TableDates::substituer`] reste `&self` ; sans incidence sur l'égalité de
/// deux tables.
#[derive(Debug, Default)]
struct Vus(Mutex<[Option<BTreeSet<String>>; 2]>);

fn rang(c: CoteProfil) -> usize {
    match c {
        CoteProfil::Gauche => 0,
        CoteProfil::Droite => 1,
    }
}

impl Vus {
    fn pris(&self) -> std::sync::MutexGuard<'_, [Option<BTreeSet<String>>; 2]> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Clone for Vus {
    fn clone(&self) -> Self {
        Vus(Mutex::new(self.pris().clone()))
    }
}

impl PartialEq for Vus {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Vus {}

/// Table des dates distantes d'un profil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableDates {
    lignes: Cotes,
    /// État au chargement (pour n'écrire que s'il y a un changement).
    charge: Cotes,
    /// Clés écrites ou adoptées pendant l'exécution : jamais nettoyées.
    touchees: [BTreeSet<String>; 2],
    vus: Vus,
}

/// Emplacement du fichier de la table : à côté de l'état de base.
pub fn chemin_table(profil: &Profil) -> Option<PathBuf> {
    let etat = chemin_etat(profil)?;
    let dossier = etat.parent().map(Path::to_path_buf).unwrap_or_default();
    Some(dossier.join(format!("{}.dates_distantes.json", profil.nom_fichier())))
}

/// La date observée de l'entrée est-elle celle de la ligne ? À la minute près
/// quand la date de l'entrée vient d'une liste approximative.
fn observe_correspond(e: &crate::scan::Entree, l: &LigneDate) -> bool {
    if e.date_au_jour {
        // Ligne `LIST` sans heure : la date observée tombe dans ce jour.
        (e.mtime..e.mtime + 86_400).contains(&l.observe)
    } else if e.date_approx {
        e.mtime.div_euclid(60) == l.observe.div_euclid(60)
    } else {
        e.mtime == l.observe
    }
}

impl TableDates {
    /// Charge la table du profil. Absente, sans emplacement d'état, ou écrite
    /// pour un autre couple de côtés : vide. Illisible : erreur (la supprimer
    /// fait repartir de zéro, sans autre conséquence que les règles du §4.4).
    pub fn charger(profil: &Profil) -> Result<TableDates> {
        let Some(chemin) = chemin_table(profil) else {
            return Ok(TableDates::default());
        };
        if !chemin.is_file() {
            return Ok(TableDates::default());
        }
        let texte = fs::read_to_string(&chemin).map_err(|e| Erreur::io(&chemin, e))?;
        let illisible = |e: String| {
            Erreur::Distant(format!(
                "table des dates distantes illisible ({}) : {e} ; la supprimer fait repartir de zéro",
                chemin.display()
            ))
        };
        let f: Fichier = serde_json::from_str(&texte).map_err(|e| illisible(e.to_string()))?;
        if f.version > VERSION {
            return Err(illisible(format!(
                "format de version {} inconnu (cette version lit jusqu'à {VERSION})",
                f.version
            )));
        }
        if f.gauche != profil.gauche || f.droite != profil.droite {
            return Ok(TableDates::default());
        }
        Ok(TableDates {
            charge: f.cotes.clone(),
            lignes: f.cotes,
            ..TableDates::default()
        })
    }

    /// Ligne d'un fichier (chemin relatif quelconque : la clé est calculée).
    pub fn ligne(&self, cote: CoteProfil, chemin: &str) -> Option<&LigneDate> {
        self.lignes.carte(cote).get(&cle(chemin))
    }

    /// Nombre de lignes (les deux côtés).
    pub fn nombre(&self) -> usize {
        self.lignes.gauche.len() + self.lignes.droite.len()
    }

    /// Vrai si la table n'a aucune ligne.
    pub fn est_vide(&self) -> bool {
        self.nombre() == 0
    }

    /// Remplace, dans les entrées d'un côté distant, les dates observées par
    /// les dates de référence connues (voir l'en-tête du module). Retient aussi
    /// les clés vues, pour le nettoyage de [`TableDates::enregistrer`].
    pub fn substituer(&self, cote: CoteProfil, entrees: &mut CarteEntrees) {
        let lignes = self.lignes.carte(cote);
        for (k, e) in entrees.iter_mut() {
            if e.est_dossier || e.lien.is_some() {
                continue;
            }
            let Some(l) = lignes.get(k) else { continue };
            if e.taille == l.taille && observe_correspond(e, l) {
                e.mtime = l.reference;
                e.date_approx = false;
                e.date_au_jour = false;
            } else if e.mtime != 0 {
                // Modifié sur le serveur depuis notre écriture : sa date
                // observée est celle de la modification.
                e.date_approx = false;
            }
        }
        let mut vus = self.vus.pris();
        let ensemble = vus[rang(cote)].get_or_insert_with(BTreeSet::new);
        ensemble.extend(entrees.keys().cloned());
    }

    /// Retient un fichier écrit côté distant : `observe` est la date que le
    /// serveur liste après l'écriture, `reference` celle du contenu source. La
    /// ligne n'est gardée que si l'écart dépasse `tolerance_s` ; une ancienne
    /// ligne du même chemin est toujours remplacée.
    pub fn noter(
        &mut self,
        cote: CoteProfil,
        chemin: &str,
        taille: u64,
        observe: i64,
        reference: i64,
        tolerance_s: i64,
    ) {
        let k = cle(chemin);
        let carte = self.lignes.carte_mut(cote);
        carte.remove(&k);
        if (observe - reference).abs() > tolerance_s {
            carte.insert(
                k.clone(),
                LigneDate {
                    taille,
                    observe,
                    reference,
                },
            );
        }
        self.touchees[rang(cote)].insert(k);
    }

    /// Oublie un fichier, ou un dossier et tout ce qu'il contient (élément
    /// supprimé ou remplacé par une écriture non suivie d'une ligne).
    pub fn retirer(&mut self, cote: CoteProfil, chemin: &str) {
        let k = cle(chemin);
        let prefixe = format!("{k}/");
        self.lignes
            .carte_mut(cote)
            .retain(|c, _| *c != k && !c.starts_with(&prefixe));
        self.touchees[rang(cote)].retain(|c| *c != k && !c.starts_with(&prefixe));
    }

    /// Inscrit les fichiers à date non fiable que le plan a jugés identiques
    /// ([`crate::plan::Plan::identiques_presumes`]). À appeler en exécution
    /// réelle seulement.
    pub fn adopter(&mut self, identiques: &[IdentiquePresume]) {
        for i in identiques {
            for (cote, date) in [
                (CoteProfil::Gauche, i.gauche),
                (CoteProfil::Droite, i.droite),
            ] {
                let Some(d) = date else { continue };
                let k = cle(&i.chemin);
                self.lignes.carte_mut(cote).insert(
                    k.clone(),
                    LigneDate {
                        taille: i.taille,
                        observe: d.observe,
                        reference: d.reference,
                    },
                );
                self.touchees[rang(cote)].insert(k);
            }
        }
    }

    /// Table telle qu'elle serait enregistrée (lignes nettoyées).
    fn finale(&self) -> Cotes {
        let mut f = self.lignes.clone();
        let vus = self.vus.pris();
        for cote in [CoteProfil::Gauche, CoteProfil::Droite] {
            if let Some(v) = &vus[rang(cote)] {
                let touchees = &self.touchees[rang(cote)];
                f.carte_mut(cote)
                    .retain(|k, _| v.contains(k) || touchees.contains(k));
            }
        }
        f
    }

    /// Enregistre la table (exécution réelle seulement : le moteur ne l'appelle
    /// jamais en simulation ni pour un plan). Écriture par temporaire puis
    /// renommage ; rien n'est écrit si la table n'a pas changé depuis le
    /// chargement, ni sans emplacement d'état.
    pub fn enregistrer(&self, profil: &Profil) -> Result<()> {
        let Some(chemin) = chemin_table(profil) else {
            return Ok(());
        };
        let finale = self.finale();
        if finale == self.charge {
            return Ok(());
        }
        if let Some(parent) = chemin.parent() {
            fs::create_dir_all(parent).map_err(|e| Erreur::io(parent, e))?;
        }
        let fichier = Fichier {
            version: VERSION,
            gauche: profil.gauche.clone(),
            droite: profil.droite.clone(),
            cotes: finale,
        };
        let tmp = chemin.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&fichier)?)
            .map_err(|e| Erreur::io(&tmp, e))?;
        fs::rename(&tmp, &chemin).map_err(|e| Erreur::io(&chemin, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;
    use crate::scan::Entree;

    fn profil(dir: &Path) -> Profil {
        let mut p = Profil::nouveau("essai", "ftp://h/g", "sftp://h/d", Mode::Sauvegarde);
        p.dossier_etat = Some(dir.to_path_buf());
        p
    }

    fn carte(v: &[(&str, u64, i64, bool)]) -> CarteEntrees {
        v.iter()
            .map(|(n, t, m, a)| {
                (
                    cle(n),
                    Entree {
                        chemin_relatif: n.to_string(),
                        taille: *t,
                        mtime: *m,
                        date_approx: *a,
                        ..Entree::default()
                    },
                )
            })
            .collect()
    }

    #[test]
    fn substitution_exacte_puis_modification_sur_le_serveur() {
        let mut t = TableDates::default();
        t.noter(CoteProfil::Droite, "Dir/A.txt", 3, 5_000, 1_000, 2);
        let mut c = carte(&[("Dir/A.txt", 3, 5_000, true), ("dir/b.txt", 3, 5_000, true)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["dir/a.txt"].mtime, 1_000);
        assert!(!c["dir/a.txt"].date_approx);
        // Sans ligne : inchangé.
        assert_eq!(c["dir/b.txt"].mtime, 5_000);
        assert!(c["dir/b.txt"].date_approx);
        // Taille changée : date observée gardée, jugée fiable.
        let mut c = carte(&[("dir/a.txt", 4, 5_000, true)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["dir/a.txt"].mtime, 5_000);
        assert!(!c["dir/a.txt"].date_approx);
        // Date observée changée (autre minute) : idem.
        let mut c = carte(&[("dir/a.txt", 3, 9_000, true)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["dir/a.txt"].mtime, 9_000);
        assert!(!c["dir/a.txt"].date_approx);
        // L'autre côté ne connaît pas la ligne.
        let mut c = carte(&[("dir/a.txt", 3, 5_000, true)]);
        t.substituer(CoteProfil::Gauche, &mut c);
        assert_eq!(c["dir/a.txt"].mtime, 5_000);
    }

    #[test]
    fn date_a_la_minute_pres_si_la_liste_est_approximative() {
        let mut t = TableDates::default();
        t.noter(CoteProfil::Droite, "a", 1, 6_037, 100, 2);
        let mut c = carte(&[("a", 1, 6_000, true)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["a"].mtime, 100);
        // Liste exacte : la seconde compte.
        let mut c = carte(&[("a", 1, 6_000, false)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["a"].mtime, 6_000);
    }

    #[test]
    fn date_au_jour_pres_pour_une_liste_sans_heure() {
        // Écrit le 14/11/2023 à 22:13:20, listé plus tard « Nov 14  2023 ».
        let jour = 1_699_920_000; // 14/11/2023 00:00:00 UTC
        let mut t = TableDates::default();
        t.noter(CoteProfil::Droite, "a", 1, 1_700_000_000, 100, 2);
        let mut c = carte(&[("a", 1, jour, true)]);
        c.get_mut("a").unwrap().date_au_jour = true;
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["a"].mtime, 100);
        assert!(!c["a"].date_approx && !c["a"].date_au_jour);
        // Autre jour : modifié sur le serveur.
        let mut c = carte(&[("a", 1, jour + 86_400, true)]);
        c.get_mut("a").unwrap().date_au_jour = true;
        t.substituer(CoteProfil::Droite, &mut c);
        assert_eq!(c["a"].mtime, jour + 86_400);
    }

    #[test]
    fn date_inconnue_jamais_jugee_fiable() {
        let mut t = TableDates::default();
        t.noter(CoteProfil::Droite, "a", 1, 6_037, 100, 2);
        let mut c = carte(&[("a", 2, 0, true)]);
        t.substituer(CoteProfil::Droite, &mut c);
        assert!(c["a"].date_approx);
    }

    #[test]
    fn noter_ignore_un_ecart_dans_la_tolerance_et_remplace_l_ancienne_ligne() {
        let mut t = TableDates::default();
        t.noter(CoteProfil::Droite, "a", 1, 5_000, 1_000, 2);
        assert!(t.ligne(CoteProfil::Droite, "A").is_some());
        t.noter(CoteProfil::Droite, "a", 1, 1_001, 1_000, 2);
        assert!(t.ligne(CoteProfil::Droite, "a").is_none());
    }

    #[test]
    fn retirer_un_dossier_emporte_son_contenu() {
        let mut t = TableDates::default();
        for n in ["d/a", "d/s/b", "dd/c"] {
            t.noter(CoteProfil::Gauche, n, 1, 9_000, 1, 2);
        }
        t.retirer(CoteProfil::Gauche, "D");
        assert_eq!(t.nombre(), 1);
        assert!(t.ligne(CoteProfil::Gauche, "dd/c").is_some());
    }

    #[test]
    fn aller_retour_nettoyage_et_couple() {
        let d = tempfile::tempdir().unwrap();
        let p = profil(d.path());
        let mut t = TableDates::charger(&p).unwrap();
        assert!(t.est_vide());
        t.noter(CoteProfil::Droite, "a", 1, 9_000, 1, 2);
        t.noter(CoteProfil::Droite, "b", 1, 9_000, 1, 2);
        t.enregistrer(&p).unwrap();
        let t2 = TableDates::charger(&p).unwrap();
        assert_eq!(t2.nombre(), 2);
        // Un scan sans « b » : sa ligne est nettoyée à l'enregistrement.
        let mut c = carte(&[("a", 1, 9_000, true)]);
        t2.substituer(CoteProfil::Droite, &mut c);
        t2.enregistrer(&p).unwrap();
        let t3 = TableDates::charger(&p).unwrap();
        assert_eq!(t3.nombre(), 1);
        assert!(t3.ligne(CoteProfil::Droite, "a").is_some());
        // Autre couple de côtés : table ignorée, fichier intact.
        let mut autre = p.clone();
        autre.droite = PathBuf::from("sftp://h/autre");
        let avant = fs::read(chemin_table(&p).unwrap()).unwrap();
        let t4 = TableDates::charger(&autre).unwrap();
        assert!(t4.est_vide());
        t4.enregistrer(&autre).unwrap();
        assert_eq!(fs::read(chemin_table(&p).unwrap()).unwrap(), avant);
    }

    #[test]
    fn fichier_illisible_ou_trop_recent_est_une_erreur() {
        let d = tempfile::tempdir().unwrap();
        let p = profil(d.path());
        let chemin = chemin_table(&p).unwrap();
        fs::write(&chemin, "pas du json").unwrap();
        assert!(TableDates::charger(&p).is_err());
        fs::write(
            &chemin,
            r#"{"version":99,"gauche":"ftp://h/g","droite":"sftp://h/d"}"#,
        )
        .unwrap();
        let e = TableDates::charger(&p).unwrap_err().to_string();
        assert!(e.contains("version 99"), "{e}");
    }

    #[test]
    fn sans_emplacement_d_etat_rien_n_est_ecrit() {
        let p = Profil::nouveau("x", "ftp://h/g", "sftp://h/d", Mode::Sauvegarde);
        let mut t = TableDates::charger(&p).unwrap();
        t.noter(CoteProfil::Droite, "a", 1, 9_000, 1, 2);
        t.enregistrer(&p).unwrap();
        assert!(chemin_table(&p).is_none());
    }

    #[test]
    fn table_inchangee_n_ecrit_rien() {
        let d = tempfile::tempdir().unwrap();
        let p = profil(d.path());
        TableDates::charger(&p).unwrap().enregistrer(&p).unwrap();
        assert!(!chemin_table(&p).unwrap().exists());
    }
}
