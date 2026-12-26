//! Sections du profil ajoutées par la v0.5 (`docs/PLAN_v0.5.md` §3) :
//! identifiant stable (`id`), `[planification]` (tâche du Planificateur de
//! tâches de Windows, couche B), `[[declencheurs]]` (surveillés par
//! `syncrust veille`, couche A), `[notifications]` et `[journal]`.
//!
//! Toutes ces clés sont facultatives et ne sont jamais écrites quand elles
//! valent leur défaut : un profil v0.1 à v0.4 relu puis réécrit reste
//! identique. L'`id` n'est jamais ajouté par [`crate::Profil::sauver`] : il est
//! inséré textuellement en tête du fichier par [`inserer_id`] (commentaires et
//! mise en forme préservés), sur commande explicite (`syncrust planifier`).
//!
//! Ce module contient aussi les analyseurs purs partagés avec la veille
//! (lot F) : fenêtre horaire ([`FenetreHoraire`]) et raccourci clavier
//! ([`Raccourci`]).

use crate::distant::{CoteProfil, Racine};
use crate::erreur::{Erreur, Result};
use crate::profil::{ModeCompression, Profil};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

// ---------------------------------------------------------------------------
// Aides de sérialisation
// ---------------------------------------------------------------------------

fn est_defaut<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}
fn vrai() -> bool {
    true
}
fn est_vrai(v: &bool) -> bool {
    *v
}
fn un() -> u32 {
    1
}
fn est_un(v: &u32) -> bool {
    *v == 1
}

/// Date et heure LOCALES `AAAA-MM-JJTHH:MM` (secondes acceptées à la lecture,
/// jamais écrites si nulles). Une chaîne vide vaut « absente ».
mod date_locale {
    use super::*;

    pub fn analyser(texte: &str) -> std::result::Result<NaiveDateTime, String> {
        let t = texte.trim();
        for format in ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"] {
            if let Ok(d) = NaiveDateTime::parse_from_str(t, format) {
                return Ok(d);
            }
        }
        if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
            return Ok(d.and_time(NaiveTime::MIN));
        }
        Err(format!(
            "date et heure illisibles : « {t} » (attendu : AAAA-MM-JJTHH:MM, heure locale)"
        ))
    }

    pub fn formater(d: &NaiveDateTime) -> String {
        use chrono::Timelike;
        if d.second() == 0 {
            d.format("%Y-%m-%dT%H:%M").to_string()
        } else {
            d.format("%Y-%m-%dT%H:%M:%S").to_string()
        }
    }

    pub fn serialize<S: Serializer>(
        v: &Option<NaiveDateTime>,
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match v {
            Some(d) => s.serialize_str(&formater(d)),
            None => s.serialize_str(""),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<NaiveDateTime>, D::Error> {
        let texte = String::deserialize(d)?;
        if texte.trim().is_empty() {
            return Ok(None);
        }
        analyser(&texte).map(Some).map_err(serde::de::Error::custom)
    }
}

/// Énumération facultative écrite comme une chaîne ; `""` vaut `None`.
mod enum_ou_vide {
    use super::*;

    pub fn serialize<T: Serialize, S: Serializer>(
        v: &Option<T>,
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match v {
            Some(x) => x.serialize(s),
            None => s.serialize_str(""),
        }
    }

    pub fn deserialize<'de, T: serde::de::DeserializeOwned, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<T>, D::Error> {
        let texte = String::deserialize(d)?;
        if texte.trim().is_empty() {
            return Ok(None);
        }
        T::deserialize(
            serde::de::value::StrDeserializer::<serde::de::value::Error>::new(texte.trim()),
        )
        .map(Some)
        .map_err(|e| serde::de::Error::custom(e.to_string()))
    }
}

// ---------------------------------------------------------------------------
// [planification]
// ---------------------------------------------------------------------------

/// Type de calendrier d'une tâche planifiée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypePlanification {
    /// Tous les N jours (`tous_les`).
    #[default]
    Quotidien,
    /// Toutes les N semaines, les `jours` indiqués.
    Hebdomadaire,
    /// Certains jours du mois (`jours_du_mois`) ou un jour de semaine du mois
    /// (`semaine_du_mois` + `jours`), les `mois` indiqués.
    Mensuel,
    /// Une seule fois, à `debut`.
    UneFois,
    /// À l'ouverture de session de l'utilisateur (`delai_ouverture_min`).
    OuvertureSession,
}

/// Compte sous lequel la tâche s'exécute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompteProfil {
    /// Seulement quand l'utilisateur est connecté (`InteractiveToken`).
    #[default]
    Connecte,
    /// Connecté ou non, mot de passe Windows saisi à l'enregistrement
    /// (jamais stocké).
    MotDePasse,
    /// Connecté ou non, sans mot de passe (S4U : aucun accès réseau authentifié).
    SansMotDePasse,
}

/// Jour de la semaine (`lun` … `dim`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JourSemaine {
    Lun,
    Mar,
    Mer,
    Jeu,
    Ven,
    Sam,
    Dim,
}

impl JourSemaine {
    /// Jour chrono correspondant.
    pub fn chrono(self) -> chrono::Weekday {
        use chrono::Weekday::*;
        match self {
            JourSemaine::Lun => Mon,
            JourSemaine::Mar => Tue,
            JourSemaine::Mer => Wed,
            JourSemaine::Jeu => Thu,
            JourSemaine::Ven => Fri,
            JourSemaine::Sam => Sat,
            JourSemaine::Dim => Sun,
        }
    }
}

/// Mois (`jan` … `dec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mois {
    Jan,
    Fev,
    Mar,
    Avr,
    Mai,
    Juin,
    Juil,
    Aou,
    Sep,
    Oct,
    Nov,
    Dec,
}

impl Mois {
    /// Numéro du mois (1 à 12).
    pub fn numero(self) -> u32 {
        self as u32 + 1
    }
}

/// Semaine du mois pour un calendrier mensuel par jour de semaine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemaineDuMois {
    Premiere,
    Deuxieme,
    Troisieme,
    Quatrieme,
    Derniere,
}

/// Jour du mois : un numéro (1 à 31, contrôlé par `verifier_coherence`) ou
/// `"dernier"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JourDuMois {
    Numero(u32),
    Dernier,
}

impl Serialize for JourDuMois {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            JourDuMois::Numero(n) => s.serialize_u32(*n),
            JourDuMois::Dernier => s.serialize_str("dernier"),
        }
    }
}

impl<'de> Deserialize<'de> for JourDuMois {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = JourDuMois;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("un jour du mois (1 à 31) ou \"dernier\"")
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<Self::Value, E> {
                u32::try_from(v)
                    .map(JourDuMois::Numero)
                    .map_err(|_| E::custom(format!("jour du mois invalide : {v}")))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<Self::Value, E> {
                u32::try_from(v)
                    .map(JourDuMois::Numero)
                    .map_err(|_| E::custom(format!("jour du mois invalide : {v}")))
            }
            fn visit_str<E: serde::de::Error>(
                self,
                v: &str,
            ) -> std::result::Result<Self::Value, E> {
                if v.trim().eq_ignore_ascii_case("dernier") {
                    Ok(JourDuMois::Dernier)
                } else {
                    Err(E::custom(format!(
                        "jour du mois invalide : « {v} » (1 à 31 ou \"dernier\")"
                    )))
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// Section `[planification]` : une tâche du Planificateur de tâches par profil.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Planification {
    /// Faux : tâche conservée mais désactivée.
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub actif: bool,
    #[serde(rename = "type", default)]
    pub type_: TypePlanification,
    /// Date et heure LOCALES de début (l'heure suit les changements d'heure).
    /// Obligatoire sauf pour `ouverture_session` (écart au plan §9, qui la
    /// typait `NaiveDateTime` : une ouverture de session n'a pas de début).
    #[serde(default, with = "date_locale", skip_serializing_if = "Option::is_none")]
    pub debut: Option<NaiveDateTime>,
    /// Date d'expiration facultative.
    #[serde(default, with = "date_locale", skip_serializing_if = "Option::is_none")]
    pub fin: Option<NaiveDateTime>,
    /// Quotidien : tous les N jours ; hebdomadaire : toutes les N semaines.
    #[serde(default = "un", skip_serializing_if = "est_un")]
    pub tous_les: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jours: Vec<JourSemaine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jours_du_mois: Vec<JourDuMois>,
    #[serde(
        default,
        with = "enum_ou_vide",
        skip_serializing_if = "Option::is_none"
    )]
    pub semaine_du_mois: Option<SemaineDuMois>,
    /// Vide : tous les mois.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mois: Vec<Mois>,
    /// Répétition dans la journée (0 = aucune ; au moins 5).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub repeter_toutes_min: u32,
    /// Durée de la répétition (0 = jusqu'à la fin de la journée).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub repeter_pendant_min: u32,
    /// Ouverture de session : délai après la connexion.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub delai_ouverture_min: u32,
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub compte: CompteProfil,
    /// Sortir l'ordinateur de la veille.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub reveiller: bool,
    /// Exécuter dès que possible si l'heure a été manquée.
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub rattrapage: bool,
    /// Pas sur batterie ; arrêt au passage sur batterie.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub secteur_seulement: bool,
    /// Durée maximale en minutes (0 = illimitée), contrôlée par SyncRust.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub duree_max_min: u32,
}

impl Default for Planification {
    fn default() -> Self {
        Planification {
            actif: true,
            type_: TypePlanification::default(),
            debut: None,
            fin: None,
            tous_les: 1,
            jours: Vec::new(),
            jours_du_mois: Vec::new(),
            semaine_du_mois: None,
            mois: Vec::new(),
            repeter_toutes_min: 0,
            repeter_pendant_min: 0,
            delai_ouverture_min: 0,
            compte: CompteProfil::default(),
            reveiller: false,
            rattrapage: true,
            secteur_seulement: false,
            duree_max_min: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// [[declencheurs]]
// ---------------------------------------------------------------------------

/// Déclencheur interne surveillé par `syncrust veille` (couche A). Les champs
/// communs (`actif`, `interactif`) sont à plat à côté de `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Declencheur {
    #[serde(flatten)]
    pub genre: GenreDeclencheur,
    /// Faux : déclencheur ignoré par la veille.
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub actif: bool,
    /// Toast « début » et invite UAC permise (`PLAN_v0.5.md` §5.5).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub interactif: bool,
}

impl Declencheur {
    /// Déclencheur actif, non interactif.
    pub fn nouveau(genre: GenreDeclencheur) -> Self {
        Declencheur {
            genre,
            actif: true,
            interactif: false,
        }
    }
}

/// Genre d'un déclencheur interne (`type = "…"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GenreDeclencheur {
    Periodique(DeclPeriodique),
    Fichiers(DeclFichiers),
    Peripherique(DeclPeripherique),
    Raccourci(DeclRaccourci),
    Programme(DeclProgramme),
}

impl GenreDeclencheur {
    /// Nom du type, tel qu'écrit dans le profil.
    pub fn nom(&self) -> &'static str {
        match self {
            GenreDeclencheur::Periodique(_) => "periodique",
            GenreDeclencheur::Fichiers(_) => "fichiers",
            GenreDeclencheur::Peripherique(_) => "peripherique",
            GenreDeclencheur::Raccourci(_) => "raccourci",
            GenreDeclencheur::Programme(_) => "programme",
        }
    }
}

fn soixante() -> u32 {
    60
}
fn trente() -> u32 {
    30
}
fn cinq() -> u32 {
    5
}

/// Exécution toutes les N minutes, dans une fenêtre et certains jours.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclPeriodique {
    #[serde(default = "soixante")]
    pub toutes_les_min: u32,
    /// `HH:MM-HH:MM`, peut passer minuit ; vide : toute la journée.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fenetre: String,
    /// Vide : tous les jours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jours: Vec<JourSemaine>,
    /// > 0 : seulement si l'utilisateur est inactif depuis N minutes.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub inactivite_min: u32,
    /// Une exécution dès le démarrage de la veille.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub au_demarrage: bool,
}

/// Côtés surveillés par un déclencheur de fichiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CotesSurveilles {
    #[default]
    Gauche,
    Droite,
    LesDeux,
}

/// Changements de fichiers, avec délai de calme.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclFichiers {
    #[serde(default)]
    pub cotes: CotesSurveilles,
    /// Délai de calme en secondes, remis à zéro à chaque événement (au moins 2).
    #[serde(default = "trente")]
    pub calme_s: u32,
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub inactivite_min: u32,
}

/// Insertion d'un disque ou d'une clé USB (filtres en ET, jokers sans casse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclPeripherique {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lettre: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub etiquette: String,
    /// Numéro de série du volume, `XXXX-XXXX`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub numero_serie: String,
    /// Attente après l'arrivée du volume.
    #[serde(default = "cinq")]
    pub delai_s: u32,
}

/// Raccourci clavier global.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclRaccourci {
    /// `Ctrl+Alt+S`, voir [`Raccourci::analyser`].
    pub touches: String,
}

/// Événement d'un déclencheur de programme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvenementProgramme {
    Demarrage,
    #[default]
    Arret,
}

/// Démarrage ou arrêt d'un programme.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclProgramme {
    #[serde(default)]
    pub evenement: EvenementProgramme,
    /// Nom d'image (`outlook.exe`), jokers, sans casse.
    pub nom: String,
    #[serde(default = "cinq")]
    pub delai_s: u32,
}

// ---------------------------------------------------------------------------
// [notifications]
// ---------------------------------------------------------------------------

/// Seuil de notification selon le code de retour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quand {
    /// Toujours.
    #[default]
    Toujours,
    /// Code ≥ 1.
    Avertissement,
    /// Code ≥ 2.
    Echec,
}

impl Quand {
    /// Vrai si une exécution de code `code` atteint ce seuil.
    pub fn atteint(self, code: i32) -> bool {
        match self {
            Quand::Toujours => true,
            Quand::Avertissement => code >= 1,
            Quand::Echec => code >= 2,
        }
    }
}

/// Valeurs communes aux canaux de notification (chacun peut surcharger `quand`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notifications {
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub quand: Quand,
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub pas_en_simulation: bool,
    /// Aucune notification pour une exécution lancée à la main.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub pas_manuel: bool,
    /// La veille notifie une exécution planifiée manquée.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub signaler_manquees: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<NotifToast>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub webhook: Vec<NotifWebhook>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<NotifEmail>,
}

impl Default for Notifications {
    fn default() -> Self {
        Notifications {
            quand: Quand::Toujours,
            pas_en_simulation: true,
            pas_manuel: false,
            signaler_manquees: false,
            toast: None,
            webhook: Vec::new(),
            email: None,
        }
    }
}

impl Notifications {
    /// Vrai si au moins un canal est configuré et actif.
    pub fn a_des_canaux(&self) -> bool {
        self.toast.as_ref().is_some_and(|t| t.actif)
            || !self.webhook.is_empty()
            || self.email.as_ref().is_some_and(|e| e.actif)
    }
}

/// `[notifications.toast]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotifToast {
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub actif: bool,
    /// Surcharge de `notifications.quand`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quand: Option<Quand>,
}

/// Méthode HTTP d'un webhook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodeWebhook {
    /// POST si `message` n'est pas vide, sinon GET.
    #[default]
    Auto,
    Get,
    Post,
}

fn dix() -> u32 {
    10
}
fn deux() -> u32 {
    2
}

/// `[[notifications.webhook]]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotifWebhook {
    /// URL (gabarit `%NOM%`), ou vide si `url_coffre`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// NOM d'une entrée du coffre dont le mot de passe est l'URL.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url_coffre: String,
    /// NOM d'une entrée du coffre : en-tête `Authorization: Bearer …`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub jeton_coffre: String,
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub methode: MethodeWebhook,
    /// Corps (gabarit) ; vide : pas de corps.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// Vide : `text/plain; charset=utf-8` (choix du lot D).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub type_contenu: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quand: Option<Quand>,
    #[serde(default = "dix")]
    pub delai_s: u32,
    /// 1 = aucun réessai ; au plus 5.
    #[serde(default = "deux")]
    pub essais: u32,
    #[serde(default = "cinq")]
    pub pause_s: u32,
}

/// Format du corps d'un e-mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatEmail {
    #[default]
    Html,
    Texte,
}

/// Pièce jointe d'un e-mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PieceJointe {
    Aucune,
    /// JSONL + HTML compressés.
    #[default]
    Zip,
    Html,
}

fn objet_defaut() -> String {
    "SyncRust : %PROFILENAME% : %RUNRESULT%".into()
}

/// `[notifications.email]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotifEmail {
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub actif: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quand: Option<Quand>,
    /// Compte `[smtp.<nom>]` de `data\syncrust.toml`.
    #[serde(default)]
    pub compte: String,
    #[serde(default)]
    pub a: Vec<String>,
    #[serde(default = "objet_defaut")]
    pub objet: String,
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub format: FormatEmail,
    /// Gabarit facultatif ; vide : corps intégré (résumé).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub corps: String,
    #[serde(default)]
    pub joindre: PieceJointe,
    #[serde(default = "dix")]
    pub taille_max_jointe_mo: u32,
}

// ---------------------------------------------------------------------------
// [journal]
// ---------------------------------------------------------------------------

/// Section `[journal]`. Le JSONL est toujours écrit (format natif) ; HTML et
/// texte sont des rendus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionsJournal {
    /// Rendu HTML autonome.
    #[serde(default = "vrai", skip_serializing_if = "est_vrai")]
    pub html: bool,
    /// Journal texte au format v0.4 en plus.
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub texte: bool,
    /// Au plus N journaux (0 = illimité).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub garder_nombre: u32,
    /// Seulement les journaux des D derniers jours distincts (0 = illimité).
    #[serde(default, skip_serializing_if = "est_defaut")]
    pub garder_jours: u32,
    /// Vide : `journaux` à côté du profil (comportement v0.4).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dossier: String,
}

impl Default for OptionsJournal {
    fn default() -> Self {
        OptionsJournal {
            html: true,
            texte: false,
            garder_nombre: 0,
            garder_jours: 0,
            dossier: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Analyseurs purs (partagés avec la veille, lot F)
// ---------------------------------------------------------------------------

/// Fenêtre horaire `HH:MM-HH:MM` ; `fin <= debut` : la fenêtre passe minuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FenetreHoraire {
    pub debut: NaiveTime,
    pub fin: NaiveTime,
}

impl FenetreHoraire {
    /// Analyse `08:00-20:00` (espaces tolérés).
    pub fn analyser(texte: &str) -> Result<FenetreHoraire> {
        let refus = || {
            Erreur::Profil(format!(
                "fenêtre horaire illisible : « {texte} » (attendu : HH:MM-HH:MM)"
            ))
        };
        let (a, b) = texte.split_once('-').ok_or_else(refus)?;
        let lire = |s: &str| NaiveTime::parse_from_str(s.trim(), "%H:%M").map_err(|_| refus());
        let (debut, fin) = (lire(a)?, lire(b)?);
        if debut == fin {
            return Err(Erreur::Profil(format!(
                "fenêtre horaire vide : « {texte} » (début égal à la fin)"
            )));
        }
        Ok(FenetreHoraire { debut, fin })
    }

    /// Vrai si `t` est dans la fenêtre (début inclus, fin exclue).
    pub fn contient(&self, t: NaiveTime) -> bool {
        if self.debut < self.fin {
            t >= self.debut && t < self.fin
        } else {
            t >= self.debut || t < self.fin
        }
    }
}

/// Raccourci clavier analysé : modificateurs et touche (nom normalisé).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Raccourci {
    pub ctrl: bool,
    pub alt: bool,
    pub maj: bool,
    pub win: bool,
    /// Touche normalisée : `A`-`Z`, `0`-`9`, `F1`-`F24`, ou un nom parmi
    /// [`TOUCHES_NOMMEES`].
    pub touche: String,
}

/// Touches nommées acceptées en plus des lettres, chiffres et F1-F24.
pub const TOUCHES_NOMMEES: &[&str] = &[
    "ESPACE", "ENTREE", "ECHAP", "TAB", "INSER", "SUPPR", "DEBUT", "FIN", "PGPREC", "PGSUIV",
    "HAUT", "BAS", "GAUCHE", "DROITE", "PAUSE",
];

impl Raccourci {
    /// Analyse `Ctrl+Alt+S` (casse indifférente, `Maj` ou `Shift`, `Win`).
    /// Au moins un modificateur est exigé ; une seule touche.
    pub fn analyser(texte: &str) -> Result<Raccourci> {
        let refus = |m: &str| Erreur::Profil(format!("raccourci « {texte} » : {m}"));
        let mut r = Raccourci {
            ctrl: false,
            alt: false,
            maj: false,
            win: false,
            touche: String::new(),
        };
        for partie in texte.split('+').map(str::trim) {
            if partie.is_empty() {
                return Err(refus("illisible"));
            }
            let p = partie.to_uppercase();
            let modif = match p.as_str() {
                "CTRL" | "CONTROL" => Some(&mut r.ctrl),
                "ALT" => Some(&mut r.alt),
                "MAJ" | "SHIFT" => Some(&mut r.maj),
                "WIN" => Some(&mut r.win),
                _ => None,
            };
            if let Some(m) = modif {
                if *m {
                    return Err(refus("modificateur répété"));
                }
                *m = true;
                continue;
            }
            if !r.touche.is_empty() {
                return Err(refus("une seule touche est permise"));
            }
            let valide = (p.len() == 1 && p.chars().all(|c| c.is_ascii_alphanumeric()))
                || p.strip_prefix('F')
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| (1..=24).contains(&n))
                    && !p[1..].starts_with('0')
                || TOUCHES_NOMMEES.contains(&p.as_str());
            if !valide {
                return Err(refus(&format!("touche inconnue « {partie} »")));
            }
            r.touche = p;
        }
        if r.touche.is_empty() {
            return Err(refus("aucune touche"));
        }
        if !(r.ctrl || r.alt || r.maj || r.win) {
            return Err(refus(
                "au moins un modificateur est exigé (Ctrl, Alt, Maj, Win)",
            ));
        }
        Ok(r)
    }

    /// Forme normalisée `Ctrl+Alt+Maj+Win+TOUCHE` (sert à détecter les doublons).
    pub fn normalise(&self) -> String {
        let mut s = String::new();
        for (actif, nom) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.maj, "Maj+"),
            (self.win, "Win+"),
        ] {
            if actif {
                s.push_str(nom);
            }
        }
        s.push_str(&self.touche);
        s
    }
}

// ---------------------------------------------------------------------------
// Identifiant du profil
// ---------------------------------------------------------------------------

/// Nouvel identifiant aléatoire au format UUID v4 (`8-4-4-4-12` hexadécimal
/// minuscule), tiré de `getrandom`.
pub fn nouvel_id() -> Result<String> {
    let mut o = [0u8; 16];
    getrandom::fill(&mut o)
        .map_err(|e| Erreur::Profil(format!("tirage d'un identifiant impossible : {e}")))?;
    o[6] = (o[6] & 0x0f) | 0x40;
    o[8] = (o[8] & 0x3f) | 0x80;
    let h: String = o.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// Vrai si `id` est un identifiant de profil acceptable : 1 à 64 caractères
/// ASCII parmi lettres, chiffres, `-` et `_`.
pub fn id_valide(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Insère `id = "<nouvel identifiant>"` en tête du texte TOML d'un profil
/// (après un éventuel BOM), sans rien changer d'autre : commentaires, ordre et
/// fins de ligne (`\r\n` conservé) préservés. Renvoie `(nouveau texte, id)`.
///
/// Refuse un texte qui n'est pas du TOML valide, ou qui a déjà un `id`.
pub fn inserer_id(texte_toml: &str) -> Result<(String, String)> {
    let (bom, corps) = match texte_toml.strip_prefix('\u{feff}') {
        Some(reste) => ("\u{feff}", reste),
        None => ("", texte_toml),
    };
    let valeur: toml::Table = toml::from_str(corps)?;
    if valeur.contains_key("id") {
        return Err(Erreur::Profil(
            "le profil a déjà un identifiant (clé « id »)".into(),
        ));
    }
    let id = nouvel_id()?;
    let fin_ligne = if corps.contains("\r\n") { "\r\n" } else { "\n" };
    let nouveau = format!("{bom}id = \"{id}\"{fin_ligne}{corps}");
    // Contrôle : le texte obtenu se relit avec cet identifiant.
    let relu: toml::Table = toml::from_str(&nouveau[bom.len()..])?;
    if relu.get("id").and_then(|v| v.as_str()) != Some(id.as_str()) {
        return Err(Erreur::Profil(
            "insertion de l'identifiant impossible (relecture différente)".into(),
        ));
    }
    Ok((nouveau, id))
}

// ---------------------------------------------------------------------------
// Cohérence
// ---------------------------------------------------------------------------

/// Schéma d'URL de webhook : `http` ou `https`, sans identifiants dans
/// l'autorité. Les variables `%NOM%` sont permises (développées au lot D).
fn verifier_url_webhook(url: &str) -> Result<()> {
    let refus = |m: &str| Err(Erreur::Profil(format!("notifications.webhook : {m}")));
    let bas = url.trim().to_ascii_lowercase();
    let reste = match bas
        .strip_prefix("https://")
        .or_else(|| bas.strip_prefix("http://"))
    {
        Some(r) => r,
        None => return refus("l'URL doit commencer par http:// ou https://"),
    };
    let autorite = reste.split(['/', '?', '#']).next().unwrap_or_default();
    if autorite.is_empty() {
        return refus("l'URL n'a pas d'hôte");
    }
    if autorite.contains('@') {
        return refus("identifiants dans l'URL refusés (utiliser url_coffre ou jeton_coffre)");
    }
    Ok(())
}

/// Caractères interdits dans `[journal] dossier`.
fn dossier_journal_valide(d: &str) -> bool {
    d.chars().enumerate().all(|(i, c)| {
        !c.is_control() && !matches!(c, '<' | '>' | '"' | '|' | '?' | '*') && (c != ':' || i == 1)
    })
}

impl Profil {
    /// Règles de cohérence des sections v0.5 (`PLAN_v0.5.md` §3.3), appelées
    /// par [`Profil::verifier_coherence`]. Un profil sans section v0.5 est
    /// toujours accepté.
    pub fn verifier_v05(&self) -> Result<()> {
        let refus = |m: String| Err(Erreur::Profil(m));
        if let Some(id) = &self.id {
            if !id_valide(id) {
                return refus(
                    "id doit compter 1 à 64 caractères parmi lettres, chiffres, - et _".into(),
                );
            }
        }
        if let Some(p) = &self.planification {
            verifier_planification(p)?;
        }
        let mut raccourcis = std::collections::HashSet::new();
        for (i, d) in self.declencheurs.iter().enumerate() {
            let n = i + 1;
            match &d.genre {
                GenreDeclencheur::Periodique(x) => {
                    if x.toutes_les_min < 1 {
                        return refus(format!(
                            "déclencheur {n} (periodique) : toutes_les_min doit valoir au moins 1"
                        ));
                    }
                    if !x.fenetre.trim().is_empty() {
                        FenetreHoraire::analyser(&x.fenetre).map_err(|e| {
                            Erreur::Profil(format!(
                                "déclencheur {n} (periodique) : {}",
                                sans_prefixe(&e)
                            ))
                        })?;
                    }
                }
                GenreDeclencheur::Fichiers(x) => {
                    if x.calme_s < 2 {
                        return refus(format!(
                            "déclencheur {n} (fichiers) : calme_s doit valoir au moins 2"
                        ));
                    }
                    let cotes: &[CoteProfil] = match x.cotes {
                        CotesSurveilles::Gauche => &[CoteProfil::Gauche],
                        CotesSurveilles::Droite => &[CoteProfil::Droite],
                        CotesSurveilles::LesDeux => &[CoteProfil::Gauche, CoteProfil::Droite],
                    };
                    for c in cotes {
                        if matches!(self.racine(*c)?, Racine::Distante(_)) {
                            return refus(format!(
                                "déclencheur {n} (fichiers) : surveillance des fichiers \
                                 impossible sur un emplacement distant ({})",
                                c.nom()
                            ));
                        }
                    }
                    if x.cotes != CotesSurveilles::Gauche
                        && self.compression.mode != ModeCompression::Aucune
                    {
                        return refus(format!(
                            "déclencheur {n} (fichiers) : la destination est une archive ZIP, \
                             seul le côté gauche peut être surveillé"
                        ));
                    }
                }
                GenreDeclencheur::Peripherique(x) => {
                    if x.lettre.trim().is_empty()
                        && x.etiquette.trim().is_empty()
                        && x.numero_serie.trim().is_empty()
                    {
                        return refus(format!(
                            "déclencheur {n} (peripherique) : au moins un filtre est exigé \
                             (lettre, etiquette ou numero_serie)"
                        ));
                    }
                }
                GenreDeclencheur::Raccourci(x) => {
                    let r = Raccourci::analyser(&x.touches).map_err(|e| {
                        Erreur::Profil(format!("déclencheur {n} : {}", sans_prefixe(&e)))
                    })?;
                    if !raccourcis.insert(r.normalise()) {
                        return refus(format!(
                            "déclencheur {n} : le raccourci {} est utilisé deux fois",
                            r.normalise()
                        ));
                    }
                }
                GenreDeclencheur::Programme(x) => {
                    if x.nom.trim().is_empty() {
                        return refus(format!("déclencheur {n} (programme) : nom manquant"));
                    }
                }
            }
        }
        for (i, w) in self.notifications.webhook.iter().enumerate() {
            let n = i + 1;
            match (w.url.trim().is_empty(), w.url_coffre.trim().is_empty()) {
                (true, true) => {
                    return refus(format!(
                        "notifications.webhook {n} : url ou url_coffre est exigé"
                    ))
                }
                (false, false) => {
                    return refus(format!(
                        "notifications.webhook {n} : url et url_coffre sont exclusifs"
                    ))
                }
                (false, true) => verifier_url_webhook(&w.url)?,
                (true, false) => {}
            }
            if !(1..=5).contains(&w.essais) {
                return refus(format!(
                    "notifications.webhook {n} : essais doit être compris entre 1 et 5"
                ));
            }
        }
        if let Some(e) = &self.notifications.email {
            if e.a.iter().all(|a| a.trim().is_empty()) {
                return refus("notifications.email : aucun destinataire (a)".into());
            }
            if e.compte.trim().is_empty() {
                return refus(
                    "notifications.email : compte doit nommer un compte [smtp.<nom>] de \
                     data\\syncrust.toml"
                        .into(),
                );
            }
        }
        if !dossier_journal_valide(&self.journal.dossier) {
            return refus(format!(
                "journal.dossier contient des caractères interdits : « {} »",
                self.journal.dossier
            ));
        }
        Ok(())
    }

    /// Avertissements (non bloquants) des sections v0.5 : écrits au journal
    /// par le moteur et affichés par `syncrust planifier`.
    pub fn avertissements_v05(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(p) = &self.planification {
            let toast = self.notifications.toast.as_ref().is_some_and(|t| t.actif);
            if toast && p.compte != CompteProfil::Connecte {
                v.push(
                    "planification : la tâche peut s'exécuter hors de la session ouverte ; \
                     les toasts ne s'y affichent pas"
                        .into(),
                );
            }
        }
        v
    }
}

/// Message d'une `Erreur::Profil` sans le préfixe « Profil invalide : ».
fn sans_prefixe(e: &Erreur) -> String {
    match e {
        Erreur::Profil(m) => m.clone(),
        autre => autre.to_string(),
    }
}

fn verifier_planification(p: &Planification) -> Result<()> {
    let refus = |m: &str| Err(Erreur::Profil(format!("planification : {m}")));
    if p.type_ != TypePlanification::OuvertureSession && p.debut.is_none() {
        return refus("debut est exigé (AAAA-MM-JJTHH:MM, heure locale)");
    }
    if let (Some(d), Some(f)) = (p.debut, p.fin) {
        if f <= d {
            return refus("fin doit être postérieure à debut");
        }
    }
    if p.tous_les < 1 {
        return refus("tous_les doit valoir au moins 1");
    }
    if (1..=4).contains(&p.repeter_toutes_min) {
        return refus("repeter_toutes_min doit valoir 0 (aucune répétition) ou au moins 5");
    }
    if p.repeter_toutes_min == 0 && p.repeter_pendant_min > 0 {
        return refus("repeter_pendant_min exige repeter_toutes_min");
    }
    for j in &p.jours_du_mois {
        if let JourDuMois::Numero(n) = j {
            if !(1..=31).contains(n) {
                return refus(&format!("jours_du_mois : {n} hors de 1 à 31"));
            }
        }
    }
    match p.type_ {
        TypePlanification::Hebdomadaire if p.jours.is_empty() => refus("hebdomadaire exige jours"),
        TypePlanification::Mensuel => {
            if p.jours_du_mois.is_empty() && p.semaine_du_mois.is_none() {
                return refus("mensuel exige jours_du_mois ou semaine_du_mois");
            }
            if !p.jours_du_mois.is_empty() && p.semaine_du_mois.is_some() {
                return refus("jours_du_mois et semaine_du_mois sont exclusifs");
            }
            if p.semaine_du_mois.is_some() && p.jours.is_empty() {
                return refus("semaine_du_mois exige jours");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    fn base() -> String {
        "nom = \"t\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"miroir\"\n".to_string()
    }

    fn lire(suite: &str) -> Result<Profil> {
        Profil::depuis_texte(&format!("{}{}", base(), suite))
    }

    fn refus(suite: &str, morceau: &str) {
        let p = lire(suite).unwrap_or_else(|e| panic!("lecture de {suite:?} : {e}"));
        let e = p.verifier_coherence().expect_err(suite).to_string();
        assert!(
            e.contains(morceau),
            "{suite:?} : « {e} » sans « {morceau} »"
        );
    }

    fn accepte(suite: &str) -> Profil {
        let p = lire(suite).unwrap_or_else(|e| panic!("lecture de {suite:?} : {e}"));
        p.verifier_coherence()
            .unwrap_or_else(|e| panic!("{suite:?} refusé : {e}"));
        p
    }

    const COMPLET: &str = r#"id = "9f1c2b7e-4a3d-4e8b-9c51-0d2f6a7b8c90"
nom = "Photos"
gauche = "C:\\g"
droite = "D:\\d"
mode = "miroir"

[planification]
actif = false
type = "mensuel"
debut = "2026-12-14T21:30"
fin = "2027-12-14T21:30"
jours_du_mois = [1, 15, "dernier"]
mois = ["jan", "juin"]
repeter_toutes_min = 30
repeter_pendant_min = 120
compte = "sans_mot_de_passe"
reveiller = true
rattrapage = false
secteur_seulement = true
duree_max_min = 45

[[declencheurs]]
type = "periodique"
toutes_les_min = 60
fenetre = "22:00-06:00"
jours = ["lun", "ven"]
inactivite_min = 5
au_demarrage = true
interactif = true

[[declencheurs]]
type = "fichiers"
cotes = "les_deux"
calme_s = 30
actif = false

[[declencheurs]]
type = "peripherique"
etiquette = "SAUV*"
numero_serie = "1A2B-3C4D"
delai_s = 5

[[declencheurs]]
type = "raccourci"
touches = "Ctrl+Alt+S"

[[declencheurs]]
type = "programme"
evenement = "demarrage"
nom = "outlook.exe"
delai_s = 5

[notifications]
quand = "avertissement"
pas_en_simulation = false
pas_manuel = true
signaler_manquees = true

[notifications.toast]
quand = "echec"

[[notifications.webhook]]
url = "https://ntfy.example.org/s?titre=%PROFILENAME%"
methode = "post"
message = '{"code":%CODE%}'
type_contenu = "application/json"
delai_s = 10
essais = 2
pause_s = 5

[[notifications.webhook]]
url_coffre = "discord"
jeton_coffre = "jeton"
delai_s = 3
essais = 1
pause_s = 5

[notifications.email]
compte = "principal"
a = ["moi@example.org"]
objet = "x"
format = "texte"
joindre = "html"
taille_max_jointe_mo = 3

[journal]
html = false
texte = true
garder_nombre = 10
garder_jours = 7
dossier = "D:\\journaux"
"#;

    #[test]
    fn profil_complet_lu_et_reecrit_a_l_identique() {
        let p = Profil::depuis_texte(COMPLET).unwrap();
        p.verifier_coherence().unwrap();
        assert_eq!(
            p.id.as_deref(),
            Some("9f1c2b7e-4a3d-4e8b-9c51-0d2f6a7b8c90")
        );
        let pl = p.planification.as_ref().unwrap();
        assert_eq!(pl.type_, TypePlanification::Mensuel);
        assert_eq!(
            pl.jours_du_mois,
            vec![
                JourDuMois::Numero(1),
                JourDuMois::Numero(15),
                JourDuMois::Dernier
            ]
        );
        assert_eq!(p.declencheurs.len(), 5);
        assert!(p.declencheurs[0].interactif && !p.declencheurs[1].actif);
        assert_eq!(p.notifications.webhook.len(), 2);
        assert!(p.notifications.a_des_canaux());
        assert!(p.journal.texte && !p.journal.html);
        // Aller-retour : même profil, et le texte réécrit se relit identique.
        let texte = toml::to_string_pretty(&p).unwrap();
        let relu = Profil::depuis_texte(&texte).unwrap();
        assert_eq!(relu, p);
        assert!(texte.starts_with("id = "), "{texte}");
        // Aucun champ inconnu signalé pour un profil v0.5 complet.
        let brut: serde_json::Value = toml::from_str(COMPLET).unwrap();
        assert!(crate::profil::champs_inconnus(&brut).is_empty());
    }

    #[test]
    fn profil_v04_sans_section_v05_reecrit_sans_nouvelle_cle() {
        let p = Profil::nouveau("t", "g", "d", Mode::Miroir);
        let texte = toml::to_string_pretty(&p).unwrap();
        let ecrit = |cle: &str| {
            texte.lines().any(|l| {
                l.starts_with(&format!("{cle} ="))
                    || l.starts_with(&format!("[{cle}"))
                    || l.starts_with(&format!("[[{cle}"))
            })
        };
        for cle in [
            "id",
            "planification",
            "declencheurs",
            "notifications",
            "journal",
        ] {
            assert!(!ecrit(cle), "{cle} écrit : {texte}");
        }
        // Sections présentes mais à leur défaut : non réécrites non plus.
        let p = accepte("[notifications]\nquand = \"toujours\"\n[journal]\nhtml = true\n");
        let texte = toml::to_string_pretty(&p).unwrap();
        assert!(!texte.contains("[notifications") && !texte.contains("[journal"));
    }

    #[test]
    fn champs_inconnus_dans_les_sections_v05() {
        let brut: serde_json::Value =
            toml::from_str(&format!("{}[journal]\nhtlm = true\n", base())).unwrap();
        assert_eq!(crate::profil::champs_inconnus(&brut), vec!["journal.htlm"]);
        let brut: serde_json::Value = toml::from_str(&format!(
            "{}[planification]\ndebut = \"2026-01-01T00:00\"\njour = [\"lun\"]\n",
            base()
        ))
        .unwrap();
        assert_eq!(
            crate::profil::champs_inconnus(&brut),
            vec!["planification.jour"]
        );
    }

    #[test]
    fn table_de_coherence_v05() {
        let pl = "[planification]\ndebut = \"2026-12-14T21:30\"\n";
        accepte(pl);
        accepte("[planification]\ntype = \"ouverture_session\"\n");
        refus("[planification]\ntype = \"quotidien\"\n", "debut est exigé");
        refus(&format!("{pl}type = \"hebdomadaire\"\n"), "exige jours");
        refus(
            &format!("{pl}type = \"mensuel\"\n"),
            "jours_du_mois ou semaine_du_mois",
        );
        refus(
            &format!("{pl}type = \"mensuel\"\nsemaine_du_mois = \"derniere\"\n"),
            "semaine_du_mois exige jours",
        );
        accepte(&format!(
            "{pl}type = \"mensuel\"\nsemaine_du_mois = \"derniere\"\njours = [\"ven\"]\n"
        ));
        refus(
            &format!("{pl}type = \"mensuel\"\njours_du_mois = [32]\n"),
            "hors de 1 à 31",
        );
        refus(
            &format!("{pl}type = \"mensuel\"\njours_du_mois = [0]\n"),
            "hors de 1 à 31",
        );
        refus(&format!("{pl}repeter_toutes_min = 4\n"), "au moins 5");
        accepte(&format!("{pl}repeter_toutes_min = 5\n"));
        refus(&format!("{pl}tous_les = 0\n"), "tous_les");
        refus(&format!("{pl}fin = \"2026-12-01T00:00\"\n"), "fin doit");
        let d = "[[declencheurs]]\n";
        refus(
            &format!("{d}type = \"periodique\"\ntoutes_les_min = 0\n"),
            "au moins 1",
        );
        refus(
            &format!("{d}type = \"periodique\"\nfenetre = \"8h-20h\"\n"),
            "fenêtre horaire illisible",
        );
        accepte(&format!(
            "{d}type = \"periodique\"\nfenetre = \"22:00-06:00\"\n"
        ));
        refus(&format!("{d}type = \"fichiers\"\ncalme_s = 1\n"), "calme_s");
        refus(
            &format!("{d}type = \"peripherique\"\n"),
            "au moins un filtre",
        );
        refus(
            &format!("{d}type = \"raccourci\"\ntouches = \"S\"\n"),
            "modificateur",
        );
        refus(
            &format!("{d}type = \"raccourci\"\ntouches = \"Ctrl+\"\n"),
            "illisible",
        );
        refus(
            &format!("{d}type = \"raccourci\"\ntouches = \"Ctrl+Alt+S\"\n{d}type = \"raccourci\"\ntouches = \"alt+ctrl+s\"\n"),
            "utilisé deux fois",
        );
        refus(
            &format!("{d}type = \"programme\"\nnom = \"\"\n"),
            "nom manquant",
        );
        let w = "[[notifications.webhook]]\n";
        refus(w, "url ou url_coffre");
        refus(
            &format!("{w}url = \"https://a/b\"\nurl_coffre = \"x\"\n"),
            "exclusifs",
        );
        refus(&format!("{w}url = \"ftp://a/b\"\n"), "http:// ou https://");
        refus(
            &format!("{w}url = \"https://moi:secret@a/b\"\n"),
            "identifiants",
        );
        refus(
            &format!("{w}url = \"https://a/b\"\nessais = 0\n"),
            "entre 1 et 5",
        );
        refus(
            &format!("{w}url = \"https://a/b\"\nessais = 6\n"),
            "entre 1 et 5",
        );
        accepte(&format!(
            "{w}url = \"http://127.0.0.1:52080/a?p=%PROFILENAME%\"\n"
        ));
        accepte(&format!("{w}url_coffre = \"x\"\n"));
        refus(
            "[notifications.email]\ncompte = \"p\"\n",
            "aucun destinataire",
        );
        refus(
            "[notifications.email]\na = [\"x@y\"]\n",
            "compte doit nommer",
        );
        refus("[journal]\ndossier = \"a|b\"\n", "caractères interdits");
        accepte("[journal]\ndossier = \"C:\\\\journaux\"\n");
        refus("id = \"a b\"\n", "id doit");
    }

    #[test]
    fn fichiers_refuses_sur_distant_et_archive() {
        let p = Profil::depuis_texte(
            "nom = \"t\"\ngauche = \"g\"\ndroite = \"sftp://h/x\"\nmode = \"sauvegarde\"\n\
             [[declencheurs]]\ntype = \"fichiers\"\ncotes = \"droite\"\n",
        )
        .unwrap();
        let e = p.verifier_v05().unwrap_err().to_string();
        assert!(e.contains("emplacement distant"), "{e}");
        let p = Profil::depuis_texte(
            "nom = \"t\"\ngauche = \"g\"\ndroite = \"d\"\nmode = \"sauvegarde\"\n\
             [compression]\nmode = \"par_fichier\"\n\
             [[declencheurs]]\ntype = \"fichiers\"\ncotes = \"les_deux\"\n",
        )
        .unwrap();
        let e = p.verifier_v05().unwrap_err().to_string();
        assert!(e.contains("archive ZIP"), "{e}");
    }

    #[test]
    fn jour_ou_type_inconnu_refuse_a_la_lecture() {
        assert!(
            lire("[planification]\ndebut = \"2026-01-01T00:00\"\njours = [\"lundi\"]\n").is_err()
        );
        assert!(lire("[[declencheurs]]\ntype = \"minuteur\"\n").is_err());
        assert!(lire("[planification]\ndebut = \"demain\"\n").is_err());
    }

    #[test]
    fn avertissement_toast_hors_session() {
        let p = accepte(
            "[planification]\ndebut = \"2026-12-14T21:30\"\ncompte = \"sans_mot_de_passe\"\n\
             [notifications.toast]\n",
        );
        assert_eq!(p.avertissements_v05().len(), 1);
        let p = accepte("[planification]\ndebut = \"2026-12-14T21:30\"\n[notifications.toast]\n");
        assert!(p.avertissements_v05().is_empty());
    }

    #[test]
    fn fenetres_horaires() {
        let f = FenetreHoraire::analyser("08:00-20:00").unwrap();
        let h = |s| NaiveTime::parse_from_str(s, "%H:%M").unwrap();
        assert!(f.contient(h("08:00")) && f.contient(h("19:59")) && !f.contient(h("20:00")));
        let n = FenetreHoraire::analyser(" 22:00 - 06:00 ").unwrap();
        assert!(n.contient(h("23:00")) && n.contient(h("05:59")) && !n.contient(h("12:00")));
        assert!(FenetreHoraire::analyser("08:00-08:00").is_err());
        assert!(FenetreHoraire::analyser("25:00-08:00").is_err());
    }

    #[test]
    fn raccourcis() {
        let r = Raccourci::analyser("ctrl+alt+s").unwrap();
        assert_eq!(r.normalise(), "Ctrl+Alt+S");
        assert_eq!(
            Raccourci::analyser("Win+F12").unwrap().normalise(),
            "Win+F12"
        );
        assert_eq!(
            Raccourci::analyser("Shift+Ctrl+9").unwrap().normalise(),
            "Ctrl+Maj+9"
        );
        for mauvais in [
            "S",
            "Ctrl+F25",
            "Ctrl+F0",
            "Ctrl+F01",
            "Ctrl+Ctrl+A",
            "Ctrl+A+B",
            "Ctrl+",
            "Ctrl+Hyper",
        ] {
            assert!(Raccourci::analyser(mauvais).is_err(), "{mauvais}");
        }
    }

    #[test]
    fn inserer_id_preserve_le_texte() {
        let texte = "# Profil des photos\n# deuxième commentaire\nnom = \"t\" # fin\n\
                     gauche = \"g\"\ndroite = \"d\"\nmode = \"miroir\"\n\n[garde]\n# rien\n";
        let (nouveau, id) = inserer_id(texte).unwrap();
        assert!(id_valide(&id) && id.len() == 36);
        assert_eq!(nouveau, format!("id = \"{id}\"\n{texte}"));
        let avant = Profil::depuis_texte(texte).unwrap();
        let apres = Profil::depuis_texte(&nouveau).unwrap();
        assert_eq!(apres.id.as_deref(), Some(id.as_str()));
        assert_eq!(Profil { id: None, ..apres }, avant);
        // Déjà un id : refus.
        assert!(inserer_id(&nouveau)
            .unwrap_err()
            .to_string()
            .contains("déjà"));
        // TOML invalide : refus.
        assert!(inserer_id("= x").is_err());
    }

    #[test]
    fn inserer_id_bom_et_crlf() {
        let texte =
            "\u{feff}nom = \"t\"\r\ngauche = \"g\"\r\ndroite = \"d\"\r\nmode = \"miroir\"\r\n";
        let (nouveau, id) = inserer_id(texte).unwrap();
        assert_eq!(nouveau, format!("\u{feff}id = \"{id}\"\r\n{}", &texte[3..]));
        // Deux tirages différents.
        assert_ne!(nouvel_id().unwrap(), nouvel_id().unwrap());
    }
}
