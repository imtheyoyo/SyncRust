//! `syncrust notifications` (lot D) : essai d'un canal, inscription et retrait
//! de l'identifiant des toasts sous HKCU (P1, commande explicite seulement :
//! `syncrust_notif::aumid`). Construit aussi le notificateur injecté dans le
//! moteur par `syncrust run`.

use clap::Subcommand;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use syncrust_core::{ConfigGlobale, Notificateur, Profil};
use syncrust_notif::aumid::{self, InscriptionAumid};
use syncrust_notif::{Canal, NotificateurSyncRust, Restrictions};

/// Actions de `syncrust notifications`.
#[derive(Subcommand, Debug)]
pub enum CommandeNotifications {
    /// Envoie une notification d'essai pour un profil (sans les filtres
    /// `quand`, simulation et `pas_manuel`).
    Essayer {
        profil: PathBuf,
        /// `toast`, `webhook` ou `email` (défaut : tous les canaux du profil).
        #[arg(long)]
        canal: Option<String>,
        /// Dossier des données portables (défaut : `data` à côté de l'exécutable).
        #[arg(long)]
        donnees: Option<PathBuf>,
    },
    /// Inscrit l'identifiant des toasts (une seule clé sous HKCU).
    Enregistrer {
        /// Dossier des données portables (défaut : `data` à côté de l'exécutable).
        #[arg(long)]
        donnees: Option<PathBuf>,
    },
    /// Retire l'identifiant des toasts (la clé écrite par `enregistrer`).
    Desenregistrer {
        /// Dossier des données portables (défaut : `data` à côté de l'exécutable).
        #[arg(long)]
        donnees: Option<PathBuf>,
    },
}

/// Configuration globale du dossier de données (défaut si absent).
fn config(dossier_donnees: Option<&Path>) -> Result<ConfigGlobale, String> {
    match dossier_donnees {
        Some(d) => ConfigGlobale::charger(d).map_err(|e| e.to_string()),
        None => Ok(ConfigGlobale::default()),
    }
}

/// Notificateur de la CLI : aucune restriction de destination ; coffre du
/// moteur s'il est ouvert, sinon ouvert ici si les notifications citent des
/// secrets (un échec d'ouverture ne bloque pas l'exécution : la notification
/// concernée échouera avec un message clair, P5).
pub fn notificateur(
    profil: &Profil,
    dossier_donnees: Option<&Path>,
    config: Arc<ConfigGlobale>,
    coffre_moteur: Option<Arc<syncrust_core::Coffre>>,
) -> Option<Arc<dyn Notificateur>> {
    if !profil.notifications.a_des_canaux() {
        return None;
    }
    let coffre = coffre_moteur.or_else(|| {
        if crate::secret::notifications_citent_des_secrets(profil, &config) {
            match crate::secret::ouvrir_pour_profil(profil) {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("Avertissement : coffre de secrets indisponible pour les notifications : {e}");
                    None
                }
            }
        } else {
            None
        }
    });
    let mut n = NotificateurSyncRust::nouveau(config, coffre, Restrictions::aucune());
    // Chemins de la configuration globale (certificat_ac) : relatifs au
    // dossier qui contient `data` (dossier de l'exécutable).
    if let Some(base) = dossier_donnees.and_then(Path::parent) {
        n = n.avec_base(base);
    }
    Some(Arc::new(n))
}

/// Toast d'un avis de la veille (lancement interactif, exécution planifiée
/// manquée, raccourci refusé) : message affiché ou raison de l'échec.
pub fn afficher_avis(a: &syncrust_planif::Avis, config: &ConfigGlobale) -> Result<String, String> {
    use syncrust_planif::Avis;
    let (profil, ligne) = match a {
        Avis::Debut {
            profil,
            declencheur,
        } => (profil, format!("Début de l'exécution ({declencheur})")),
        Avis::Manquees { profil, liste } => {
            (profil, format!("Exécution planifiée manquée : {liste}"))
        }
        Avis::RaccourciInactif { profil, raison } => (profil, raison.clone()),
    };
    let xml = syncrust_notif::toast::xml_simple(&format!("SyncRust : {profil}"), &[&ligne]);
    match syncrust_notif::toast::afficher(&config.notifications.aumid, &xml) {
        (true, m) => Ok(format!("toast {m}")),
        (false, m) => Err(m),
    }
}

/// `syncrust notifications`.
pub fn executer(c: CommandeNotifications) -> Result<i32, String> {
    match c {
        CommandeNotifications::Essayer {
            profil,
            canal,
            donnees,
        } => {
            let canal =
                match canal.as_deref() {
                    None => None,
                    Some(n) => Some(Canal::depuis_nom(n).ok_or_else(|| {
                        format!("canal inconnu : « {n} » (toast, webhook ou email)")
                    })?),
                };
            let p = Profil::charger(&profil).map_err(|e| e.to_string())?;
            let donnees = donnees.or_else(syncrust_core::secrets::dossier_donnees);
            let cfg = Arc::new(config(donnees.as_deref())?);
            let coffre = crate::secret::coffre_pour_profil(&p)?;
            let coffre = match coffre {
                Some(c) => Some(c),
                None if crate::secret::notifications_citent_des_secrets(&p, &cfg) => {
                    Some(crate::secret::ouvrir_pour_profil(&p)?)
                }
                None => None,
            };
            let mut n = NotificateurSyncRust::nouveau(cfg, coffre, Restrictions::aucune());
            if let Some(base) = donnees.as_deref().and_then(Path::parent) {
                n = n.avec_base(base);
            }
            let resultats = n.essayer(&p, canal);
            if resultats.is_empty() {
                return Err(match canal {
                    Some(c) => format!("le profil n'a pas de canal {} actif", c.nom()),
                    None => "le profil n'a aucun canal de notification actif".to_string(),
                });
            }
            let mut echecs = 0;
            for r in &resultats {
                let r = &r.resultat;
                if r.reussi {
                    println!("{} : réussi : {}", r.canal, r.message);
                } else {
                    echecs += 1;
                    println!("{} : échec : {}", r.canal, r.message);
                }
            }
            Ok(if echecs == 0 { 0 } else { 1 })
        }
        CommandeNotifications::Enregistrer { donnees } => {
            let donnees = donnees.or_else(syncrust_core::secrets::dossier_donnees);
            let cfg = config(donnees.as_deref())?;
            let aumid = cfg.notifications.aumid.clone();
            let icone = donnees.as_ref().map(|d| d.join("syncrust.png"));
            aumid::enregistrer(&InscriptionAumid {
                aumid: aumid.clone(),
                nom_affiche: "SyncRust".into(),
                icone,
            })
            .map_err(|e| e.to_string())?;
            println!(
                "Identifiant des notifications « {aumid} » inscrit (HKCU\\{}). \
                 Retrait : syncrust notifications desenregistrer",
                aumid::cle_hkcu(&aumid).map_err(|e| e.to_string())?
            );
            Ok(0)
        }
        CommandeNotifications::Desenregistrer { donnees } => {
            let donnees = donnees.or_else(syncrust_core::secrets::dossier_donnees);
            let cfg = config(donnees.as_deref())?;
            let aumid = cfg.notifications.aumid;
            if aumid::desenregistrer(&aumid).map_err(|e| e.to_string())? {
                println!("Identifiant des notifications « {aumid} » retiré.");
            } else {
                println!("Identifiant des notifications « {aumid} » non inscrit : rien à retirer.");
            }
            Ok(0)
        }
    }
}
