//! `syncrust veille` : la veille réelle (`docs/PLAN_v0.5.md` §5.4).
//!
//! - instance unique par dossier de données et par session, arrêt par
//!   l'événement nommé (`syncrust veille arreter`) ;
//! - profils désignés par les motifs `[veille] profils` (ou `--profils`),
//!   relus toutes les 5 s au plus : un profil modifié est rechargé, un profil
//!   invalide désactivé avec une erreur, sans arrêter la veille ;
//! - sources : fenêtre cachée (raccourcis, volumes, reprise), processus,
//!   inactivité, fichiers ;
//! - chaque exécution dans un processus enfant `syncrustw run` (P16) ;
//! - journal `data\veille\journaux\veille_AAAAMMJJ-HHMMSS.jsonl` (rotation
//!   `[veille] journal_garder_nombre`) et état `data\veille\etat.json`
//!   réécrit atomiquement à chaque changement (une échéance seulement
//!   déplacée ne compte pas : elle bouge à chaque fichier modifié) ;
//! - volumes attendus de chaque profil dans `data\veille\volumes.json`
//!   ([`super::volumes`]) : aucune exécution sur un autre disque ;
//! - exécutions planifiées manquées signalées au démarrage, à la sortie de
//!   veille de l'ordinateur et toutes les 10 min ([`super::suivi`]) ;
//! - avis (lancement interactif, exécution manquée, raccourci refusé) montrés
//!   par la fonction injectée [`OptionsService::avis`] (toasts de la CLI).
//!
//! Les exécutions en cours à l'arrêt de la veille continuent : ce sont des
//! processus indépendants, qui tiennent chacun le verrou de leur profil.

use super::executant::ExecutantProcessus;
use super::fichiers::{cibles_fichiers, SourceFichiers};
use super::inactivite::SourceInactivite;
use super::instance::{dossier_veille, prendre_instance, session_non_interactive, AttenteArret};
use super::pilote::{boucle, charger_fichiers, charger_profil, fichiers_des_motifs, Avis, Pilote};
use super::processus::{SourceProcessus, PERIODE};
use super::sources_win::SourceFenetre;
use super::suivi::{self, AccesTaches};
use super::volumes::VolumesAttendus;
use super::{EtatVeille, Evenement, Horloge, HorlogeSysteme, SourceEvenements};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;
use syncrust_core::journal::{formater_compact, schema::horodater, Entete, Fin, Journal};
use syncrust_core::{ConfigGlobale, Declenchement, Erreur, OptionsJournal, Result};

/// Affichage d'un avis avec la configuration globale en vigueur (AUMID).
pub type FonctionAvis =
    Arc<dyn Fn(&Avis, &ConfigGlobale) -> std::result::Result<String, String> + Send + Sync>;

/// Options de la veille réelle.
#[derive(Clone)]
pub struct OptionsService {
    /// Dossier des données (`data` à côté de l'exécutable, ou `--donnees`).
    pub donnees: PathBuf,
    /// Dossier de base des motifs de profils (celui de l'exécutable).
    pub base: PathBuf,
    /// Motifs de `--profils` (sinon `[veille] profils`).
    pub motifs: Option<Vec<String>>,
    /// Exécutable des enfants (`syncrustw`).
    pub exe_enfant: PathBuf,
    /// `--donnees` transmis aux enfants.
    pub donnees_enfant: Option<PathBuf>,
    /// Affichage des avis (toasts), injecté par la CLI ; `None` : journal
    /// seulement.
    pub avis: Option<FonctionAvis>,
    /// Tâches planifiées, pour les exécutions manquées ; `None` : pas de
    /// suivi (Planificateur absent).
    pub taches: Option<AccesTaches>,
}

/// Issue de la veille.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueService {
    /// Arrêtée (demande d'arrêt).
    Arretee,
    /// Une veille tourne déjà pour ces données.
    DejaEnCours,
}

/// Contenu de `data\veille\etat.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FichierEtat {
    /// Vrai tant que la veille tourne.
    pub active: bool,
    pub pid: u32,
    pub demarree: String,
    pub mise_a_jour: String,
    /// Nom du journal de la veille.
    #[serde(default)]
    pub journal: Option<String>,
    /// État du moteur.
    #[serde(default)]
    pub etat: serde_json::Value,
    /// Dernières lignes du journal de la veille.
    #[serde(default)]
    pub lignes: Vec<String>,
}

/// Chemin de `etat.json`.
pub fn chemin_etat(donnees: &Path) -> PathBuf {
    dossier_veille(donnees).join("etat.json")
}

/// Lit `etat.json` (absent : `None`).
pub fn lire_etat(donnees: &Path) -> Result<Option<FichierEtat>> {
    let c = chemin_etat(donnees);
    match std::fs::read_to_string(&c) {
        Ok(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(|e| Erreur::Planification(format!("{} illisible : {e}", c.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Erreur::io(&c, e)),
    }
}

/// Écrit `etat.json` atomiquement (fichier temporaire puis renommage).
fn ecrire_etat(donnees: &Path, f: &FichierEtat) -> std::io::Result<()> {
    let c = chemin_etat(donnees);
    let tmp = c.with_extension("json.tmp");
    let texte = serde_json::to_string_pretty(f).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, texte)?;
    std::fs::rename(&tmp, &c)
}

/// Ce qui, en changeant, fait réécrire `etat.json` : tout sauf l'heure des
/// échéances (leur présence compte).
fn cle_etat(etat: &EtatVeille, lignes: &[String], active: bool) -> String {
    let mut e = etat.clone();
    let marquer = |x: &mut Option<String>| {
        if let Some(t) = x {
            t.clear();
        }
    };
    marquer(&mut e.prochaine_echeance);
    e.profils
        .iter_mut()
        .for_each(|p| marquer(&mut p.prochaine_echeance));
    serde_json::to_string(&(&e, lignes, active)).unwrap_or_default()
}

/// Vrai si une veille tourne pour ces données (sonde de l'instance).
pub fn veille_active(donnees: &Path) -> Result<bool> {
    Ok(prendre_instance(donnees)?.is_none())
}

fn charger_config(donnees: &Path, base: &Path) -> Result<ConfigGlobale> {
    let c = ConfigGlobale::charger(donnees)?;
    c.verifier(base)?;
    Ok(c)
}

/// Signale les exécutions planifiées manquées (§5.3) : journal de la veille,
/// et avis si le profil a `signaler_manquees = true`. Une panne du
/// Planificateur n'est écrite qu'une fois de suite (`derniere_erreur`).
fn signaler_manquees(
    p: &mut Pilote,
    acces: Option<&AccesTaches>,
    config: &ConfigGlobale,
    donnees: &Path,
    maintenant: chrono::DateTime<chrono::Local>,
    derniere_erreur: &mut Option<String>,
) {
    let Some(acces) = acces else { return };
    match suivi::verifier(acces, &config.planificateur.dossier, donnees, maintenant) {
        Ok(v) => {
            let e = (!v.erreurs.is_empty()).then(|| v.erreurs.join(" ; "));
            if let Some(e) = e.as_ref().filter(|e| derniere_erreur.as_ref() != Some(*e)) {
                p.avertissement(&format!("exécutions manquées non vérifiées : {e}"));
            }
            *derniere_erreur = e;
            for m in v.manquees {
                p.avertissement(&format!(
                    "{} : {} exécution(s) planifiée(s) manquée(s) : {}{}",
                    m.profil,
                    m.occurrences.len(),
                    m.liste(),
                    if m.rattrapage {
                        " (rattrapage confié au Planificateur de tâches)"
                    } else {
                        ""
                    }
                ));
                if m.notifier {
                    p.aviser(&Avis::Manquees {
                        profil: m.profil.clone(),
                        liste: m.liste(),
                    });
                }
            }
        }
        Err(e) => {
            let e = e.to_string();
            if derniere_erreur.as_ref() != Some(&e) {
                p.avertissement(&format!("exécutions manquées non vérifiées : {e}"));
                *derniere_erreur = Some(e);
            }
        }
    }
}

/// Lance la veille et rend la main à son arrêt.
pub fn executer_veille(o: OptionsService) -> Result<IssueService> {
    if session_non_interactive() {
        return Err(Erreur::Planification(
            "la veille ne peut pas tourner dans la session 0 (service ou tâche sans \
             session ouverte) : lancez-la dans la session de l'utilisateur"
                .into(),
        ));
    }
    let Some(_instance) = prendre_instance(&o.donnees)? else {
        return Ok(IssueService::DejaEnCours);
    };
    let config = charger_config(&o.donnees, &o.base)?;
    let horloge: Arc<dyn Horloge> = Arc::new(HorlogeSysteme);
    let demarree = horodater(&horloge.maintenant());

    // Journal de la veille, avec rotation.
    let dossier_journaux = dossier_veille(&o.donnees).join("journaux");
    std::fs::create_dir_all(&dossier_journaux).map_err(|e| Erreur::io(&dossier_journaux, e))?;
    let journal = Journal::ouvrir(
        &dossier_journaux,
        "veille",
        &formater_compact(&horloge.maintenant()),
        Entete::nouveau("veille", None, "veille", false, Declenchement::Manuel),
        &OptionsJournal {
            html: false,
            texte: false,
            ..OptionsJournal::default()
        },
    )
    .map_err(|e| Erreur::io(&dossier_journaux, e))?;
    let nom_journal = journal.nom_base().map(str::to_string);
    let _ = syncrust_core::journal::rotation::appliquer(
        &dossier_journaux,
        "veille",
        config.veille.journal_garder_nombre,
        0,
        nom_journal.as_deref(),
    );

    let (envoi, reception) = mpsc::channel::<Evenement>();
    let executant = Arc::new(ExecutantProcessus::nouveau(
        o.exe_enfant.clone(),
        o.donnees_enfant.clone(),
        envoi.clone(),
        horloge.clone(),
    ));
    let motifs = |c: &ConfigGlobale| o.motifs.clone().unwrap_or_else(|| c.veille.profils.clone());
    let charger = |c: &ConfigGlobale| {
        let fichiers = fichiers_des_motifs(&o.base, &motifs(c));
        let cfg = c.clone();
        let chargement =
            charger_fichiers(&fichiers, &move |p: &Path| charger_profil(p, Some(&cfg)));
        (fichiers, chargement)
    };
    let (_, chargement) = charger(&config);
    let mut pilote = Pilote::depuis_chargement(
        &config.veille,
        chargement,
        horloge.clone(),
        executant,
        Some(journal),
    )?;
    // Volumes attendus : gardés entre deux rechargements et deux veilles.
    let volumes = VolumesAttendus::sur_disque(&o.donnees);
    pilote.definir_volumes(volumes.clone());
    let config_avis = Arc::new(Mutex::new(config.clone()));
    if let Some(f) = o.avis.clone() {
        let c = config_avis.clone();
        pilote.definir_annonce(Box::new(move |a| {
            f(a, &c.lock().unwrap_or_else(|e| e.into_inner()))
        }));
    }
    pilote.info(&format!(
        "veille démarrée : {} profil(s), file d'attente {}",
        pilote.moteur().etat().profils.len(),
        if config.veille.file_attente {
            "oui"
        } else {
            "non"
        }
    ));

    // Sources.
    let mut fenetre = SourceFenetre::nouvelle(pilote.moteur().raccourcis());
    if let Err(e) = fenetre.demarrer(envoi.clone()) {
        pilote.erreur(&format!("raccourcis et périphériques indisponibles : {e}"));
    }
    let mut processus = SourceProcessus::nouvelle(PERIODE);
    let _ = processus.demarrer(envoi.clone());
    let mut inactivite = SourceInactivite::nouvelle();
    let _ = inactivite.demarrer(envoi.clone());
    // Les tâches de profil écrivent dans les données par défaut, qui peuvent
    // différer de celles de la veille.
    let mut dossiers_donnees = vec![o.donnees.clone()];
    dossiers_donnees.extend(o.taches.iter().map(|t| t.donnees.clone()));
    let demarrer_fichiers = |p: &mut Pilote| {
        let mut s = SourceFichiers::nouvelle(cibles_fichiers(
            &p.moteur().profils_actifs(),
            &dossiers_donnees,
        ))
        .avec_volumes(volumes.clone());
        let r = s.demarrer(envoi.clone());
        for e in s.erreurs.clone() {
            p.erreur(&e);
        }
        if let Err(e) = r {
            p.erreur(&e.to_string());
        }
        s
    };
    let mut fichiers = demarrer_fichiers(&mut pilote);
    let mut attente_arret = AttenteArret::demarrer(&o.donnees, envoi.clone())?;
    pilote.traiter(Evenement::Tic);
    let mut erreur_manquees = None;
    let mut verif_manquees = Instant::now();
    signaler_manquees(
        &mut pilote,
        o.taches.as_ref(),
        &config,
        &o.donnees,
        horloge.maintenant(),
        &mut erreur_manquees,
    );

    let pid = std::process::id();
    let mut dernier_ecrit = String::new();
    let ecrire = |p: &Pilote, active: bool, dernier: &mut String| {
        let etat = p.moteur().etat();
        let f = FichierEtat {
            active,
            pid,
            demarree: demarree.clone(),
            mise_a_jour: String::new(),
            journal: nom_journal.as_ref().map(|n| format!("{n}.jsonl")),
            etat: serde_json::to_value(&etat).unwrap_or_default(),
            lignes: p.lignes().into_iter().rev().take(20).rev().collect(),
        };
        let cle = cle_etat(&etat, &f.lignes, f.active);
        if &cle != dernier {
            *dernier = cle;
            let f = FichierEtat {
                mise_a_jour: horodater(&chrono::Local::now()),
                ..f
            };
            let _ = ecrire_etat(&o.donnees, &f);
        }
    };
    ecrire(&pilote, true, &mut dernier_ecrit);

    let pilote = Mutex::new(pilote);
    let mut derniere_verif = Instant::now();
    let mut config_texte = std::fs::read_to_string(ConfigGlobale::chemin(&o.donnees)).ok();
    let mut config_courante = config;
    boucle(&pilote, &reception, horloge.as_ref(), true, |p| {
        if derniere_verif.elapsed() >= super::pilote::REVEIL_MAX {
            derniere_verif = Instant::now();
            let texte = std::fs::read_to_string(ConfigGlobale::chemin(&o.donnees)).ok();
            let config_changee = texte != config_texte;
            if config_changee {
                config_texte = texte;
                match charger_config(&o.donnees, &o.base) {
                    Ok(c) => {
                        p.info("configuration globale rechargée");
                        let d = p.moteur_mut().definir_file_attente(c.veille.file_attente);
                        p.executer(d);
                        *config_avis.lock().unwrap_or_else(|e| e.into_inner()) = c.clone();
                        config_courante = c;
                    }
                    Err(e) => p.erreur(&format!(
                        "configuration globale ignorée (la précédente reste en vigueur) : {e}"
                    )),
                }
            }
            let liste = fichiers_des_motifs(&o.base, &motifs(&config_courante));
            if config_changee || p.a_change(&liste) {
                let (_, chargement) = charger(&config_courante);
                p.appliquer_chargement(chargement);
                fenetre.mettre_a_jour(p.moteur().raccourcis());
                // La nouvelle surveillance d'abord : aucun changement perdu
                // entre les deux.
                fichiers = demarrer_fichiers(p);
                p.traiter(Evenement::Tic);
            }
        }
        for lettre in p.prendre_volumes() {
            fichiers.reverifier(Some(lettre));
        }
        let reprise = p.prendre_reprise();
        if reprise {
            fichiers.reverifier(None);
        }
        if reprise || verif_manquees.elapsed() >= suivi::PERIODE {
            verif_manquees = Instant::now();
            signaler_manquees(
                p,
                o.taches.as_ref(),
                &config_courante,
                &o.donnees,
                horloge.maintenant(),
                &mut erreur_manquees,
            );
        }
        ecrire(p, true, &mut dernier_ecrit);
        true
    });

    // Arrêt.
    attente_arret.arreter();
    fichiers.arreter();
    fenetre.arreter();
    processus.arreter();
    inactivite.arreter();
    let mut p = pilote.into_inner().unwrap_or_else(|e| e.into_inner());
    let en_cours = p.moteur().en_cours();
    p.info(&if en_cours > 0 {
        format!("veille arrêtée ({en_cours} exécution(s) en cours poursuivie(s) hors de la veille)")
    } else {
        "veille arrêtée".to_string()
    });
    ecrire(&p, false, &mut dernier_ecrit);
    if let Some(j) = p.journal_mut() {
        let _ = j.terminer(Fin::nouveau(0, 0, serde_json::Value::Null));
    }
    Ok(IssueService::Arretee)
}

/// Résumé lisible d'un état (`syncrust veille etat`).
pub fn resumer(f: &FichierEtat, active: bool) -> String {
    let mut s = String::new();
    s.push_str(if active {
        "Veille active"
    } else {
        "Aucune veille en cours (dernier état connu)"
    });
    s.push_str(&format!(
        " : démarrée le {}, mise à jour le {}\n",
        f.demarree, f.mise_a_jour
    ));
    let etat: EtatVeille = serde_json::from_value(f.etat.clone()).unwrap_or_default();
    if let Some(p) = &etat.prochaine_echeance {
        s.push_str(&format!("Prochaine échéance : {p}\n"));
    }
    for p in &etat.profils {
        s.push_str(&format!(
            "- {} [{}]{}{} : {}\n",
            p.nom,
            if p.actif { "actif" } else { "désactivé" },
            if p.en_cours { " en cours" } else { "" },
            if p.en_file { " en file" } else { "" },
            match &p.erreur {
                Some(e) => e.clone(),
                None => p.declencheurs.join(", "),
            }
        ));
    }
    if !etat.executions.is_empty() {
        s.push_str("Dernières exécutions :\n");
        for x in etat.executions.iter().rev().take(10) {
            s.push_str(&format!(
                "  {} {} ({}) : {}\n",
                x.debut,
                x.profil,
                x.declencheur,
                match (x.code, &x.refus) {
                    (Some(c), _) => format!("code {c}"),
                    (None, Some(r)) => format!("non lancé : {r}"),
                    (None, None) => "en cours".into(),
                }
            ));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::veille::EtatProfilVeille;

    #[test]
    fn echeance_deplacee_sans_reecriture_de_l_etat() {
        let etat = |e: Option<&str>, en_cours| EtatVeille {
            profils: vec![EtatProfilVeille {
                nom: "a".into(),
                chemin: "a.toml".into(),
                actif: true,
                erreur: None,
                declencheurs: vec![],
                prochaine_echeance: e.map(String::from),
                en_cours,
                en_file: false,
            }],
            prochaine_echeance: e.map(String::from),
            ..EtatVeille::default()
        };
        let cle = |e, c| cle_etat(&etat(e, c), &[], true);
        assert_eq!(cle(Some("10:00"), false), cle(Some("10:01"), false));
        assert_ne!(cle(Some("10:00"), false), cle(None, false));
        assert_ne!(cle(None, true), cle(None, false));
    }
}
