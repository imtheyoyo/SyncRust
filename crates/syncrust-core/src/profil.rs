//! Profil de synchronisation (fichier TOML).

use crate::erreur::{Erreur, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Mode de fonctionnement d'un profil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// La gauche écrase la droite ; rien n'est jamais supprimé à droite.
    Sauvegarde,
    /// Comme la sauvegarde, et les éléments présents seulement à droite sont supprimés.
    Miroir,
    /// Synchronisation bidirectionnelle avec état de base.
    Synchro,
}

impl Mode {
    /// Nom lisible du mode.
    pub fn nom(&self) -> &'static str {
        match self {
            Mode::Sauvegarde => "sauvegarde",
            Mode::Miroir => "miroir",
            Mode::Synchro => "synchro",
        }
    }
}

fn defaut_tolerance_s() -> i64 {
    2
}
fn defaut_vrai() -> bool {
    true
}
fn defaut_exclusions() -> Vec<String> {
    vec![
        "*.db-shm".to_string(),
        "*.db-wal".to_string(),
        "*.SBSECOR".to_string(),
    ]
}
fn defaut_garde() -> u32 {
    100
}

/// Syntaxe des filtres.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TypeFiltre {
    /// Jokers `*` et `?` sur le chemin relatif complet (défaut).
    #[default]
    Dos,
    /// Expressions régulières (recherche non ancrée, insensible à la casse).
    Regex,
}

/// Décision pour un fichier présent des deux côtés et différent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionDeuxCotes {
    GaucheEcrase,
    DroiteEcrase,
    PlusRecent,
    PlusAncien,
    PlusGrand,
    PlusPetit,
    Rien,
}

/// Décision pour un fichier présent d'un seul côté.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionUnCote {
    /// Copier vers l'autre côté.
    Copier,
    /// Supprimer (après `delai_suppression_jours` sans modification).
    Supprimer,
    Rien,
}

/// Résolution d'un conflit en synchronisation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionConflit {
    /// Signaler, ne rien toucher (défaut).
    #[default]
    Signaler,
    PlusRecent,
    Gauche,
    Droite,
}

/// Décisions personnalisées. `None` = comportement par défaut du mode.
/// `deux_cotes`, `seulement_gauche` et `seulement_droite` ne s'appliquent
/// qu'aux modes sauvegarde et miroir ; `conflit` qu'au mode synchro.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Decisions {
    pub deux_cotes: Option<DecisionDeuxCotes>,
    pub seulement_gauche: Option<DecisionUnCote>,
    pub seulement_droite: Option<DecisionUnCote>,
    /// Ne supprimer qu'un fichier non modifié depuis ce nombre de jours (0 = immédiat).
    pub delai_suppression_jours: u32,
    pub conflit: ResolutionConflit,
    /// Ne jamais remplacer un fichier non vide par un fichier vide.
    pub ne_pas_remplacer_par_vide: bool,
    /// Comparer aussi le contenu (hachage) quand taille et date sont identiques.
    pub methode_lente: bool,
}

/// Garde-fous supplémentaires (en %, `None` = désactivé). Le garde-fou
/// principal reste `Profil::garde_suppression_pct`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Garde {
    pub suppression_gauche_pct: Option<u32>,
    pub suppression_droite_pct: Option<u32>,
    pub remplacement_gauche_pct: Option<u32>,
    pub remplacement_droite_pct: Option<u32>,
    pub copie_pct: Option<u32>,
    /// Abandonner l'exécution au-delà de ce nombre d'erreurs.
    pub max_erreurs: Option<u32>,
}

/// Règles d'attributs Windows (sans effet sur les autres systèmes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attributs {
    pub ignorer_temporaires: bool,
    pub ignorer_systeme: bool,
    pub ignorer_dossiers_caches: bool,
    pub ignorer_dossiers_systeme: bool,
    pub ne_pas_ecraser_lecture_seule: bool,
    pub ne_pas_supprimer_lecture_seule: bool,
}

impl Default for Attributs {
    fn default() -> Self {
        Attributs {
            ignorer_temporaires: true,
            ignorer_systeme: false,
            ignorer_dossiers_caches: false,
            ignorer_dossiers_systeme: false,
            ne_pas_ecraser_lecture_seule: false,
            ne_pas_supprimer_lecture_seule: false,
        }
    }
}

/// Vérification après copie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Copie {
    pub verifier: bool,
    /// Nouvelles tentatives si la vérification échoue.
    pub essais: u32,
    pub pause_s: u32,
}

impl Default for Copie {
    fn default() -> Self {
        Copie {
            verifier: false,
            essais: 1,
            pause_s: 3,
        }
    }
}

/// Quand conserver une version.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuandVersionner {
    #[default]
    RemplaceEtSupprime,
    Remplace,
    Supprime,
}

/// Emplacement des versions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmplacementVersions {
    /// Sous-dossier `$SRV$` dans chaque dossier (défaut).
    #[default]
    ParDossier,
    /// Un seul dossier `$SRV$` à la racine.
    Racine,
}

/// Versionnage des fichiers remplacés ou supprimés.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Versions {
    pub gauche: bool,
    pub droite: bool,
    pub quand: QuandVersionner,
    pub emplacement: EmplacementVersions,
    /// Nombre maximal de versions par fichier (0 = illimité).
    pub max_versions: u32,
    /// Âge maximal d'une version en jours, compté depuis sa création (0 = illimité).
    pub max_jours: u32,
    /// Fichiers à ne pas versionner (même syntaxe que les filtres du profil).
    pub exclusions: Vec<String>,
}

/// Quand lancer le programme « après ».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuandApres {
    #[default]
    Succes,
    Echec,
    Toujours,
}

/// Programme lancé avant ou après l'exécution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Programme {
    pub commande: String,
    pub arguments: Vec<String>,
    pub attendre: bool,
    /// Durée maximale d'attente en secondes (0 = illimitée).
    pub delai_max_s: u32,
    /// Programme « avant » : abandonner si le code retour n'est pas dans cette liste (ex. « 0, 1, 10-50 »). Vide = ne pas vérifier.
    pub codes_acceptes: String,
    /// Programme « avant » : abandonner s'il ne démarre pas.
    pub abandonner_si_echec: bool,
    /// Programme « après » : quand le lancer.
    pub quand: QuandApres,
    pub executer_en_simulation: bool,
}

impl Default for Programme {
    fn default() -> Self {
        Programme {
            commande: String::new(),
            arguments: Vec::new(),
            attendre: true,
            delai_max_s: 0,
            codes_acceptes: String::new(),
            abandonner_si_echec: false,
            quand: QuandApres::Succes,
            executer_en_simulation: false,
        }
    }
}

/// Compteur `%AUTOINC%` (la valeur courante est gardée hors du profil).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoInc {
    pub actif: bool,
    pub min: u32,
    pub max: u32,
    pub incrementer_en_simulation: bool,
    pub incrementer_si_abandon: bool,
}

impl Default for AutoInc {
    fn default() -> Self {
        AutoInc {
            actif: false,
            min: 1,
            max: 2_147_483_646,
            incrementer_en_simulation: false,
            incrementer_si_abandon: false,
        }
    }
}

/// Profil de synchronisation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profil {
    /// Nom du profil (sert aux noms de journal et d'état).
    pub nom: String,
    /// Dossier de gauche (source en sauvegarde/miroir).
    pub gauche: PathBuf,
    /// Dossier de droite (destination en sauvegarde/miroir).
    pub droite: PathBuf,
    /// Mode de fonctionnement.
    pub mode: Mode,
    /// Tolérance sur les dates, en secondes.
    #[serde(default = "defaut_tolerance_s")]
    pub tolerance_s: i64,
    /// Si vrai, un écart d'exactement 3600 s (± tolérance) est considéré comme identique.
    #[serde(default = "defaut_vrai")]
    pub tolerance_heure: bool,
    /// Motifs d'exclusion (globs, insensibles à la casse).
    #[serde(default = "defaut_exclusions")]
    pub exclusions: Vec<String>,
    /// Seuil du garde-fou de suppression en % (0 = désactivé, 100 = tout supprimer interdit).
    #[serde(default = "defaut_garde")]
    pub garde_suppression_pct: u32,
    /// Syntaxe des filtres.
    #[serde(default)]
    pub type_filtre: TypeFiltre,
    /// Motifs d'inclusion (vide = tout inclure).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inclusions: Vec<String>,
    /// Ignorer les fichiers plus petits que ce nombre d'octets (0 = désactivé).
    #[serde(default)]
    pub taille_min: u64,
    /// Ignorer les fichiers plus grands que ce nombre d'octets (0 = désactivé).
    #[serde(default)]
    pub taille_max: u64,
    /// Variables utilisateur du profil (`%NOM%`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub variables: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub autoinc: AutoInc,
    #[serde(default)]
    pub decisions: Decisions,
    #[serde(default)]
    pub garde: Garde,
    #[serde(default)]
    pub attributs: Attributs,
    #[serde(default)]
    pub copie: Copie,
    #[serde(default)]
    pub versions: Versions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub programme_avant: Option<Programme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub programme_apres: Option<Programme>,
    /// Dossier où ranger l'état de base (sinon à côté du fichier de profil).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dossier_etat: Option<PathBuf>,
    /// Chemin du fichier dont le profil a été chargé (non sérialisé).
    #[serde(skip)]
    pub chemin_fichier: Option<PathBuf>,
}

impl Profil {
    /// Crée un profil avec les valeurs par défaut.
    pub fn nouveau(
        nom: impl Into<String>,
        gauche: impl Into<PathBuf>,
        droite: impl Into<PathBuf>,
        mode: Mode,
    ) -> Self {
        Profil {
            nom: nom.into(),
            gauche: gauche.into(),
            droite: droite.into(),
            mode,
            tolerance_s: defaut_tolerance_s(),
            tolerance_heure: true,
            exclusions: defaut_exclusions(),
            garde_suppression_pct: defaut_garde(),
            type_filtre: TypeFiltre::default(),
            inclusions: Vec::new(),
            taille_min: 0,
            taille_max: 0,
            variables: Default::default(),
            autoinc: AutoInc::default(),
            decisions: Decisions::default(),
            garde: Garde::default(),
            attributs: Attributs::default(),
            copie: Copie::default(),
            versions: Versions::default(),
            programme_avant: None,
            programme_apres: None,
            dossier_etat: None,
            chemin_fichier: None,
        }
    }

    /// Charge un profil depuis un fichier TOML.
    pub fn charger(chemin: &Path) -> Result<Profil> {
        let texte = fs::read_to_string(chemin).map_err(|e| Erreur::io(chemin, e))?;
        let mut profil: Profil = toml::from_str(&texte)?;
        if profil.tolerance_s < 0 {
            return Err(Erreur::Profil(
                "tolerance_s ne peut pas être négative".into(),
            ));
        }
        profil.chemin_fichier = Some(chemin.to_path_buf());
        Ok(profil)
    }

    /// Enregistre le profil dans un fichier TOML.
    pub fn sauver(&self, chemin: &Path) -> Result<()> {
        let texte = toml::to_string_pretty(self)?;
        fs::write(chemin, texte).map_err(|e| Erreur::io(chemin, e))
    }

    /// Nom de profil utilisable dans un nom de fichier.
    pub fn nom_fichier(&self) -> String {
        let nom: String = self
            .nom
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if nom.is_empty() {
            "profil".to_string()
        } else {
            nom
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valeurs_par_defaut_a_la_lecture() {
        let toml = "nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"miroir\"\n";
        let p: Profil = toml::from_str(toml).unwrap();
        assert_eq!(p.tolerance_s, 2);
        assert!(p.tolerance_heure);
        assert_eq!(p.garde_suppression_pct, 100);
        assert_eq!(p.exclusions.len(), 3);
        assert_eq!(p.mode, Mode::Miroir);
        assert!(p.dossier_etat.is_none());
        assert_eq!(p.type_filtre, TypeFiltre::Dos);
        assert!(p.attributs.ignorer_temporaires);
        assert_eq!(p.copie.essais, 1);
        assert!(p.programme_avant.is_none());
    }

    #[test]
    fn options_v02_lues() {
        let toml = r#"
nom = "t"
gauche = "a"
droite = "b"
mode = "sauvegarde"
type_filtre = "regex"
inclusions = ["x"]
[decisions]
deux_cotes = "plus_grand"
seulement_droite = "supprimer"
delai_suppression_jours = 30
[garde]
max_erreurs = 5
[versions]
droite = true
max_versions = 3
[programme_avant]
commande = "cmd"
codes_acceptes = "0, 1"
"#;
        let p: Profil = toml::from_str(toml).unwrap();
        assert_eq!(p.type_filtre, TypeFiltre::Regex);
        assert_eq!(p.decisions.deux_cotes, Some(DecisionDeuxCotes::PlusGrand));
        assert_eq!(
            p.decisions.seulement_droite,
            Some(DecisionUnCote::Supprimer)
        );
        assert_eq!(p.garde.max_erreurs, Some(5));
        assert!(p.versions.droite);
        assert!(p.programme_avant.unwrap().attendre);
    }

    #[test]
    fn aller_retour_toml() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("p.toml");
        let mut p = Profil::nouveau("essai", "g", "d", Mode::Synchro);
        p.dossier_etat = Some(PathBuf::from("etat"));
        p.sauver(&f).unwrap();
        let mut relu = Profil::charger(&f).unwrap();
        assert_eq!(relu.chemin_fichier.as_deref(), Some(f.as_path()));
        relu.chemin_fichier = None;
        assert_eq!(relu, p);
    }

    #[test]
    fn nom_de_fichier_assaini() {
        let p = Profil::nouveau("a/b c", "g", "d", Mode::Sauvegarde);
        assert_eq!(p.nom_fichier(), "a_b_c");
    }
}
