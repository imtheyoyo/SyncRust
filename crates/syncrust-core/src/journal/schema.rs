//! Schéma JSON Lines du journal, version 1 (`docs/PLAN_v0.5.md` §4.1), figé
//! par le lot 0 : toute évolution incompatible passe à `v = 2`.
//!
//! Une ligne = un objet JSON (UTF-8, `\n`) qui porte `v` et `type` :
//!
//! ```json
//! {"v":1,"type":"debut","t":"2026-12-14T21:30:00.120+01:00","profil":"Photos","id":null,"mode":"miroir","simulation":false,"declencheur":{"type":"planificateur"},"version":"0.5.0"}
//! {"v":1,"type":"ligne","t":"…","niveau":"avertissement","msg":"…"}
//! {"v":1,"type":"fin","t":"…","resultat":"avertissements","code":1,"duree_ms":8123,"rapport":{…}}
//! {"v":1,"type":"notification","t":"…","canal":"email","reussi":true,"msg":"envoyé à 1 destinataire"}
//! ```
//!
//! Les dates sont en RFC 3339 locales, avec décalage et millisecondes. Un
//! lecteur ignore les champs et les types qu'il ne connaît pas ; un fichier
//! sans `fin` est « incomplet ».

use crate::session::Declenchement;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

/// Version du schéma, écrite sur chaque ligne.
pub const VERSION_SCHEMA: u32 = 1;

/// Horodatage RFC 3339 local avec millisecondes et décalage.
pub fn horodater(t: &DateTime<Local>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// Un événement du journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Evenement {
    /// Première ligne : en-tête de l'exécution.
    Debut(Entete),
    /// Ligne de journal (les quatre niveaux de [`super::Journal`]).
    Ligne(Ligne),
    /// Fin de l'exécution, avec le rapport.
    Fin(Fin),
    /// Résultat d'un canal de notification (après `fin`).
    Notification(EvenementNotification),
}

impl Evenement {
    /// Horodatage de l'événement.
    pub fn t(&self) -> &str {
        match self {
            Evenement::Debut(e) => &e.t,
            Evenement::Ligne(l) => &l.t,
            Evenement::Fin(f) => &f.t,
            Evenement::Notification(n) => &n.t,
        }
    }
}

/// Ligne JSONL : `v` + l'événement à plat.
#[derive(Serialize)]
pub(crate) struct LigneJsonl<'a> {
    pub v: u32,
    #[serde(flatten)]
    pub e: &'a Evenement,
}

/// En-tête (`type = "debut"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entete {
    #[serde(default)]
    pub t: String,
    pub profil: String,
    /// Identifiant du profil (v0.5), s'il en a un.
    #[serde(default)]
    pub id: Option<String>,
    /// Nom du mode (`sauvegarde`, `miroir`, `synchro`).
    pub mode: String,
    pub simulation: bool,
    #[serde(default)]
    pub declencheur: Declenchement,
    /// Version de SyncRust.
    pub version: String,
}

impl Entete {
    /// En-tête sans horodatage (posé à l'ouverture du journal), version courante.
    pub fn nouveau(
        profil: &str,
        id: Option<&str>,
        mode: &str,
        simulation: bool,
        declencheur: Declenchement,
    ) -> Entete {
        Entete {
            t: String::new(),
            profil: profil.to_string(),
            id: id.map(str::to_string),
            mode: mode.to_string(),
            simulation,
            declencheur,
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Niveau d'une ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Niveau {
    Info,
    Avertissement,
    Erreur,
    Detail,
}

impl Niveau {
    /// Préfixe du format texte v0.4.
    pub fn prefixe_texte(self) -> &'static str {
        match self {
            Niveau::Info => "",
            Niveau::Avertissement => "AVERTISSEMENT : ",
            Niveau::Erreur => "ERREUR : ",
            Niveau::Detail => "  ",
        }
    }
}

/// Ligne (`type = "ligne"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ligne {
    pub t: String,
    pub niveau: Niveau,
    pub msg: String,
}

/// Résultat d'une exécution, selon le code de retour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resultat {
    /// Code 0.
    Reussite,
    /// Code 1.
    Avertissements,
    /// Code 2.
    Echec,
    /// Code 3.
    Abandon,
}

impl Resultat {
    /// Résultat d'un code de retour (au-delà de 3 : échec).
    pub fn depuis_code(code: i32) -> Resultat {
        match code {
            0 => Resultat::Reussite,
            1 => Resultat::Avertissements,
            3 => Resultat::Abandon,
            _ => Resultat::Echec,
        }
    }

    /// Libellé lisible (`%RUNRESULT%` des gabarits v0.5).
    pub fn libelle(self) -> &'static str {
        match self {
            Resultat::Reussite => "Réussite",
            Resultat::Avertissements => "Avertissements",
            Resultat::Echec => "Échec",
            Resultat::Abandon => "Abandon",
        }
    }
}

/// Fin (`type = "fin"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fin {
    #[serde(default)]
    pub t: String,
    pub resultat: Resultat,
    pub code: i32,
    pub duree_ms: u64,
    /// Rapport sérialisé ; `null` si l'exécution a échoué avant d'en produire un.
    #[serde(default)]
    pub rapport: serde_json::Value,
}

impl Fin {
    /// Fin sans horodatage (posé par [`super::Journal::terminer`]).
    pub fn nouveau(code: i32, duree_ms: u64, rapport: serde_json::Value) -> Fin {
        Fin {
            t: String::new(),
            resultat: Resultat::depuis_code(code),
            code,
            duree_ms,
            rapport,
        }
    }
}

/// Résultat d'un canal de notification (`type = "notification"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvenementNotification {
    pub t: String,
    pub canal: String,
    pub reussi: bool,
    pub msg: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chaque_ligne_porte_v_et_type() {
        let e = Evenement::Ligne(Ligne {
            t: "2026-12-14T21:30:00.120+01:00".into(),
            niveau: Niveau::Avertissement,
            msg: "x \"y\"".into(),
        });
        let s = serde_json::to_string(&LigneJsonl { v: 1, e: &e }).unwrap();
        assert_eq!(
            s,
            r#"{"v":1,"type":"ligne","t":"2026-12-14T21:30:00.120+01:00","niveau":"avertissement","msg":"x \"y\""}"#
        );
        // Relecture : `v` et les champs inconnus sont ignorés.
        let relu: Evenement =
            serde_json::from_str(&s.replace("\"msg\"", "\"autre\":1,\"msg\"")).unwrap();
        assert_eq!(relu, e);
    }

    #[test]
    fn entete_et_fin() {
        let mut en = Entete::nouveau(
            "P",
            Some("abc"),
            "miroir",
            false,
            Declenchement::Planificateur,
        );
        en.t = "t".into();
        let s = serde_json::to_string(&LigneJsonl {
            v: 1,
            e: &Evenement::Debut(en.clone()),
        })
        .unwrap();
        assert!(
            s.starts_with(r#"{"v":1,"type":"debut","t":"t","profil":"P","id":"abc""#),
            "{s}"
        );
        assert!(
            s.contains(r#""declencheur":{"type":"planificateur"}"#),
            "{s}"
        );
        assert!(s.contains(&format!(r#""version":"{}""#, env!("CARGO_PKG_VERSION"))));
        let f = Fin::nouveau(1, 8123, serde_json::json!({"copies":1}));
        assert_eq!(f.resultat, Resultat::Avertissements);
        let s = serde_json::to_string(&LigneJsonl {
            v: 1,
            e: &Evenement::Fin(f),
        })
        .unwrap();
        assert!(
            s.contains(r#""resultat":"avertissements","code":1,"duree_ms":8123"#),
            "{s}"
        );
        for (c, r) in [(0, "Réussite"), (2, "Échec"), (3, "Abandon"), (9, "Échec")] {
            assert_eq!(Resultat::depuis_code(c).libelle(), r);
        }
    }

    #[test]
    fn horodatage_rfc3339_millisecondes() {
        use chrono::TimeZone;
        let t = Local.with_ymd_and_hms(2026, 12, 14, 21, 30, 0).unwrap();
        let s = horodater(&t);
        assert!(s.starts_with("2026-12-14T21:30:00.000"), "{s}");
        assert!(DateTime::parse_from_rfc3339(&s).is_ok(), "{s}");
    }
}
