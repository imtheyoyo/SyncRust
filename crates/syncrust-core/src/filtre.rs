//! Filtres d'inclusion et d'exclusion sur le chemin relatif, et filtre de taille.
//!
//! La chaîne comparée est le chemin relatif préfixé de `\`, avec `\` comme
//! séparateur ; un dossier se termine par `\` (`\Sous\`, `\Sous\f.txt`).
//!
//! Compatibilité v0.1 : un motif DOS qui ne contient aucun `\` (ex. `Archives`,
//! `Thumbs.db`, `*.tmp`) est aussi comparé au NOM SEUL de l'élément (dernier
//! composant du chemin), fichier ou dossier.
//!
//! Une entrée DOS est découpée en motifs sur `/`. Un motif d'EXCLUSION composé
//! uniquement de `*`, `?` et `\` (ex. `**` issu de `**/node_modules`, ou `\*`,
//! `*\*`) exclurait tout ou presque : il est refusé à la construction du filtre,
//! sauf s'il finit par `\` (`*\`, `\*\` : seulement des dossiers, permis).
//!
//! Les messages d'erreur ne reproduisent jamais un motif développé (il peut
//! contenir la valeur d'une variable d'environnement) : ils donnent la position
//! de l'entrée (« exclusion n°2 »).

use crate::erreur::{Erreur, Result};
use crate::profil::{Profil, TypeFiltre};
use crate::scan::Entree;
use regex::{Regex, RegexBuilder};
use std::collections::BTreeMap;

/// Élément d'un motif DOS.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Jeton {
    /// Un caractère précis (en minuscules).
    Car(char),
    /// `?` : exactement un caractère.
    Un,
    /// `*` : toute suite de caractères, séparateurs compris.
    Suite,
}

/// Motif prêt à être comparé.
#[derive(Debug, Clone)]
enum Motif {
    Dos {
        jetons: Vec<Jeton>,
        /// Vrai si le motif ne contient aucun `\` : il est aussi comparé au nom seul.
        nom_seul: bool,
    },
    Regex(Regex),
}

/// Minuscule d'un caractère (premier caractère de sa version minuscule).
fn minuscule(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn compiler_dos(motif: &str) -> Vec<Jeton> {
    let mut jetons: Vec<Jeton> = Vec::new();
    for c in motif.chars() {
        match c {
            '*' => {
                if jetons.last() != Some(&Jeton::Suite) {
                    jetons.push(Jeton::Suite);
                }
            }
            '?' => jetons.push(Jeton::Un),
            autre => jetons.push(Jeton::Car(minuscule(autre))),
        }
    }
    jetons
}

/// Correspondance de TOUTE la chaîne (`texte` déjà en minuscules).
fn correspond_dos(jetons: &[Jeton], texte: &[char]) -> bool {
    let (mut j, mut t) = (0usize, 0usize);
    // Position du dernier `*` rencontré et position du texte à partir de laquelle réessayer.
    let mut dernier_suite: Option<(usize, usize)> = None;
    while t < texte.len() {
        match jetons.get(j) {
            Some(Jeton::Suite) => {
                dernier_suite = Some((j, t));
                j += 1;
                continue;
            }
            Some(Jeton::Un) => {
                j += 1;
                t += 1;
                continue;
            }
            Some(Jeton::Car(c)) if *c == texte[t] => {
                j += 1;
                t += 1;
                continue;
            }
            _ => {}
        }
        match dernier_suite {
            Some((pj, pt)) => {
                dernier_suite = Some((pj, pt + 1));
                j = pj + 1;
                t = pt + 1;
            }
            None => return false,
        }
    }
    jetons[j..].iter().all(|x| *x == Jeton::Suite)
}

impl Motif {
    /// `nom_minuscule` : dernier composant du chemin, en minuscules.
    fn correspond(&self, texte: &str, texte_minuscule: &[char], nom_minuscule: &[char]) -> bool {
        match self {
            Motif::Dos { jetons, nom_seul } => {
                correspond_dos(jetons, texte_minuscule)
                    || (*nom_seul && correspond_dos(jetons, nom_minuscule))
            }
            Motif::Regex(r) => r.is_match(texte),
        }
    }
}

/// Un morceau d'exclusion DOS qui exclurait tout : uniquement `*`, `?` et `\`,
/// sans `\` final (`*\` ou `\*\` n'excluent que des dossiers : permis).
fn exclut_tout(morceau: &str) -> bool {
    morceau.chars().all(|c| matches!(c, '*' | '?' | '\\')) && !morceau.ends_with('\\')
}

/// Raison d'une erreur de `regex`, sans le motif : `regex::Error::Syntax`
/// reproduit le motif en entier, la raison est sa dernière ligne.
fn raison_regex(e: &regex::Error) -> String {
    let texte = e.to_string();
    let derniere = texte.lines().next_back().unwrap_or("");
    derniere
        .strip_prefix("error: ")
        .unwrap_or("motif refusé")
        .to_string()
}

fn compiler_liste(
    type_filtre: TypeFiltre,
    entrees: &[String],
    exclusion: bool,
) -> Result<Vec<Motif>> {
    let mut motifs = Vec::new();
    let genre = if exclusion { "exclusion" } else { "inclusion" };
    for (i, entree) in entrees.iter().enumerate() {
        let position = i + 1;
        match type_filtre {
            // Une entrée DOS peut contenir plusieurs motifs séparés par `/`.
            TypeFiltre::Dos => {
                for m in entree.split('/').filter(|m| !m.is_empty()) {
                    // Un morceau d'exclusion fait uniquement de `*`, `?` et `\`
                    // exclurait tout (ex. `**/node_modules` ancien style v0.1
                    // devient `**` + `node_modules`) : erreur claire. Le morceau
                    // ne contient que ces caractères : il peut être cité.
                    if exclusion && exclut_tout(m) {
                        return Err(Erreur::Motif(format!(
                            "{genre} n°{position} : motif d'exclusion qui exclut tout : « {m} » \
                             (`/` sépare les motifs ; écrire un chemin avec `\\`, ex. \\Projets\\tmp\\)"
                        )));
                    }
                    motifs.push(Motif::Dos {
                        jetons: compiler_dos(m),
                        nom_seul: !m.contains('\\'),
                    });
                }
            }
            // Une expression régulière est prise telle quelle (un `/` y reste littéral).
            TypeFiltre::Regex => {
                if entree.is_empty() {
                    continue;
                }
                let r = RegexBuilder::new(entree)
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| {
                        Erreur::Motif(format!(
                            "{genre} n°{position} : expression régulière invalide ({})",
                            raison_regex(&e)
                        ))
                    })?;
                motifs.push(Motif::Regex(r));
            }
        }
    }
    Ok(motifs)
}

/// Avertissements « motif contenant `/` » pour un profil dont les variables
/// sont développées : une entrée DOS est découpée en motifs sur `/`, ce qui
/// surprend pour un chemin écrit à la manière v0.1 (`docs/old`). Une ligne par
/// entrée concernée (inclusions, exclusions, exclusions de versions) ; aucun
/// avertissement pour un filtre à expressions régulières.
pub fn avertissements_barre_oblique(profil: &Profil) -> Vec<String> {
    let dos = |liste: &[String]| -> Vec<String> {
        liste
            .iter()
            .filter(|e| e.contains('/'))
            .map(|e| {
                format!(
                    "motif « {e} » contenant « / » : interprété comme plusieurs motifs ; \
                     un chemin s'écrit avec « \\ »"
                )
            })
            .collect()
    };
    let mut v = Vec::new();
    if profil.type_filtre == TypeFiltre::Dos {
        v.extend(dos(&profil.inclusions));
        v.extend(dos(&profil.exclusions));
    }
    v.extend(dos(&profil.versions.exclusions));
    v
}

/// Filtre d'inclusion et d'exclusion appliqué pendant le scan.
#[derive(Debug, Clone, Default)]
pub struct Filtre {
    inclusions: Vec<Motif>,
    exclusions: Vec<Motif>,
}

impl Filtre {
    /// Filtre qui retient tout.
    pub fn aucun() -> Filtre {
        Filtre::default()
    }

    /// Construit un filtre ; un motif invalide donne une erreur claire.
    pub fn nouveau(
        type_filtre: TypeFiltre,
        inclusions: &[String],
        exclusions: &[String],
    ) -> Result<Filtre> {
        Ok(Filtre {
            inclusions: compiler_liste(type_filtre, inclusions, false)?,
            exclusions: compiler_liste(type_filtre, exclusions, true)?,
        })
    }

    /// Filtre d'un profil (dont les variables doivent déjà être développées).
    pub fn depuis_profil(profil: &Profil) -> Result<Filtre> {
        Filtre::nouveau(profil.type_filtre, &profil.inclusions, &profil.exclusions)
    }

    /// Vrai si l'élément est retenu. `chemin_relatif` utilise `/` (ex. `Sous/f.txt`).
    pub fn retenir(&self, chemin_relatif: &str, est_dossier: bool) -> bool {
        if self.inclusions.is_empty() && self.exclusions.is_empty() {
            return true;
        }
        let mut chaine = String::with_capacity(chemin_relatif.len() + 2);
        chaine.push('\\');
        chaine.extend(
            chemin_relatif
                .chars()
                .map(|c| if c == '/' { '\\' } else { c }),
        );
        if est_dossier {
            chaine.push('\\');
        }
        let minuscules: Vec<char> = chaine.chars().map(minuscule).collect();
        let nom_minuscules: Vec<char> = chemin_relatif
            .rsplit('/')
            .next()
            .unwrap_or(chemin_relatif)
            .chars()
            .map(minuscule)
            .collect();
        let correspond = |liste: &[Motif]| {
            liste
                .iter()
                .any(|m| m.correspond(&chaine, &minuscules, &nom_minuscules))
        };
        if !self.inclusions.is_empty() && !correspond(&self.inclusions) {
            return false;
        }
        !correspond(&self.exclusions)
    }
}

/// Vrai si la taille d'un fichier est dans les bornes (0 = borne désactivée).
fn dans_les_bornes(taille: u64, min: u64, max: u64) -> bool {
    (min == 0 || taille >= min) && (max == 0 || taille <= max)
}

/// Écarte les fichiers hors des bornes `taille_min` / `taille_max` du profil.
/// Un fichier présent des deux côtés n'est écarté que s'il est hors bornes des
/// deux côtés ; présent d'un seul côté, ce côté décide. Les dossiers ne sont
/// jamais concernés.
pub fn filtrer_tailles(
    profil: &Profil,
    gauche: &mut BTreeMap<String, Entree>,
    droite: &mut BTreeMap<String, Entree>,
) {
    let (min, max) = (profil.taille_min, profil.taille_max);
    if min == 0 && max == 0 {
        return;
    }
    let hors = |e: &Entree| !e.est_dossier && !dans_les_bornes(e.taille, min, max);
    let a_ecarter: Vec<String> = gauche
        .iter()
        .filter(|(k, g)| {
            if !hors(g) {
                return false;
            }
            match droite.get(*k) {
                Some(d) => hors(d) || d.est_dossier,
                None => true,
            }
        })
        .map(|(k, _)| k.clone())
        .collect();
    let seuls_droite: Vec<String> = droite
        .iter()
        .filter(|(k, d)| hors(d) && !gauche.contains_key(*k))
        .map(|(k, _)| k.clone())
        .collect();
    for k in a_ecarter {
        gauche.remove(&k);
        droite.remove(&k);
    }
    for k in seuls_droite {
        droite.remove(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dos(inclusions: &[&str], exclusions: &[&str]) -> Filtre {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Filtre::nouveau(TypeFiltre::Dos, &v(inclusions), &v(exclusions)).unwrap()
    }

    fn excl(motif: &str, chemin: &str, dossier: bool) -> bool {
        // Vrai si le motif d'exclusion écarte l'élément.
        !dos(&[], &[motif]).retenir(chemin, dossier)
    }

    #[test]
    fn dos_tous_les_txt() {
        assert!(excl("*\\*.txt", "a.txt", false));
        assert!(excl("*\\*.txt", "x/y/b.TXT", false));
        assert!(!excl("*\\*.txt", "a.doc", false));
    }

    #[test]
    fn dos_tous_les_dossiers() {
        // Une exclusion `*\` écarterait tous les dossiers : refusée ; en
        // inclusion, `*\` ne retient que les dossiers.
        let f = dos(&["*\\"], &[]);
        assert!(f.retenir("Sous", true));
        assert!(f.retenir("a/b", true));
        assert!(!f.retenir("a.txt", false));
    }

    #[test]
    fn dos_racine_seulement() {
        assert!(excl("\\temp\\*.txt", "temp/a.txt", false));
        assert!(!excl("\\temp\\*.txt", "x/temp/a.txt", false));
    }

    #[test]
    fn dos_motif_avec_separateur_sans_separateur_initial_ne_correspond_jamais() {
        // Contient un `\` : règle du chemin complet seulement, jamais le nom.
        assert!(!excl("temp\\*.txt", "temp/a.txt", false));
        assert!(!excl("temp\\*.txt", "x/temp/a.txt", false));
        assert!(!excl("temp\\*.txt", "a.txt", false));
    }

    #[test]
    fn dos_motif_sans_separateur_compare_aussi_le_nom_seul() {
        // Dossier comme fichier, à n'importe quelle profondeur, sans tenir compte de la casse.
        assert!(excl("Archives", "x/Archives", true));
        assert!(excl("Archives", "archives", true));
        assert!(excl("Thumbs.db", "a/b/THUMBS.DB", false));
        assert!(excl("desktop.ini", "desktop.ini", false));
        assert!(excl("*.tmp", "x.tmp", true));
        assert!(excl("*.tmp", "a/b.tmp", false));
        // Correspondance du nom entier, pas d'un morceau.
        assert!(!excl("Archives", "x/Archives2", true));
        assert!(!excl("Archives", "x/MesArchives", true));
        assert!(!excl("Archives", "Archives/a.txt", false));
        // Un motif avec `\` garde la règle du chemin complet.
        assert!(!excl("\\Archives", "x/Archives", true));
        assert!(!excl("Archives\\", "x/Archives", true));
        // `/` reste un séparateur de motifs.
        assert!(excl("Thumbs.db/Archives", "z/Archives", true));
    }

    #[test]
    fn dos_compatibilite_v01() {
        assert!(excl("*.db-wal", "a/x.db-wal", false));
        assert!(excl("*.db-wal", "x.db-wal", false));
        assert!(!excl("*.db-wal", "x.db", false));
    }

    #[test]
    fn dos_dossiers_de_racine_commencant_par() {
        assert!(excl("\\temp*\\", "Temporaire", true));
        assert!(excl("\\temp*\\", "temp", true));
        assert!(!excl("\\temp*\\", "a/temp", true));
        assert!(!excl("\\temp*\\", "temp.txt", false));
    }

    #[test]
    fn dos_dossier_nomme_test() {
        assert!(excl("*\\test\\", "test", true));
        assert!(excl("*\\test\\", "a/b/Test", true));
        assert!(!excl("*\\test\\", "a/contest", true));
    }

    #[test]
    fn dos_point_d_interrogation_et_casse_unicode() {
        assert!(excl("\\a?c.txt", "abc.txt", false));
        assert!(!excl("\\a?c.txt", "ac.txt", false));
        assert!(!excl("\\a?c.txt", "abbc.txt", false));
        assert!(excl("\\ÉTÉ.txt", "été.TXT", false));
        // Correspondance de toute la chaîne : pas de recherche partielle.
        assert!(!excl("\\a", "a.txt", false));
    }

    #[test]
    fn dos_retour_arriere_sur_les_etoiles() {
        assert!(excl("*a*b*c", "xxaxxbxxc", false));
        assert!(!excl("*a*b*c", "xxaxxbxx", false));
        assert!(excl("**\\*.x", "a/b.x", false));
    }

    #[test]
    fn motifs_multiples_separes_par_barre() {
        let f = dos(&[], &["*.tmp/*.bak//\\Cache\\"]);
        assert!(!f.retenir("a.tmp", false));
        assert!(!f.retenir("x/b.BAK", false));
        assert!(!f.retenir("Cache", true));
        assert!(f.retenir("Autre/Cache", true));
        assert!(f.retenir("a.txt", false));
    }

    #[test]
    fn exclusion_qui_exclut_tout_est_refusee() {
        for motif in ["**/node_modules", "*", "?*", "a/**", "**"] {
            let e = Filtre::nouveau(TypeFiltre::Dos, &[], &[motif.to_string()])
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("motif d'exclusion qui exclut tout"),
                "{motif} : {e}"
            );
        }
        // Inclusion `*` permise ; exclusions ordinaires et chemins avec `\` aussi.
        let f = dos(&["*"], &["node_modules/\\Projets\\tmp\\"]);
        assert!(f.retenir("a.txt", false));
        assert!(!f.retenir("node_modules", true));
        assert!(!f.retenir("Projets/tmp", true));
        // Pas pour les expressions régulières.
        assert!(Filtre::nouveau(TypeFiltre::Regex, &[], &[".*".to_string()]).is_ok());
    }

    #[test]
    fn inclusion_vide_retient_tout() {
        let f = dos(&[], &[]);
        assert!(f.retenir("a/b.txt", false));
        assert!(f.retenir("a", true));
    }

    #[test]
    fn inclusion_dossier_non_inclus_est_ecarte() {
        let f = dos(&["*.txt"], &[]);
        assert!(f.retenir("a.txt", false));
        assert!(!f.retenir("a.doc", false));
        // Le dossier ne correspond pas à l'inclusion : il est écarté, donc non parcouru.
        assert!(!f.retenir("Sous", true));
        let f = dos(&["*.txt/*\\"], &[]);
        assert!(f.retenir("Sous", true));
    }

    #[test]
    fn exclusion_l_emporte_sur_inclusion() {
        let f = dos(&["*.txt"], &["\\secret*"]);
        assert!(f.retenir("a.txt", false));
        assert!(!f.retenir("secret.txt", false));
    }

    #[test]
    fn regex_non_ancree_et_insensible_a_la_casse() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let f = Filtre::nouveau(TypeFiltre::Regex, &[], &v(&[r"\\temp\\", r"\.BAK$"])).unwrap();
        assert!(!f.retenir("x/Temp/a.txt", false));
        assert!(!f.retenir("a.bak", false));
        assert!(f.retenir("a.txt", false));
        let f = Filtre::nouveau(TypeFiltre::Regex, &v(&["photo"]), &[]).unwrap();
        assert!(f.retenir("Mes/PHOTOS/a.jpg", false));
        assert!(!f.retenir("doc.txt", false));
    }

    #[test]
    fn regex_invalide_donne_une_erreur_claire() {
        let e = Filtre::nouveau(TypeFiltre::Regex, &[], &["(abc".to_string()]).unwrap_err();
        let m = e.to_string();
        assert!(
            m.contains("Motif de filtre invalide") && m.contains("exclusion n°1"),
            "{m}"
        );
        // Jamais le motif (il peut être la valeur d'une variable d'environnement).
        assert!(!m.contains("abc"), "{m}");
    }

    #[test]
    fn regex_invalide_ne_cite_pas_le_motif() {
        let motif = "hunter2-SECRET(".to_string();
        for (inc, exc) in [(vec![motif.clone()], vec![]), (vec![], vec![motif.clone()])] {
            let m = Filtre::nouveau(TypeFiltre::Regex, &inc, &exc)
                .unwrap_err()
                .to_string();
            assert!(!m.contains("hunter2") && !m.contains("SECRET"), "{m}");
            assert!(m.contains("n°1"), "{m}");
        }
        // Position de l'entrée fautive : la deuxième.
        let m = Filtre::nouveau(TypeFiltre::Regex, &[], &["ok".to_string(), motif.clone()])
            .unwrap_err()
            .to_string();
        assert!(m.contains("exclusion n°2") && !m.contains("hunter2"), "{m}");
    }

    #[test]
    fn exclusion_qui_exclut_tout_ne_cite_que_le_morceau_fautif() {
        let m = Filtre::nouveau(TypeFiltre::Dos, &[], &["hunter2-SECRET/**".to_string()])
            .unwrap_err()
            .to_string();
        assert!(m.contains("« ** »") && m.contains("exclusion n°1"), "{m}");
        assert!(!m.contains("hunter2"), "{m}");
    }

    #[test]
    fn exclusion_faite_de_etoiles_points_d_interrogation_et_barres_refusee() {
        // Contournements du garde-fou : `\*`, `*\*`, `\**` excluent aussi tout.
        for motif in ["\\*", "*\\*", "\\**", "\\?", "a/\\*"] {
            let e = Filtre::nouveau(TypeFiltre::Dos, &[], &[motif.to_string()]);
            assert!(e.is_err(), "{motif} aurait dû être refusé");
        }
        // Un motif qui garde un caractère ordinaire reste permis, et les inclusions aussi.
        // `*\` et `\*\` n'excluent que des dossiers (fichiers de la racine gardés).
        for motif in ["\\*.tmp", "*\\a", "\\temp\\*", "*.x", "*\\", "\\*\\"] {
            assert!(
                Filtre::nouveau(TypeFiltre::Dos, &[], &[motif.to_string()]).is_ok(),
                "{motif}"
            );
        }
        assert!(Filtre::nouveau(TypeFiltre::Dos, &["\\*".to_string()], &[]).is_ok());
    }

    #[test]
    fn avertissement_pour_chaque_entree_dos_avec_barre_oblique() {
        let mut p = Profil::nouveau(
            "p",
            std::path::PathBuf::from("g"),
            std::path::PathBuf::from("d"),
            crate::profil::Mode::Sauvegarde,
        );
        p.inclusions = vec!["*.txt".into(), "a/b".into()];
        p.exclusions = vec!["docs/old".into(), "\\x\\".into(), "build/*.o".into()];
        p.versions.exclusions = vec!["v/w".into()];
        let a = avertissements_barre_oblique(&p);
        assert_eq!(a.len(), 4, "{a:?}");
        assert!(a.iter().any(|l| l.contains("« docs/old »")), "{a:?}");
        assert!(
            a.iter()
                .all(|l| l.contains("interprété comme plusieurs motifs")),
            "{a:?}"
        );
        // Aucun avertissement pour des expressions régulières.
        p.type_filtre = TypeFiltre::Regex;
        p.versions.exclusions.clear();
        assert!(avertissements_barre_oblique(&p).is_empty());
    }

    #[test]
    fn filtre_aucun_retient_tout() {
        assert!(Filtre::aucun().retenir("a/b", false));
    }

    fn fichier(nom: &str, taille: u64) -> (String, Entree) {
        (
            nom.to_lowercase(),
            Entree {
                chemin_relatif: nom.into(),
                est_dossier: false,
                taille,
                mtime: 0,
                attributs: 0,
                lecture_seule: false,
                ..Default::default()
            },
        )
    }

    fn carte(v: Vec<(String, Entree)>) -> BTreeMap<String, Entree> {
        v.into_iter().collect()
    }

    #[test]
    fn taille_regle_des_deux_cotes() {
        let mut p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Sauvegarde);
        p.taille_min = 10;
        p.taille_max = 100;
        let mut g = carte(vec![
            fichier("petit_seul_g", 5),
            fichier("ok_g_hors_d", 50),
            fichier("hors_deux", 500),
            fichier("ok_deux", 50),
            fichier("hors_g_ok_d", 5),
        ]);
        let mut d = carte(vec![
            fichier("ok_g_hors_d", 500),
            fichier("hors_deux", 1),
            fichier("ok_deux", 60),
            fichier("hors_g_ok_d", 50),
            fichier("grand_seul_d", 101),
            fichier("limite", 100),
        ]);
        filtrer_tailles(&p, &mut g, &mut d);
        let kg: Vec<_> = g.keys().cloned().collect();
        let kd: Vec<_> = d.keys().cloned().collect();
        assert_eq!(kg, vec!["hors_g_ok_d", "ok_deux", "ok_g_hors_d"]);
        assert_eq!(kd, vec!["hors_g_ok_d", "limite", "ok_deux", "ok_g_hors_d"]);
    }

    #[test]
    fn taille_ne_touche_pas_les_dossiers_ni_si_desactive() {
        let mut p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Sauvegarde);
        let mut g = carte(vec![fichier("a", 5)]);
        let mut d = BTreeMap::new();
        filtrer_tailles(&p, &mut g, &mut d);
        assert_eq!(g.len(), 1);
        p.taille_min = 10;
        let mut dossier = fichier("dos", 0);
        dossier.1.est_dossier = true;
        let mut g = carte(vec![dossier]);
        filtrer_tailles(&p, &mut g, &mut d);
        assert_eq!(g.len(), 1);
    }
}
