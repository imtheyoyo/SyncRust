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
    vec!["*.db-shm".to_string(), "*.db-wal".to_string()]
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

/// Élévation (droits d'administrateur) demandée par le profil.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Elevation {
    /// Aucune exigence (défaut).
    #[default]
    Indifferent,
    /// Le processus doit être élevé : sinon la CLI interactive relance
    /// l'exécution élevée, et toute autre exécution échoue clairement.
    Toujours,
    /// Le processus ne doit pas être élevé : s'il l'est, l'exécution échoue.
    Jamais,
}

/// Copie de la sécurité NTFS (propriétaire, groupe, DACL, SACL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Securite {
    /// Copie la sécurité à la copie d'un fichier et à la création d'un dossier.
    pub copier: bool,
    /// Composant copié si `copier` : le propriétaire.
    pub proprietaire: bool,
    /// Composant copié si `copier` : le groupe principal.
    pub groupe: bool,
    /// Composant copié si `copier` : la liste de contrôle d'accès (DACL).
    pub dacl: bool,
    /// Composant copié si `copier` : la liste d'audit (SACL), qui exige le
    /// privilège `SeSecurityPrivilege`.
    pub sacl: bool,
    /// Une sécurité seule différente donne une action « sécurité »
    /// (sauvegarde et miroir ; exige `copier`).
    pub comparer: bool,
}

impl Default for Securite {
    fn default() -> Self {
        Securite {
            copier: false,
            proprietaire: true,
            groupe: true,
            dacl: true,
            sacl: false,
            comparer: false,
        }
    }
}

/// Traitement d'un lien symbolique ou d'une jonction rencontré au scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraitementLien {
    /// Le lien est ignoré (comportement v0.2, défaut).
    #[default]
    Ignorer,
    /// Le lien est suivi : le contenu de la cible est copié en éléments réels.
    Suivre,
    /// Le lien est recréé à l'identique à destination.
    CopierLien,
}

/// Liens symboliques, jonctions et liens physiques.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Liens {
    /// Liens vers des fichiers.
    pub fichiers: TraitementLien,
    /// Liens vers des dossiers, jonctions comprises.
    pub dossiers: TraitementLien,
    /// `copier_lien` : réécrit les cibles ABSOLUES situées sous la racine source.
    pub corriger_cible: bool,
    /// Une jonction cachée et système (compatibilité) n'est jamais suivie.
    pub ignorer_jonctions_systeme: bool,
    /// Recrée à destination les liens physiques entre fichiers du même groupe.
    pub liens_physiques: bool,
}

impl Default for Liens {
    fn default() -> Self {
        Liens {
            fichiers: TraitementLien::Ignorer,
            dossiers: TraitementLien::Ignorer,
            corriger_cible: true,
            ignorer_jonctions_systeme: true,
            liens_physiques: false,
        }
    }
}

/// Quand lire un fichier dans un instantané VSS.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeVss {
    /// Jamais d'instantané (défaut).
    #[default]
    Non,
    /// Instantané créé au premier fichier verrouillé.
    SiVerrouille,
    /// Scan et copie depuis un instantané créé avant le scan.
    Toujours,
}

/// Fichiers verrouillés ou inaccessibles en lecture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Verrous {
    /// Nouvelles tentatives sur un fichier verrouillé (0 = échec immédiat).
    pub essais: u32,
    /// Pause en secondes entre deux tentatives.
    pub pause_s: u32,
    /// Lecture depuis un instantané VSS.
    pub vss: ModeVss,
    /// Accès refusé : relecture avec le privilège de sauvegarde.
    pub lecture_sauvegarde: bool,
}

impl Default for Verrous {
    fn default() -> Self {
        Verrous {
            essais: 0,
            pause_s: 5,
            vss: ModeVss::Non,
            lecture_sauvegarde: false,
        }
    }
}

/// Connexion à un partage réseau (un côté du profil).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnexionReseau {
    /// NOM d'une entrée du coffre de secrets (jamais l'identifiant ni le mot de passe).
    pub identifiant: String,
    /// Essayer les identifiants du coffre avant l'identité courante.
    pub identifiant_d_abord: bool,
    /// Ne jamais utiliser l'identité courante.
    pub sans_identite_courante: bool,
    /// Laisser la connexion ouverte après l'exécution.
    pub ne_pas_deconnecter: bool,
}

/// Connexions réseau du profil (sections `[reseau.gauche]` et `[reseau.droite]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reseau {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gauche: Option<ConnexionReseau>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub droite: Option<ConnexionReseau>,
}

/// Protection du coffre de secrets choisie par le profil.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionSecrets {
    /// Clé aléatoire rangée à côté du coffre, dans `data\secrets\` (défaut) :
    /// les tâches planifiées tournent sans saisie.
    #[default]
    FichierCle,
    /// Mot de passe maître (variable `SYNCRUST_MOT_DE_PASSE_MAITRE` ou saisie).
    MotDePasse,
}

/// Coffre de secrets (identifiants réseau, mots de passe d'archive).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Secrets {
    pub protection: ProtectionSecrets,
}

/// Compression des fichiers écrits à droite.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeCompression {
    /// Pas de compression (défaut).
    #[default]
    Aucune,
    /// Une archive par fichier : `x.ext` devient `x.ext.zip`.
    ParFichier,
    /// Une seule archive dans `droite`.
    Unique,
}

/// Chiffrement des archives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Chiffrement {
    #[default]
    Aucun,
    /// AES-256 (format AE-2).
    Aes256,
}

fn defaut_nom_archive() -> String {
    "%PROFILENAME%.zip".to_string()
}
fn defaut_niveau() -> u32 {
    6
}
fn defaut_non_compresses() -> Vec<String> {
    [
        "jpg", "jpeg", "png", "gif", "webp", "zip", "7z", "rar", "gz", "bz2", "xz", "zst", "mp3",
        "m4a", "ogg", "flac", "mp4", "mkv", "avi", "mov", "docx", "xlsx", "pptx", "odt", "ods",
        "odp",
    ]
    .iter()
    .map(|e| e.to_string())
    .collect()
}

/// Compression et chiffrement de la destination (ZIP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compression {
    pub mode: ModeCompression,
    /// Niveau Deflate de 0 (stocké) à 9.
    pub niveau: u32,
    pub chiffrement: Chiffrement,
    /// NOM d'une entrée du coffre de secrets, jamais le mot de passe.
    pub mot_de_passe: String,
    /// Mode `unique` : nom de fichier simple de l'archive dans `droite`
    /// (variables permises).
    pub nom_archive: String,
    /// Extensions stockées sans compression (sans point, sans casse).
    pub non_compresses: Vec<String>,
}

impl Default for Compression {
    fn default() -> Self {
        Compression {
            mode: ModeCompression::Aucune,
            niveau: defaut_niveau(),
            chiffrement: Chiffrement::Aucun,
            mot_de_passe: String::new(),
            nom_archive: defaut_nom_archive(),
            non_compresses: defaut_non_compresses(),
        }
    }
}

/// Vrai si la valeur est celle par défaut (le champ n'est alors pas écrit :
/// un profil v0.2 enregistré par la v0.3 reste identique).
fn est_defaut<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Tables à clés libres : leur contenu n'est jamais signalé.
const TABLES_LIBRES: &[&str] = &["variables"];

/// Arbre de toutes les clés connues d'un profil (valeurs par défaut comprises,
/// y compris les champs que la sérialisation omet quand ils sont par défaut).
fn schema_profil() -> serde_json::Value {
    use serde_json::to_value;
    let mut p = Profil::nouveau("", "", "", Mode::Sauvegarde);
    p.inclusions = vec![String::new()];
    p.programme_avant = Some(Programme::default());
    p.programme_apres = Some(Programme::default());
    p.dossier_etat = Some(PathBuf::new());
    p.reseau.gauche = Some(ConnexionReseau::default());
    p.reseau.droite = Some(ConnexionReseau::default());
    let mut v = to_value(&p).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("elevation".into(), to_value(Elevation::default()).unwrap());
        o.insert("securite".into(), to_value(Securite::default()).unwrap());
        o.insert("liens".into(), to_value(Liens::default()).unwrap());
        o.insert("verrous".into(), to_value(Verrous::default()).unwrap());
        o.insert("secrets".into(), to_value(Secrets::default()).unwrap());
        o.insert(
            "compression".into(),
            to_value(Compression::default()).unwrap(),
        );
        o.insert("variables".into(), serde_json::json!({}));
    }
    v
}

/// Liste les chemins de clés présents dans `brut` (profil lu en TOML ou en JSON)
/// mais inconnus du modèle, à tout niveau (ex. `liens.traitement`). Les tables à
/// clés libres (`variables`) ne sont pas explorées. Ordre : celui du fichier.
pub fn champs_inconnus(brut: &serde_json::Value) -> Vec<String> {
    fn marcher(
        brut: &serde_json::Value,
        modele: &serde_json::Value,
        chemin: &str,
        out: &mut Vec<String>,
    ) {
        let (Some(b), Some(m)) = (brut.as_object(), modele.as_object()) else {
            return;
        };
        for (cle, val) in b {
            let complet = if chemin.is_empty() {
                cle.clone()
            } else {
                format!("{chemin}.{cle}")
            };
            if TABLES_LIBRES.contains(&complet.as_str()) {
                continue;
            }
            match m.get(cle) {
                None => out.push(complet),
                Some(sous) => marcher(val, sous, &complet, out),
            }
        }
    }
    let mut out = Vec::new();
    marcher(brut, &schema_profil(), "", &mut out);
    out
}

/// Message de journal pour un champ inconnu.
pub fn message_champ_inconnu(chemin: &str) -> String {
    format!("profil : champ inconnu ignoré : {chemin}")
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
    /// Élévation exigée (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub elevation: Elevation,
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
    /// Copie de la sécurité NTFS (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub securite: Securite,
    /// Liens symboliques, jonctions, liens physiques (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub liens: Liens,
    /// Fichiers verrouillés, VSS, lecture de sauvegarde (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub verrous: Verrous,
    /// Connexions réseau (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub reseau: Reseau,
    /// Coffre de secrets (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub secrets: Secrets,
    /// Compression et chiffrement de la destination (v0.3).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub compression: Compression,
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
    /// Chemins des clés du fichier TOML absentes du modèle (ex. `liens.traitement`),
    /// ignorées à la lecture et signalées au journal (non sérialisé).
    #[serde(skip)]
    pub champs_inconnus: Vec<String>,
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
            elevation: Elevation::default(),
            variables: Default::default(),
            autoinc: AutoInc::default(),
            decisions: Decisions::default(),
            garde: Garde::default(),
            attributs: Attributs::default(),
            copie: Copie::default(),
            versions: Versions::default(),
            securite: Securite::default(),
            liens: Liens::default(),
            verrous: Verrous::default(),
            reseau: Reseau::default(),
            secrets: Secrets::default(),
            compression: Compression::default(),
            programme_avant: None,
            programme_apres: None,
            dossier_etat: None,
            chemin_fichier: None,
            champs_inconnus: Vec::new(),
        }
    }

    /// Charge un profil depuis un fichier TOML.
    pub fn charger(chemin: &Path) -> Result<Profil> {
        let texte = fs::read_to_string(chemin).map_err(|e| Erreur::io(chemin, e))?;
        let mut profil: Profil = toml::from_str(&texte)?;
        // Le texte est déjà du TOML valide ici ; une conversion qui échouerait
        // simplement ne signalerait rien.
        if let Ok(brut) = toml::from_str::<serde_json::Value>(&texte) {
            profil.champs_inconnus = champs_inconnus(&brut);
        }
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

    /// Vérifie la cohérence des options entre elles (fonction pure, sans accès
    /// au disque). Appelée par le moteur, par `calculer_plan` et à la création
    /// d'un profil par le serveur MCP. Refuse, avec un message clair :
    ///
    /// - une compression en mode `synchro` ;
    /// - une compression avec une décision qui écrirait à gauche depuis
    ///   l'archive (`deux_cotes` autre que `gauche_ecrase` ou `rien`,
    ///   `seulement_droite = copier`) ou qui supprimerait la source
    ///   (`seulement_gauche = supprimer`) ;
    /// - une compression avec `methode_lente`, `securite.copier`, `copier_lien`
    ///   ou `liens_physiques` ;
    /// - le mode `unique` avec `versions.droite` ;
    /// - en mode `unique`, un `nom_archive` vide, `.`, `..` ou contenant `\`, `/` ou `:` ;
    /// - `aes256` sans compression ou sans `mot_de_passe` ;
    /// - un `niveau` supérieur à 9 ;
    /// - `suivre` en `synchro` ;
    /// - `securite.comparer` sans `copier`, ou en `synchro`.
    ///
    /// Un profil v0.2 est toujours cohérent.
    pub fn verifier_coherence(&self) -> Result<()> {
        let refus = |m: &str| Err(Erreur::Profil(m.to_string()));
        let c = &self.compression;
        let compresse = c.mode != ModeCompression::Aucune;
        if c.niveau > 9 {
            return refus("compression.niveau doit être compris entre 0 et 9");
        }
        if c.chiffrement == Chiffrement::Aes256 {
            if !compresse {
                return refus("compression.chiffrement exige un mode de compression");
            }
            if c.mot_de_passe.trim().is_empty() {
                return refus(
                    "compression.chiffrement exige compression.mot_de_passe \
                     (nom d'une entrée du coffre de secrets)",
                );
            }
        }
        if compresse {
            if self.mode == Mode::Synchro {
                return refus("la compression est incompatible avec le mode synchro");
            }
            let d = &self.decisions;
            if !matches!(
                d.deux_cotes,
                None | Some(DecisionDeuxCotes::GaucheEcrase) | Some(DecisionDeuxCotes::Rien)
            ) {
                return refus(
                    "compression : « deux_cotes » doit être gauche_ecrase ou rien \
                     (l'archive n'écrase jamais la source)",
                );
            }
            if d.seulement_droite == Some(DecisionUnCote::Copier) {
                return refus(
                    "compression : « seulement_droite = copier » est impossible \
                     (l'archive n'écrit jamais dans la source)",
                );
            }
            if d.seulement_gauche == Some(DecisionUnCote::Supprimer) {
                return refus(
                    "compression : « seulement_gauche = supprimer » est impossible \
                     (la source n'est jamais modifiée)",
                );
            }
            if d.methode_lente {
                return refus("la compression est incompatible avec methode_lente");
            }
            if self.securite.copier {
                return refus("la compression est incompatible avec securite.copier");
            }
            if self.liens.fichiers == TraitementLien::CopierLien
                || self.liens.dossiers == TraitementLien::CopierLien
            {
                return refus("la compression est incompatible avec liens = copier_lien");
            }
            if self.liens.liens_physiques {
                return refus("la compression est incompatible avec liens.liens_physiques");
            }
        }
        if c.mode == ModeCompression::Unique {
            if self.versions.droite {
                return refus(
                    "le mode de compression « unique » est incompatible avec versions.droite \
                     (utilisez la rotation %AUTOINC%)",
                );
            }
            let nom = c.nom_archive.trim();
            if nom.is_empty() || nom == "." || nom == ".." || nom.contains(['\\', '/', ':']) {
                return refus(
                    "compression.nom_archive doit être un nom de fichier simple \
                     (ni vide, ni « \\ », « / » ou « : »)",
                );
            }
        }
        if self.mode == Mode::Synchro {
            if self.liens.fichiers == TraitementLien::Suivre
                || self.liens.dossiers == TraitementLien::Suivre
            {
                return refus("liens = suivre est incompatible avec le mode synchro");
            }
            if self.securite.comparer {
                return refus("securite.comparer est incompatible avec le mode synchro");
            }
        }
        if self.securite.comparer && !self.securite.copier {
            return refus("securite.comparer exige securite.copier");
        }
        Ok(())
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
        assert_eq!(p.exclusions, vec!["*.db-shm", "*.db-wal"]);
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
    fn profil_v02_lu_avec_les_valeurs_par_defaut_v03() {
        let toml = "nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"synchro\"\n";
        let p: Profil = toml::from_str(toml).unwrap();
        assert_eq!(p.elevation, Elevation::Indifferent);
        assert!(!p.securite.copier && p.securite.proprietaire && p.securite.groupe);
        assert!(p.securite.dacl && !p.securite.sacl && !p.securite.comparer);
        assert_eq!(p.liens.fichiers, TraitementLien::Ignorer);
        assert_eq!(p.liens.dossiers, TraitementLien::Ignorer);
        assert!(p.liens.corriger_cible && p.liens.ignorer_jonctions_systeme);
        assert!(!p.liens.liens_physiques);
        assert_eq!((p.verrous.essais, p.verrous.pause_s), (0, 5));
        assert_eq!(p.verrous.vss, ModeVss::Non);
        assert!(!p.verrous.lecture_sauvegarde);
        assert!(p.reseau.gauche.is_none() && p.reseau.droite.is_none());
        assert_eq!(p.secrets.protection, ProtectionSecrets::FichierCle);
        assert_eq!(p.compression.mode, ModeCompression::Aucune);
        assert_eq!(p.compression.niveau, 6);
        assert_eq!(p.compression.chiffrement, Chiffrement::Aucun);
        assert_eq!(p.compression.nom_archive, "%PROFILENAME%.zip");
        assert!(p.compression.non_compresses.iter().any(|e| e == "jpg"));
        assert!(p.verifier_coherence().is_ok());
    }

    #[test]
    fn profil_v02_enregistre_a_l_identique() {
        // Aucune section v0.3 n'est écrite pour un profil v0.2.
        let p = Profil::nouveau("essai", "g", "d", Mode::Miroir);
        let texte = toml::to_string_pretty(&p).unwrap();
        for absent in [
            "elevation",
            "securite",
            "liens",
            "verrous",
            "reseau",
            "secrets",
            "compression",
        ] {
            assert!(!texte.contains(absent), "{absent} dans :\n{texte}");
        }
        let relu: Profil = toml::from_str(&texte).unwrap();
        assert_eq!(relu, p);
    }

    #[test]
    fn exemples_du_plan_se_lisent_et_font_l_aller_retour() {
        let a = r#"
nom = "Documents vers NAS"
gauche = 'D:\Documents'
droite = '\\nas\sauvegardes\Documents'
mode = "miroir"
elevation = "toujours"
[decisions]
seulement_droite = "supprimer"
[securite]
copier = true
comparer = true
[liens]
fichiers = "copier_lien"
dossiers = "copier_lien"
liens_physiques = true
[verrous]
essais = 2
vss = "si_verrouille"
lecture_sauvegarde = true
[reseau.droite]
identifiant = "nas-sauvegarde"
identifiant_d_abord = true
[secrets]
protection = "mot_de_passe"
"#;
        let p: Profil = toml::from_str(a).unwrap();
        assert_eq!(p.elevation, Elevation::Toujours);
        assert_eq!(p.liens.fichiers, TraitementLien::CopierLien);
        assert_eq!(p.verrous.vss, ModeVss::SiVerrouille);
        assert_eq!(
            p.reseau.droite.as_ref().unwrap().identifiant,
            "nas-sauvegarde"
        );
        assert!(p.reseau.gauche.is_none());
        assert_eq!(p.secrets.protection, ProtectionSecrets::MotDePasse);
        assert!(p.verifier_coherence().is_ok());
        let relu: Profil = toml::from_str(&toml::to_string_pretty(&p).unwrap()).unwrap();
        assert_eq!(relu, p);

        let b = r#"
nom = "Projets chiffrés"
gauche = 'D:\Projets'
droite = '%LABEL=SAUVEGARDE%Archives'
mode = "sauvegarde"
[autoinc]
actif = true
max = 7
[compression]
mode = "unique"
nom_archive = "projets_%AUTOINC%.zip"
chiffrement = "aes256"
mot_de_passe = "archive-projets"
non_compresses = ["jpg", "png"]
[verrous]
vss = "toujours"
"#;
        let p: Profil = toml::from_str(b).unwrap();
        assert_eq!(p.compression.mode, ModeCompression::Unique);
        assert_eq!(p.compression.chiffrement, Chiffrement::Aes256);
        assert!(p.verifier_coherence().is_ok());
        let relu: Profil = toml::from_str(&toml::to_string_pretty(&p).unwrap()).unwrap();
        assert_eq!(relu, p);
    }

    #[test]
    fn aller_retour_json_pour_le_serveur_mcp() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.liens.fichiers = TraitementLien::Suivre;
        p.reseau.gauche = Some(ConnexionReseau::default());
        p.compression.mode = ModeCompression::ParFichier;
        let v = serde_json::to_value(&p).unwrap();
        let relu: Profil = serde_json::from_value(v).unwrap();
        assert_eq!(relu, p);
    }

    fn p(mode: Mode) -> Profil {
        Profil::nouveau("t", "g", "d", mode)
    }

    fn avec(mode: Mode, f: impl FnOnce(&mut Profil)) -> Profil {
        let mut x = p(mode);
        f(&mut x);
        x
    }

    #[test]
    fn coherence_table() {
        use ModeCompression::{ParFichier, Unique};
        let cas: Vec<(&str, Profil, bool)> = vec![
            ("défaut sauvegarde", p(Mode::Sauvegarde), true),
            ("défaut miroir", p(Mode::Miroir), true),
            ("défaut synchro", p(Mode::Synchro), true),
            (
                "compression par fichier en sauvegarde",
                avec(Mode::Sauvegarde, |x| x.compression.mode = ParFichier),
                true,
            ),
            (
                "compression unique en miroir",
                avec(Mode::Miroir, |x| x.compression.mode = Unique),
                true,
            ),
            (
                "compression en synchro",
                avec(Mode::Synchro, |x| x.compression.mode = Unique),
                false,
            ),
            (
                "deux_cotes plus_recent avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.decisions.deux_cotes = Some(DecisionDeuxCotes::PlusRecent);
                }),
                false,
            ),
            (
                "deux_cotes rien avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.decisions.deux_cotes = Some(DecisionDeuxCotes::Rien);
                }),
                true,
            ),
            (
                "seulement_droite copier avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.decisions.seulement_droite = Some(DecisionUnCote::Copier);
                }),
                false,
            ),
            (
                "seulement_gauche supprimer avec compression",
                avec(Mode::Miroir, |x| {
                    x.compression.mode = ParFichier;
                    x.decisions.seulement_gauche = Some(DecisionUnCote::Supprimer);
                }),
                false,
            ),
            (
                "methode_lente avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.decisions.methode_lente = true;
                }),
                false,
            ),
            (
                "securite.copier avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.securite.copier = true;
                }),
                false,
            ),
            (
                "copier_lien (dossiers) avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.liens.dossiers = TraitementLien::CopierLien;
                }),
                false,
            ),
            (
                "suivre avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.liens.fichiers = TraitementLien::Suivre;
                }),
                true,
            ),
            (
                "liens_physiques avec compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.liens.liens_physiques = true;
                }),
                false,
            ),
            (
                "unique avec versions.droite",
                avec(Mode::Miroir, |x| {
                    x.compression.mode = Unique;
                    x.versions.droite = true;
                }),
                false,
            ),
            (
                "par_fichier avec versions.droite",
                avec(Mode::Miroir, |x| {
                    x.compression.mode = ParFichier;
                    x.versions.droite = true;
                }),
                true,
            ),
            (
                "nom_archive vide",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "  ".into();
                }),
                false,
            ),
            (
                "nom_archive avec antislash",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "a\\b.zip".into();
                }),
                false,
            ),
            (
                "nom_archive avec barre",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "a/b.zip".into();
                }),
                false,
            ),
            (
                "nom_archive avec deux-points",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "C:a.zip".into();
                }),
                false,
            ),
            (
                "nom_archive ..",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "..".into();
                }),
                false,
            ),
            (
                "nom_archive simple",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = Unique;
                    x.compression.nom_archive = "projets.zip".into();
                }),
                true,
            ),
            (
                "aes256 sans compression",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.chiffrement = Chiffrement::Aes256;
                    x.compression.mot_de_passe = "m".into();
                }),
                false,
            ),
            (
                "aes256 sans mot de passe",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.compression.chiffrement = Chiffrement::Aes256;
                }),
                false,
            ),
            (
                "aes256 complet",
                avec(Mode::Sauvegarde, |x| {
                    x.compression.mode = ParFichier;
                    x.compression.chiffrement = Chiffrement::Aes256;
                    x.compression.mot_de_passe = "archive".into();
                }),
                true,
            ),
            (
                "niveau 9",
                avec(Mode::Sauvegarde, |x| x.compression.niveau = 9),
                true,
            ),
            (
                "niveau 10",
                avec(Mode::Sauvegarde, |x| x.compression.niveau = 10),
                false,
            ),
            (
                "suivre en synchro (fichiers)",
                avec(Mode::Synchro, |x| x.liens.fichiers = TraitementLien::Suivre),
                false,
            ),
            (
                "suivre en synchro (dossiers)",
                avec(Mode::Synchro, |x| x.liens.dossiers = TraitementLien::Suivre),
                false,
            ),
            (
                "suivre en miroir",
                avec(Mode::Miroir, |x| x.liens.dossiers = TraitementLien::Suivre),
                true,
            ),
            (
                "copier_lien en synchro",
                avec(Mode::Synchro, |x| {
                    x.liens.fichiers = TraitementLien::CopierLien
                }),
                true,
            ),
            (
                "securite.comparer sans copier",
                avec(Mode::Sauvegarde, |x| x.securite.comparer = true),
                false,
            ),
            (
                "securite.comparer en synchro",
                avec(Mode::Synchro, |x| {
                    x.securite.copier = true;
                    x.securite.comparer = true;
                }),
                false,
            ),
            (
                "securite.comparer en miroir",
                avec(Mode::Miroir, |x| {
                    x.securite.copier = true;
                    x.securite.comparer = true;
                }),
                true,
            ),
            (
                "securite.copier en synchro",
                avec(Mode::Synchro, |x| x.securite.copier = true),
                true,
            ),
        ];
        for (nom, profil, attendu) in cas {
            let r = profil.verifier_coherence();
            assert_eq!(r.is_ok(), attendu, "{nom} : {r:?}");
            if let Err(e) = r {
                assert!(matches!(e, Erreur::Profil(_)), "{nom}");
            }
        }
    }

    fn inconnus(toml: &str) -> Vec<String> {
        champs_inconnus(&toml::from_str::<serde_json::Value>(toml).unwrap())
    }

    const BASE: &str = "nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"sauvegarde\"\n";

    #[test]
    fn champ_inconnu_a_la_racine() {
        let t = format!("{BASE}tolerence_s = 3\n");
        assert_eq!(inconnus(&t), vec!["tolerence_s"]);
    }

    #[test]
    fn champ_inconnu_en_section() {
        let t = format!("{BASE}[liens]\ntraitement = \"suivre\"\n");
        assert_eq!(inconnus(&t), vec!["liens.traitement"]);
    }

    #[test]
    fn champ_inconnu_en_sous_section() {
        let t = format!("{BASE}[reseau.gauche]\nidentifiant = \"x\"\nmot_de_passe = \"y\"\n");
        assert_eq!(inconnus(&t), vec!["reseau.gauche.mot_de_passe"]);
        let t = format!("{BASE}[programme_avant]\ncommande = \"x\"\nbidule = 1\n");
        assert_eq!(inconnus(&t), vec!["programme_avant.bidule"]);
    }

    #[test]
    fn variables_libres_et_champs_connus_sans_alerte() {
        let t = format!(
            "{BASE}elevation = \"jamais\"\ninclusions = [\"*.txt\"]\ndossier_etat = \"e\"\n\
             [variables]\nlibre = \"v\"\n[securite]\ncopier = true\n[liens]\n[verrous]\n\
             [secrets]\n[compression]\n[reseau.droite]\nidentifiant = \"x\"\n\
             [programme_apres]\n[decisions]\n[garde]\nmax_erreurs = 2\n"
        );
        assert_eq!(inconnus(&t), Vec::<String>::new());
    }

    #[test]
    fn charger_conserve_les_champs_inconnus() {
        let d = std::env::temp_dir().join(format!("syncrust-inconnus-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("p.toml");
        std::fs::write(&f, format!("{BASE}[liens]\ntraitement = \"suivre\"\n")).unwrap();
        let p = Profil::charger(&f).unwrap();
        assert_eq!(p.champs_inconnus, vec!["liens.traitement"]);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn nom_de_fichier_assaini() {
        let p = Profil::nouveau("a/b c", "g", "d", Mode::Sauvegarde);
        assert_eq!(p.nom_fichier(), "a_b_c");
    }
}
