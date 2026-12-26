//! Options de lancement et session d'exécution.
//!
//! Une [`Session`] vit le temps d'une exécution : elle possède les instantanés
//! VSS et les connexions réseau, et les libère à sa destruction (`Drop` des
//! champs), même en cas d'erreur ou de panique. Les champs sont déclarés dans
//! l'ordre inverse de leur création : instantanés, emplacements distants
//! (v0.4), puis connexions réseau.

use crate::config_globale::ConfigGlobale;
use crate::distant::{FabriqueDistant, PrefixeDistant};
use crate::emplacement::Emplacement;
use crate::notification::Notificateur;
use crate::profil::Profil;
use crate::reseau::Connexion;
use crate::secrets::Coffre;
use crate::securite::Capacites;
use crate::vss::Instantanes;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

/// Prise du verrou d'exécution unique par le moteur (v0.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ModeVerrou {
    /// Le moteur prend le verrou du profil ([`crate::exclusion::VerrouProfil`])
    /// avant toute action ; occupé : abandon, code 3.
    #[default]
    Prendre,
    /// L'appelant tient DÉJÀ le verrou de ce profil, dans ce fil, et le garde
    /// jusqu'au retour du moteur (veille interne du serveur MCP). Écart au
    /// plan §9 (`DejaPris(VerrouProfil)`) : le verrou n'est pas transmis, ce
    /// qui garde `OptionsLancement` clonable et le verrou dans son fil.
    DejaPris,
}

/// Ce qui a déclenché une exécution (v0.5) : écrit dans l'en-tête du journal,
/// le rapport et l'historique ; sert au filtre `notifications.pas_manuel`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Declenchement {
    /// Lancement à la main (CLI dans une console).
    #[default]
    Manuel,
    /// Tâche du Planificateur de tâches de Windows (couche B).
    Planificateur,
    /// Déclencheur périodique de la veille.
    Periodique,
    /// Changements de fichiers (`cote` : `gauche` ou `droite`).
    Fichiers { cote: String },
    /// Insertion d'un volume (`lettre` : `E:`).
    Peripherique { lettre: String },
    /// Raccourci clavier (`touches` normalisées).
    Raccourci { touches: String },
    /// Démarrage ou arrêt d'un programme.
    Programme { nom: String, evenement: String },
    /// Ouverture de session (tâche planifiée).
    OuvertureSession,
    /// Serveur MCP (sans déclencheur simulé).
    Mcp,
}

impl Declenchement {
    /// Nom du type (`manuel`, `planificateur`…).
    pub fn nom(&self) -> &'static str {
        match self {
            Declenchement::Manuel => "manuel",
            Declenchement::Planificateur => "planificateur",
            Declenchement::Periodique => "periodique",
            Declenchement::Fichiers { .. } => "fichiers",
            Declenchement::Peripherique { .. } => "peripherique",
            Declenchement::Raccourci { .. } => "raccourci",
            Declenchement::Programme { .. } => "programme",
            Declenchement::OuvertureSession => "ouverture_session",
            Declenchement::Mcp => "mcp",
        }
    }

    /// Lancement interactif par une personne (`manuel` ou `mcp`).
    pub fn est_manuel(&self) -> bool {
        matches!(self, Declenchement::Manuel | Declenchement::Mcp)
    }

    /// Analyse l'argument `--declencheur` de la CLI : `type` ou `type=détail`
    /// (`fichiers=gauche`, `peripherique=E:`, `raccourci=Ctrl+Alt+S`,
    /// `programme=arret:outlook.exe`). Voir [`Declenchement::vers_argument`].
    pub fn depuis_argument(texte: &str) -> std::result::Result<Declenchement, String> {
        let (genre, detail) = match texte.split_once('=') {
            Some((g, d)) => (g.trim(), Some(d.trim())),
            None => (texte.trim(), None),
        };
        let exige = |d: Option<&str>| -> std::result::Result<String, String> {
            match d {
                Some(x) if !x.is_empty() => Ok(x.to_string()),
                _ => Err(format!(
                    "déclencheur « {genre} » : détail attendu ({genre}=…)"
                )),
            }
        };
        let sans_detail = |d: Declenchement| match detail {
            None => Ok(d),
            Some(_) => Err(format!("déclencheur « {genre} » : aucun détail attendu")),
        };
        match genre {
            "manuel" => sans_detail(Declenchement::Manuel),
            "planificateur" => sans_detail(Declenchement::Planificateur),
            "periodique" => sans_detail(Declenchement::Periodique),
            "ouverture_session" => sans_detail(Declenchement::OuvertureSession),
            "mcp" => sans_detail(Declenchement::Mcp),
            "fichiers" => {
                let cote = exige(detail)?;
                if cote != "gauche" && cote != "droite" {
                    return Err("déclencheur « fichiers » : gauche ou droite attendu".into());
                }
                Ok(Declenchement::Fichiers { cote })
            }
            "peripherique" => Ok(Declenchement::Peripherique {
                lettre: exige(detail)?,
            }),
            "raccourci" => Ok(Declenchement::Raccourci {
                touches: exige(detail)?,
            }),
            "programme" => {
                let d = exige(detail)?;
                let (evenement, nom) = d
                    .split_once(':')
                    .filter(|(e, n)| (*e == "demarrage" || *e == "arret") && !n.is_empty())
                    .ok_or(
                        "déclencheur « programme » : programme=demarrage:<nom> ou \
                            programme=arret:<nom> attendu",
                    )?;
                Ok(Declenchement::Programme {
                    nom: nom.to_string(),
                    evenement: evenement.to_string(),
                })
            }
            autre => Err(format!(
                "déclencheur inconnu : « {autre} » (manuel, planificateur, periodique, fichiers, \
                 peripherique, raccourci, programme, ouverture_session, mcp)"
            )),
        }
    }

    /// Argument `--declencheur` équivalent (inverse de
    /// [`Declenchement::depuis_argument`]).
    pub fn vers_argument(&self) -> String {
        match self {
            Declenchement::Fichiers { cote } => format!("fichiers={cote}"),
            Declenchement::Peripherique { lettre } => format!("peripherique={lettre}"),
            Declenchement::Raccourci { touches } => format!("raccourci={touches}"),
            Declenchement::Programme { nom, evenement } => format!("programme={evenement}:{nom}"),
            autre => autre.nom().to_string(),
        }
    }
}

/// Options d'une exécution qui ne sont pas dans le profil.
#[derive(Clone, Default)]
pub struct OptionsLancement {
    /// Lignes détaillées (une par fichier) dans le journal.
    pub verbeux: bool,
    /// La console est interactive (la CLI peut relancer l'exécution élevée et
    /// demander un mot de passe). Toujours faux pour le serveur MCP.
    pub interactif: bool,
    /// Coffre de secrets (identifiants réseau, mots de passe d'archive).
    pub coffre: Option<Arc<Coffre>>,
    /// Si présent (serveur MCP), tout accès par lien reste dans ce dossier.
    pub confinement: Option<PathBuf>,
    /// Préfixes UNC (`\\hote\partage`) autorisés quand `confinement` est présent.
    pub racines_reseau: Vec<String>,
    /// Les instantanés VSS sont autorisés. Faux (valeur par défaut) : un profil
    /// qui les demande (`verrous.vss` autre que `non`) est refusé. La CLI et
    /// [`crate::lancer`] l'activent ; le serveur MCP seulement avec
    /// `--autoriser-vss`.
    pub autoriser_vss: bool,
    /// Fabrique des emplacements distants (v0.4) : `syncrust_distant::Fabrique`
    /// pour la CLI et le serveur MCP, une fabrique en mémoire pour les tests.
    /// `None` : un profil distant est refusé clairement, avant tout effet.
    pub distant: Option<Arc<dyn FabriqueDistant>>,
    /// Dossier `data` des données portables (fichier `hotes_connus`). `None` :
    /// `secrets::dossier_donnees()` (à côté de l'exécutable). Serveur MCP :
    /// `<racine>/data`.
    pub dossier_donnees: Option<PathBuf>,
    /// URL distantes autorisées (serveur MCP : `--hote-distant` et ports des
    /// serveurs de test). `None` (CLI) : toutes ; `Some(vec![])` : aucune.
    pub hotes_autorises: Option<Vec<PrefixeDistant>>,
    /// Origine de l'exécution (v0.5) : en-tête du journal, rapport,
    /// historique, filtre `pas_manuel` des notifications.
    pub declencheur: Declenchement,
    /// Instant au-delà duquel l'exécution est abandonnée (code 3, « durée
    /// maximale dépassée »), contrôlé entre deux actions (v0.5, lot B).
    pub echeance: Option<Instant>,
    /// Vrai : l'exécution est abandonnée (code 3, « exécution annulée »),
    /// contrôlé entre deux actions (Ctrl+C, arrêt de la veille, MCP).
    pub annulation: Option<Arc<AtomicBool>>,
    /// Notifications de fin (`syncrust-notif`, ou un faux dans les tests).
    /// `None` : aucune notification.
    pub notificateur: Option<Arc<dyn Notificateur>>,
    /// Configuration globale `data\syncrust.toml`, déjà chargée.
    pub config: Option<Arc<ConfigGlobale>>,
    /// Prise du verrou d'exécution unique.
    pub verrou: ModeVerrou,
    /// Avertissements constatés avant l'exécution (configuration globale
    /// illisible…) : écrits au journal et au rapport (code 1).
    pub avertissements: Vec<String>,
}

impl std::fmt::Debug for OptionsLancement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OptionsLancement")
            .field("verbeux", &self.verbeux)
            .field("interactif", &self.interactif)
            .field("coffre", &self.coffre)
            .field("confinement", &self.confinement)
            .field("racines_reseau", &self.racines_reseau)
            .field("autoriser_vss", &self.autoriser_vss)
            .field("distant", &self.distant.as_ref().map(|_| "<fabrique>"))
            .field("dossier_donnees", &self.dossier_donnees)
            .field("hotes_autorises", &self.hotes_autorises)
            .field("declencheur", &self.declencheur)
            .field("echeance", &self.echeance)
            .field("annulation", &self.annulation)
            .field(
                "notificateur",
                &self.notificateur.as_ref().map(|_| "<notificateur>"),
            )
            .field("config", &self.config)
            .field("verrou", &self.verrou)
            .field("avertissements", &self.avertissements)
            .finish()
    }
}

/// Ressources d'une exécution.
pub struct Session {
    /// Racine où lire le côté gauche (la racine vivante, ou celle d'un instantané).
    pub racine_lecture_gauche: PathBuf,
    /// Racine où lire le côté droit.
    pub racine_lecture_droite: PathBuf,
    pub instantanes: Instantanes,
    /// Emplacement distant de gauche (v0.4), fermé à la destruction de la
    /// session (après le programme « après », avant les connexions réseau).
    pub distant_gauche: Option<Box<dyn Emplacement>>,
    /// Emplacement distant de droite (v0.4).
    pub distant_droite: Option<Box<dyn Emplacement>>,
    pub connexions: Vec<Connexion>,
    pub securite: Capacites,
}

impl Session {
    /// Session sans ressource : lecture directe des dossiers du profil, aucun
    /// instantané, aucune connexion, aucune copie de sécurité (comportement v0.2).
    pub fn locale(p: &Profil) -> Session {
        Session {
            racine_lecture_gauche: p.gauche.clone(),
            racine_lecture_droite: p.droite.clone(),
            instantanes: Instantanes::aucun(),
            distant_gauche: None,
            distant_droite: None,
            connexions: Vec::new(),
            securite: Capacites::inactives(),
        }
    }

    /// Libère les instantanés tout de suite (avant le programme « après ») et
    /// remet les racines de lecture sur les dossiers vivants. Les connexions
    /// restent ouvertes jusqu'à la destruction de la session.
    pub fn liberer_instantanes(&mut self, p: &Profil) {
        self.instantanes = Instantanes::aucun();
        self.racine_lecture_gauche = p.gauche.clone();
        self.racine_lecture_droite = p.droite.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;

    #[test]
    fn session_locale_lit_les_dossiers_du_profil() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        let mut s = Session::locale(&p);
        assert_eq!(s.racine_lecture_gauche, PathBuf::from("g"));
        assert_eq!(s.racine_lecture_droite, PathBuf::from("d"));
        assert!(s.connexions.is_empty() && !s.securite.actif);
        s.racine_lecture_gauche = PathBuf::from("snap");
        s.liberer_instantanes(&p);
        assert_eq!(s.racine_lecture_gauche, PathBuf::from("g"));
    }

    #[test]
    fn declenchement_argument_aller_retour() {
        let tous = [
            Declenchement::Manuel,
            Declenchement::Planificateur,
            Declenchement::Periodique,
            Declenchement::Fichiers {
                cote: "gauche".into(),
            },
            Declenchement::Peripherique {
                lettre: "E:".into(),
            },
            Declenchement::Raccourci {
                touches: "Ctrl+Alt+S".into(),
            },
            Declenchement::Programme {
                nom: "outlook.exe".into(),
                evenement: "arret".into(),
            },
            Declenchement::OuvertureSession,
            Declenchement::Mcp,
        ];
        for d in tous {
            assert_eq!(
                Declenchement::depuis_argument(&d.vers_argument()),
                Ok(d.clone())
            );
        }
        for mauvais in [
            "minuteur",
            "fichiers",
            "fichiers=haut",
            "manuel=x",
            "programme=outlook.exe",
            "programme=arret:",
        ] {
            assert!(
                Declenchement::depuis_argument(mauvais).is_err(),
                "{mauvais}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Declenchement::Peripherique {
                lettre: "E:".into()
            })
            .unwrap(),
            r#"{"type":"peripherique","lettre":"E:"}"#
        );
        assert!(Declenchement::Mcp.est_manuel() && !Declenchement::Periodique.est_manuel());
    }

    #[test]
    fn options_par_defaut_sont_restrictives() {
        let o = OptionsLancement::default();
        assert!(!o.interactif && !o.autoriser_vss && o.confinement.is_none());
        assert!(o.distant.is_none() && o.hotes_autorises.is_none());
        assert!(format!("{o:?}").contains("distant: None"));
    }
}
