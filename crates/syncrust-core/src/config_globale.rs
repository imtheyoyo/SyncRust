//! Configuration globale facultative `data\syncrust.toml` (v0.5,
//! `docs/PLAN_v0.5.md` §3.2) : veille, Planificateur de tâches, notifications
//! (identifiant des toasts) et comptes SMTP.
//!
//! Le fichier est lu par la CLI, la veille et le serveur MCP
//! (`<racine>\data\syncrust.toml`) ; le cœur le reçoit déjà chargé
//! ([`crate::OptionsLancement::config`]). Absent : valeurs par défaut. Les clés
//! inconnues sont ignorées (un fichier d'une version plus récente reste lisible).
//!
//! Aucun secret dans ce fichier : `identifiant` est le NOM d'une entrée du
//! coffre (utilisateur et mot de passe SMTP).

use crate::erreur::{Erreur, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Nom du fichier dans le dossier des données.
pub const NOM_FICHIER: &str = "syncrust.toml";

/// Version du format de ce fichier.
pub const VERSION: u32 = 1;

/// Identifiant des toasts par défaut (P1).
pub const AUMID_DEFAUT: &str = "SyncRust.Portable";

fn version() -> u32 {
    VERSION
}
fn vrai() -> bool {
    true
}

/// Contenu de `data\syncrust.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigGlobale {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default)]
    pub veille: ConfigVeille,
    #[serde(default)]
    pub planificateur: ConfigPlanificateur,
    #[serde(default)]
    pub notifications: ConfigNotifications,
    /// Comptes SMTP `[smtp.<nom>]`, cités par `notifications.email.compte`.
    #[serde(default)]
    pub smtp: BTreeMap<String, CompteSmtp>,
}

impl Default for ConfigGlobale {
    fn default() -> Self {
        ConfigGlobale {
            version: VERSION,
            veille: ConfigVeille::default(),
            planificateur: ConfigPlanificateur::default(),
            notifications: ConfigNotifications::default(),
            smtp: BTreeMap::new(),
        }
    }
}

/// `[veille]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigVeille {
    /// Motifs de profils surveillés, relatifs au dossier de l'exécutable
    /// (serveur MCP : à la racine).
    #[serde(default = "profils_defaut")]
    pub profils: Vec<String>,
    /// Vrai : une exécution à la fois, dans l'ordre ; faux : profils
    /// différents en parallèle.
    #[serde(default = "vrai")]
    pub file_attente: bool,
    /// Rotation des journaux de la veille.
    #[serde(default = "trente")]
    pub journal_garder_nombre: u32,
}

fn profils_defaut() -> Vec<String> {
    vec![r"profils\*.toml".to_string()]
}
fn trente() -> u32 {
    30
}

impl Default for ConfigVeille {
    fn default() -> Self {
        ConfigVeille {
            profils: profils_defaut(),
            file_attente: true,
            journal_garder_nombre: 30,
        }
    }
}

/// `[planificateur]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigPlanificateur {
    /// Dossier de la bibliothèque des tâches (`\SyncRust` ; `\` : racine, avec
    /// le préfixe `SyncRust - `, P3).
    #[serde(default = "dossier_defaut")]
    pub dossier: String,
}

fn dossier_defaut() -> String {
    r"\SyncRust".to_string()
}

impl Default for ConfigPlanificateur {
    fn default() -> Self {
        ConfigPlanificateur {
            dossier: dossier_defaut(),
        }
    }
}

/// `[notifications]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigNotifications {
    /// Identifiant des toasts (AUMID), inscrit sous HKCU par la commande
    /// explicite `syncrust notifications enregistrer` (P1).
    #[serde(default = "aumid_defaut")]
    pub aumid: String,
}

fn aumid_defaut() -> String {
    AUMID_DEFAUT.to_string()
}

impl Default for ConfigNotifications {
    fn default() -> Self {
        ConfigNotifications {
            aumid: aumid_defaut(),
        }
    }
}

/// Sécurité de la connexion SMTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecuriteSmtp {
    /// STARTTLS exigé : jamais de repli en clair.
    #[default]
    Starttls,
    /// TLS implicite (port 465).
    Tls,
    /// En clair : relais local SANS authentification seulement (P10).
    Aucune,
}

fn port_smtp() -> u16 {
    587
}
fn delai_smtp() -> u32 {
    30
}

/// `[smtp.<nom>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompteSmtp {
    pub serveur: String,
    #[serde(default = "port_smtp")]
    pub port: u16,
    #[serde(default)]
    pub securite: SecuriteSmtp,
    /// NOM d'une entrée du coffre (utilisateur + mot de passe) ; vide : pas
    /// d'authentification.
    #[serde(default)]
    pub identifiant: String,
    /// `Nom <adresse>`.
    #[serde(default)]
    pub expediteur: String,
    /// AC supplémentaire au format PEM (chemin relatif au dossier de base).
    #[serde(default)]
    pub certificat_ac: String,
    /// Vide : nom de la machine.
    #[serde(default)]
    pub nom_ehlo: String,
    #[serde(default = "delai_smtp")]
    pub delai_s: u32,
}

impl ConfigGlobale {
    /// Chemin du fichier dans `dossier_donnees`.
    pub fn chemin(dossier_donnees: &Path) -> PathBuf {
        dossier_donnees.join(NOM_FICHIER)
    }

    /// Lit `<dossier_donnees>\syncrust.toml` ; absent : valeurs par défaut.
    /// Ne vérifie pas le contenu (voir [`ConfigGlobale::verifier`]).
    pub fn charger(dossier_donnees: &Path) -> Result<ConfigGlobale> {
        let chemin = Self::chemin(dossier_donnees);
        match std::fs::read_to_string(&chemin) {
            Ok(texte) => Self::depuis_texte(&texte).map_err(|e| match e {
                Erreur::Toml(t) => Erreur::Profil(format!(
                    "configuration globale {} illisible : {t}",
                    chemin.display()
                )),
                autre => autre,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ConfigGlobale::default()),
            Err(e) => Err(Erreur::io(&chemin, e)),
        }
    }

    /// Pour EXÉCUTER un profil : comme [`ConfigGlobale::charger`], mais un
    /// fichier illisible donne les valeurs par défaut et un avertissement (une
    /// faute de frappe ne doit pas arrêter les sauvegardes).
    ///
    /// Le fichier est ignoré en ENTIER, jamais lu à moitié : aucun réglage de
    /// sécurité n'est assoupli (sans compte SMTP lisible, aucun e-mail ne
    /// part). L'avertissement ne cite pas le chemin absolu.
    pub fn charger_ou_defaut(dossier_donnees: &Path) -> (ConfigGlobale, Option<String>) {
        let raison = match std::fs::read_to_string(Self::chemin(dossier_donnees)) {
            Ok(texte) => match Self::depuis_texte(&texte) {
                Ok(c) => return (c, None),
                Err(Erreur::Toml(t)) => t.message().to_string(),
                Err(autre) => autre.to_string(),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (ConfigGlobale::default(), None)
            }
            Err(e) => e.to_string(),
        };
        (
            ConfigGlobale::default(),
            Some(format!(
                "data\\{NOM_FICHIER} illisible, ignoré en entier : valeurs par défaut, aucun \
                 compte SMTP ({raison})"
            )),
        )
    }

    /// Lit la configuration depuis un texte TOML (BOM toléré).
    pub fn depuis_texte(texte: &str) -> Result<ConfigGlobale> {
        let texte = texte.strip_prefix('\u{feff}').unwrap_or(texte);
        let c: ConfigGlobale = toml::from_str(texte)?;
        if c.version > VERSION {
            return Err(Erreur::Profil(format!(
                "configuration globale de version {} : cette version de SyncRust lit la \
                 version {VERSION}",
                c.version
            )));
        }
        Ok(c)
    }

    /// Chemin d'un fichier cité par la configuration (`certificat_ac`) :
    /// absolu tel quel, sinon relatif à `base` (dossier de l'exécutable ;
    /// serveur MCP : racine de test).
    pub fn resoudre(base: &Path, chemin: &str) -> PathBuf {
        let p = Path::new(chemin);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base.join(p)
        }
    }

    /// Compte SMTP `nom`, ou erreur claire.
    pub fn compte_smtp(&self, nom: &str) -> Result<&CompteSmtp> {
        self.smtp.get(nom).ok_or_else(|| {
            if self.smtp.is_empty() {
                Erreur::Profil(format!(
                    "notifications.email cite le compte « {nom} », mais data\\syncrust.toml ne \
                     définit aucun compte [smtp.<nom>]"
                ))
            } else {
                Erreur::Profil(format!(
                    "notifications.email cite le compte « {nom} », absent de data\\syncrust.toml \
                     (comptes : {})",
                    self.smtp.keys().cloned().collect::<Vec<_>>().join(", ")
                ))
            }
        })
    }

    /// Règles de la configuration globale (`PLAN_v0.5.md` §3.3). `base` sert à
    /// résoudre `certificat_ac` (lu pour vérifier qu'il contient un
    /// certificat PEM).
    pub fn verifier(&self, base: &Path) -> Result<()> {
        let refus = |m: String| Err(Erreur::Profil(m));
        let a = &self.notifications.aumid;
        if a.is_empty()
            || a.len() > 128
            || !a
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        {
            return refus(format!(
                "notifications.aumid invalide : « {a} » (1 à 128 caractères parmi lettres, \
                 chiffres, . - _)"
            ));
        }
        let d = &self.planificateur.dossier;
        if !d.starts_with('\\') || d.contains('/') || d.contains("\\\\") {
            return refus(format!(
                "planificateur.dossier invalide : « {d} » (attendu : \\Dossier ou \\)"
            ));
        }
        for (nom, c) in &self.smtp {
            if c.serveur.trim().is_empty() {
                return refus(format!("smtp.{nom} : serveur manquant"));
            }
            if c.port == 0 {
                return refus(format!("smtp.{nom} : port 0 invalide"));
            }
            if c.securite == SecuriteSmtp::Aucune && !c.identifiant.trim().is_empty() {
                return refus(format!(
                    "smtp.{nom} : securite = \"aucune\" avec un identifiant refusé (le mot de \
                     passe partirait en clair) ; utiliser starttls ou tls"
                ));
            }
            if !c.certificat_ac.trim().is_empty() {
                let chemin = Self::resoudre(base, &c.certificat_ac);
                let lisible = std::fs::read_to_string(&chemin)
                    .map(|t| t.contains("-----BEGIN CERTIFICATE-----"))
                    .unwrap_or(false);
                if !lisible {
                    return refus(format!(
                        "smtp.{nom} : certificat_ac illisible ou sans certificat PEM : {}",
                        c.certificat_ac
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXEMPLE: &str = r#"version = 1

[veille]
profils = ['profils\*.toml', 'autres\x.toml']
file_attente = false
journal_garder_nombre = 10

[planificateur]
dossier = '\SyncRust'

[notifications]
aumid = "SyncRust.Portable"

[smtp.principal]
serveur = "smtp.example.org"
port = 587
securite = "starttls"
identifiant = "smtp-principal"
expediteur = "SyncRust <moi@example.org>"
nom_ehlo = ""
delai_s = 30
"#;

    #[test]
    fn absent_donne_les_defauts() {
        let d = tempfile::tempdir().unwrap();
        let c = ConfigGlobale::charger(d.path()).unwrap();
        assert_eq!(c, ConfigGlobale::default());
        assert!(c.veille.file_attente && c.veille.journal_garder_nombre == 30);
        assert_eq!(c.planificateur.dossier, r"\SyncRust");
        assert_eq!(c.notifications.aumid, "SyncRust.Portable");
        c.verifier(d.path()).unwrap();
    }

    #[test]
    fn lecture_complete() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            ConfigGlobale::chemin(d.path()),
            format!("\u{feff}{EXEMPLE}"),
        )
        .unwrap();
        let c = ConfigGlobale::charger(d.path()).unwrap();
        assert_eq!(c.veille.profils.len(), 2);
        assert!(!c.veille.file_attente);
        let s = c.compte_smtp("principal").unwrap();
        assert_eq!((s.port, s.securite), (587, SecuriteSmtp::Starttls));
        c.verifier(d.path()).unwrap();
        assert!(c
            .compte_smtp("autre")
            .unwrap_err()
            .to_string()
            .contains("principal"));
        assert!(ConfigGlobale::default()
            .compte_smtp("x")
            .unwrap_err()
            .to_string()
            .contains("aucun compte"));
    }

    #[test]
    fn illisible_ou_version_future() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(ConfigGlobale::chemin(d.path()), "version = [").unwrap();
        assert!(ConfigGlobale::charger(d.path())
            .unwrap_err()
            .to_string()
            .contains("configuration globale"));
        assert!(ConfigGlobale::depuis_texte("version = 2").is_err());
        // Pour une exécution : défauts et avertissement, fichier ignoré en entier.
        let faute = format!("{EXEMPLE}port = \n");
        for texte in ["version = [", "version = 2", faute.as_str()] {
            std::fs::write(ConfigGlobale::chemin(d.path()), texte).unwrap();
            let (c, a) = ConfigGlobale::charger_ou_defaut(d.path());
            assert_eq!(c, ConfigGlobale::default());
            let a = a.unwrap();
            assert!(a.contains("syncrust.toml illisible"), "{a}");
            assert!(!a.contains(&*d.path().to_string_lossy()), "{a}");
        }
        std::fs::write(ConfigGlobale::chemin(d.path()), EXEMPLE).unwrap();
        let (c, a) = ConfigGlobale::charger_ou_defaut(d.path());
        assert!(a.is_none() && c.smtp.len() == 1);
    }

    #[test]
    fn table_de_verification() {
        let d = tempfile::tempdir().unwrap();
        let cas = |suite: &str| {
            ConfigGlobale::depuis_texte(suite)
                .unwrap()
                .verifier(d.path())
                .map_err(|e| e.to_string())
        };
        let smtp = "[smtp.a]\nserveur = \"s\"\n";
        assert!(cas(smtp).is_ok());
        assert!(cas(&format!("{smtp}securite = \"aucune\"\n")).is_ok());
        assert!(cas(&format!(
            "{smtp}securite = \"aucune\"\nidentifiant = \"x\"\n"
        ))
        .unwrap_err()
        .contains("en clair"));
        assert!(cas(&format!("{smtp}port = 0\n"))
            .unwrap_err()
            .contains("port 0"));
        assert!(cas("[smtp.a]\nserveur = \"\"\n")
            .unwrap_err()
            .contains("serveur manquant"));
        assert!(cas(&format!("{smtp}certificat_ac = 'absent.pem'\n"))
            .unwrap_err()
            .contains("certificat_ac"));
        std::fs::write(d.path().join("ac.pem"), "-----BEGIN CERTIFICATE-----\nx\n").unwrap();
        assert!(cas(&format!("{smtp}certificat_ac = 'ac.pem'\n")).is_ok());
        assert!(cas("[notifications]\naumid = \"a b\"\n")
            .unwrap_err()
            .contains("aumid"));
        assert!(cas("[planificateur]\ndossier = 'SyncRust'\n")
            .unwrap_err()
            .contains("planificateur.dossier"));
        assert!(cas("[planificateur]\ndossier = '\\'\n").is_ok());
        // Clé inconnue : ignorée.
        assert!(cas("[veille]\ninconnue = 1\n").is_ok());
    }
}
