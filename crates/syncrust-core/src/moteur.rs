//! Fonction de haut niveau : scan, plan, garde, exécution, état et journal.

use crate::compression;
use crate::distant::executer::{executer_entre_emplacements_interruptible, SuiviDistant};
use crate::distant::local::{ConfigScanLocal, EmplacementLocal};
use crate::distant::{
    cible_autorisee, ComparateurEmplacements, ContexteDistant, CoteProfil, Racine,
};
use crate::elevation;
use crate::emplacement::{executer_vers_emplacement_interruptible, Emplacement};
use crate::en_usage::EnUsage;
use crate::erreur::{Erreur, Result};
use crate::etat::Etat;
use crate::exclusion::{self, PriseVerrou, VerrouProfil};
use crate::executer::code_retour;
use crate::executer::{executer_session_interruptible, Rapport};
use crate::filtre::{avertissements_barre_oblique, Filtre};
use crate::garde;
use crate::historique::{self, EntreeHistorique};
use crate::interruption::Interruption;
use crate::journal::{dossier_journaux_profil, formater_compact, rotation, Entete, Fin, Journal};
use crate::notification::FinExecution;
use crate::plan::{planifier, planifier_avec, Plan};
use crate::profil::{message_champ_inconnu, Mode, ModeVss, Profil};
use crate::programmes::{self, DecisionAvant};
use crate::reseau;
use crate::scan::{
    combiner_scans, scanner_avec, valider_exclusions_versions, CarteEntrees, OptionsScan,
};
use crate::secrets;
use crate::securite;
use crate::session::{ModeVerrou, OptionsLancement, Session};
use crate::variables::{autoinc_incrementer, developper_profil_verifie, Contexte};
use crate::verrous::LecteurSource;
use crate::vss::Instantanes;
use chrono::{DateTime, Local};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// Lance un profil (journal non verbeux). Voir [`lancer_avec`].
pub fn lancer(profil: &Profil, simulation: bool, dossier_journaux: &Path) -> Result<Rapport> {
    lancer_avec(profil, simulation, dossier_journaux, false)
}

/// Lance un profil de bout en bout, sans restriction (VSS autorisé, console
/// non interactive). Enveloppe de [`lancer_avec_options`].
pub fn lancer_avec(
    profil: &Profil,
    simulation: bool,
    dossier_journaux: &Path,
    verbeux: bool,
) -> Result<Rapport> {
    lancer_avec_options(
        profil,
        simulation,
        dossier_journaux,
        &OptionsLancement {
            verbeux,
            autoriser_vss: true,
            ..OptionsLancement::default()
        },
    )
}

/// Lance un profil de bout en bout. Une erreur d'exécution fichier par fichier
/// ou un abandon du garde-fou ne sont pas des `Err` : ils sont décrits dans le
/// [`Rapport`] (voir [`crate::code_retour`]). Le journal est toujours écrit
/// dans `dossier_journaux` (ou `[journal] dossier`), même en simulation, sous
/// un nom unique.
///
/// Enchaînement (voir `docs/ARCHITECTURE.md` et `docs/PLAN_v0.5.md` §1.4) :
/// journal « Début » (JSONL ouvert au fil de l'eau), **verrou du profil**
/// (occupé : abandon, code 3, sans aucune autre étape), historique (début),
/// variables et cohérence du profil, élévation, programme « avant »,
/// connexions réseau, contrôle des dossiers, instantanés VSS, sécurité,
/// scans, plan, garde-fous, exécution, état et `%AUTOINC%`, libération des
/// instantanés, programme « après », déconnexion, journal « Fin » et
/// événement `fin`, rendus, notifications, rotation, historique (fin),
/// libération du verrou. Une exécution qui échoue (`Err`) suit la même fin.
pub fn lancer_avec_options(
    profil: &Profil,
    simulation: bool,
    dossier_journaux: &Path,
    o: &OptionsLancement,
) -> Result<Rapport> {
    let debut = Local::now();
    let chrono_debut = Instant::now();
    // Journal : JSONL ouvert sous un nom unique (horodatage du début). S'il ne
    // peut pas l'être, le journal reste en mémoire et le rapport le signale.
    let (dossier_effectif, refus_dossier) = dossier_des_journaux(profil, dossier_journaux, o);
    let entete = Entete::nouveau(
        &profil.nom,
        profil.id.as_deref(),
        profil.mode.nom(),
        simulation,
        o.declencheur.clone(),
    );
    // Dossier fourni par l'appelant : pris tel quel, sauf s'il est nommé dans le
    // dossier autorisé et mène ailleurs par un lien.
    let detourne = o
        .confinement
        .as_deref()
        .is_some_and(|racine| dossier_effectif.starts_with(racine))
        && hors_confinement(&dossier_effectif, o);
    let ouverture = if detourne {
        Err(std::io::Error::other(
            "dossier des journaux hors du dossier autorisé",
        ))
    } else {
        Journal::ouvrir(
            &dossier_effectif,
            &profil.nom_fichier(),
            &formater_compact(&debut),
            entete,
            &profil.journal,
        )
    };
    let (journal, erreur_ouverture) = match ouverture {
        Ok(j) => (j, None),
        Err(e) => (Journal::en_memoire(), Some(e.to_string())),
    };
    let mut journal = journal.avec_verbeux(o.verbeux);
    journal.info("Début");
    journal.info(&format!("Profil : {}", profil.nom));
    journal.info(&format!("Mode : {}", profil.mode.nom()));
    journal.info(&format!(
        "Simulation : {}",
        if simulation { "oui" } else { "non" }
    ));

    for c in &profil.champs_inconnus {
        journal.avertissement(&message_champ_inconnu(c));
    }
    if let Some(m) = &refus_dossier {
        journal.avertissement(m);
    }
    for a in &o.avertissements {
        journal.avertissement(a);
    }

    // Verrou d'exécution unique (§5.1) : pris avant toute action.
    let _verrou = match o.verrou {
        ModeVerrou::DejaPris => None,
        ModeVerrou::Prendre => match VerrouProfil::prendre(&VerrouProfil::cle(profil, None)) {
            Ok(PriseVerrou::Pris(v)) => Some(v),
            Ok(PriseVerrou::PrisApresAbandon(v)) => {
                journal.avertissement(exclusion::MESSAGE_ABANDONNE);
                Some(v)
            }
            Ok(PriseVerrou::Occupe) => {
                // Aucune autre étape : ni historique, ni notification, ni rotation.
                let rapport = Rapport {
                    abandon: Some(exclusion::MESSAGE_OCCUPE.to_string()),
                    simulation,
                    ..Rapport::default()
                };
                journal.erreur(exclusion::MESSAGE_OCCUPE);
                journal.info("Fin");
                let fin = Cloture {
                    debut,
                    chrono_debut,
                    erreur_ouverture,
                    sans_suite: true,
                };
                return fin.terminer(profil, simulation, o, &mut journal, Ok(rapport));
            }
            Err(e) => {
                journal.erreur(&e.to_string());
                journal.info("Fin (échec)");
                let fin = Cloture {
                    debut,
                    chrono_debut,
                    erreur_ouverture,
                    sans_suite: true,
                };
                return fin.terminer(profil, simulation, o, &mut journal, Err(e));
            }
        },
    };
    for a in profil.avertissements_v05() {
        journal.avertissement(&a);
    }
    // Élévation demandée à un lanceur interactif : il relance l'exécution en
    // administrateur. Celle-ci n'est pas un échec : ni historique, ni
    // notification, ni rotation (la relance s'en charge).
    if o.interactif {
        if let Err(e @ Erreur::ElevationRequise(_)) = elevation::verifier(profil) {
            journal.info("Droits d'administrateur requis : exécution à relancer");
            journal.info("Fin");
            let fin = Cloture {
                debut,
                chrono_debut,
                erreur_ouverture,
                sans_suite: true,
            };
            return fin.terminer(profil, simulation, o, &mut journal, Err(e));
        }
    }
    let dossier_donnees = o.dossier_donnees.clone().or_else(secrets::dossier_donnees);
    if let (Some(id), Some(dd)) = (profil.id.as_deref(), dossier_donnees.as_deref()) {
        let e = EntreeHistorique {
            debut,
            fin: None,
            code: None,
            declencheur: o.declencheur.clone(),
            simulation,
        };
        if let Err(err) = historique::ajouter(dd, id, &e) {
            journal.avertissement(&format!("Historique des exécutions non mis à jour : {err}"));
        }
    }

    // Le journal et l'historique, en cours d'écriture, sont écartés du scan
    // s'ils sont dans un côté du profil.
    let mut profil_en_cours = profil.clone();
    profil_en_cours.en_usage = EnUsage {
        journaux: journal.chemin_jsonl().map(|_| dossier_effectif),
        fichiers: fichier_historique(profil, dossier_donnees.as_deref()),
    };
    let profil = &profil_en_cours;

    let mut resultat = executer_profil(profil, simulation, o, &mut journal);
    if let Ok(r) = &mut resultat {
        r.avertissements.extend(o.avertissements.iter().cloned());
    }
    match &resultat {
        Ok(_) => journal.info("Fin"),
        Err(e) => {
            journal.erreur(&e.to_string());
            journal.info("Fin (échec)");
        }
    }
    let fin = Cloture {
        debut,
        chrono_debut,
        erreur_ouverture,
        sans_suite: false,
    };
    fin.terminer(profil, simulation, o, &mut journal, resultat)
}

/// Fin commune d'une exécution (réussie, abandonnée ou en échec).
struct Cloture {
    debut: DateTime<Local>,
    chrono_debut: Instant,
    /// Ouverture du JSONL impossible (message).
    erreur_ouverture: Option<String>,
    /// Profil occupé, verrou illisible ou relance élevée à venir : pas de
    /// notification, de rotation ni d'historique.
    sans_suite: bool,
}

impl Cloture {
    /// Événement `fin`, rendus, notifications, rotation et historique ;
    /// complète le rapport (journaux, déclencheur, durée) ou rend l'erreur.
    fn terminer(
        self,
        profil: &Profil,
        simulation: bool,
        o: &OptionsLancement,
        journal: &mut Journal,
        resultat: Result<Rapport>,
    ) -> Result<Rapport> {
        let duree_ms = u64::try_from(self.chrono_debut.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (mut rapport, erreur) = match resultat {
            Ok(r) => (r, None),
            Err(e) => (
                Rapport {
                    erreurs: vec![e.to_string()],
                    simulation,
                    ..Rapport::default()
                },
                Some(e),
            ),
        };
        rapport.declencheur = o.declencheur.clone();
        rapport.duree_ms = duree_ms;
        rapport.journal = journal.chemin_jsonl();
        let code = if erreur.is_some() {
            2
        } else {
            code_retour(&rapport)
        };
        let rapport_json = if erreur.is_some() {
            serde_json::Value::Null
        } else {
            serde_json::to_value(&rapport).unwrap_or(serde_json::Value::Null)
        };
        let _ = journal.terminer(Fin::nouveau(code, duree_ms, rapport_json));
        // Rendus avant les notifications (pièce jointe de l'e-mail : état du
        // journal avant l'envoi), puis de nouveau après, pour y inclure les
        // événements `notification`.
        let mut fichiers = journal.rendre().ok();
        let nb_rendus = journal.evenements().len();
        let mut avertissements_fin = Vec::new();
        if !self.sans_suite {
            if let Some(n) = &o.notificateur {
                let fin = FinExecution {
                    profil,
                    rapport: &rapport,
                    code,
                    declencheur: &o.declencheur,
                    simulation,
                    debut: self.debut,
                    fin: Local::now(),
                    journal_jsonl: fichiers.as_ref().map(|f| f.jsonl.as_path()),
                    journal_html: fichiers.as_ref().and_then(|f| f.html.as_deref()),
                };
                for r in &n.notifier(&fin) {
                    let _ = journal.ajouter_notification(r);
                }
            }
            let oj = &profil.journal;
            if oj.garder_nombre > 0 || oj.garder_jours > 0 {
                if let Some(dossier) = journal
                    .chemin_jsonl()
                    .and_then(|c| c.parent().map(Path::to_path_buf))
                {
                    match rotation::appliquer(
                        &dossier,
                        &profil.nom_fichier(),
                        oj.garder_nombre,
                        oj.garder_jours,
                        journal.nom_base(),
                    ) {
                        Ok((_, avert)) => avertissements_fin.extend(avert),
                        Err(Erreur::NonImplemente(_)) => {}
                        Err(e) => avertissements_fin.push(format!("Rotation des journaux : {e}")),
                    }
                }
            }
            let dossier_donnees = o.dossier_donnees.clone().or_else(secrets::dossier_donnees);
            if let (Some(id), Some(dd)) = (profil.id.as_deref(), dossier_donnees.as_deref()) {
                let e = EntreeHistorique {
                    debut: self.debut,
                    fin: Some(Local::now()),
                    code: Some(code),
                    declencheur: o.declencheur.clone(),
                    simulation,
                };
                if let Err(err) = historique::ajouter(dd, id, &e) {
                    avertissements_fin
                        .push(format!("Historique des exécutions non mis à jour : {err}"));
                }
            }
        }
        // Avertissements de rotation et d'historique : au journal, après la
        // fin, jamais au rapport (le code de retour est déjà fixé, PLAN §4.4).
        for a in &avertissements_fin {
            journal.avertissement(a);
        }
        // Nouveaux événements après le premier rendu : rendus refaits.
        if journal.evenements().len() > nb_rendus {
            fichiers = journal.rendre().ok().or(fichiers);
        }
        if let Some(f) = fichiers {
            rapport.journal = Some(f.jsonl);
            rapport.journal_html = f.html;
            rapport.journal_texte = f.texte;
        }
        // Journal impossible à écrire, ou disparu pendant l'exécution (jamais
        // cité s'il n'existe pas) : signalé au rapport, comme en v0.4.
        let disparu = rapport
            .journal
            .as_ref()
            .filter(|c| !c.is_file())
            .map(|c| format!("{} a disparu pendant l'exécution", c.display()));
        if let Some(e) = self
            .erreur_ouverture
            .or_else(|| journal.erreur_ecriture().map(str::to_string))
            .or(disparu)
        {
            rapport.journal = None;
            rapport
                .avertissements
                .push(format!("Écriture du journal impossible : {e}"));
        }
        match erreur {
            Some(e) => Err(e),
            None => Ok(rapport),
        }
    }
}

/// Dossier des journaux : `[journal] dossier` s'il est renseigné (absolu, ou
/// relatif au dossier du fichier profil, sinon au dossier fourni), sinon
/// `dossier_journaux`. Sous confinement (serveur MCP), un dossier qui sort de
/// la racine est ignoré, avec un avertissement.
fn dossier_des_journaux(
    profil: &Profil,
    dossier_journaux: &Path,
    o: &OptionsLancement,
) -> (PathBuf, Option<String>) {
    let d = profil.journal.dossier.trim();
    if d.is_empty() {
        return (dossier_journaux.to_path_buf(), None);
    }
    let brut = Path::new(d);
    let base = profil
        .chemin_fichier
        .as_deref()
        .and_then(Path::parent)
        .or_else(|| dossier_journaux.parent())
        .unwrap_or(dossier_journaux);
    let choisi = if brut.is_absolute() {
        brut.to_path_buf()
    } else {
        base.join(brut)
    };
    if let Some(racine) = &o.confinement {
        let remonte = choisi.components().any(|c| c == Component::ParentDir);
        if remonte || !choisi.starts_with(racine) || hors_confinement(&choisi, o) {
            return (
                dossier_journaux.to_path_buf(),
                Some(format!(
                    "journal.dossier ignoré : hors du dossier autorisé ({d})"
                )),
            );
        }
    }
    (choisi, None)
}

/// Sous confinement, `chemin` sort-il du dossier autorisé, liens RÉSOLUS (sur
/// la partie qui existe) ? Sans confinement : jamais.
fn hors_confinement(chemin: &Path, o: &OptionsLancement) -> bool {
    o.confinement
        .as_deref()
        .is_some_and(|racine| !est_confine(chemin, racine))
}

/// `chemin`, liens résolus sur sa partie existante, est-il dans `racine` ?
pub fn est_confine(chemin: &Path, racine: &Path) -> bool {
    est_sous(
        &chemin_absolu_normalise(chemin),
        &chemin_absolu_normalise(racine),
    )
}

/// Fichier d'historique du profil, s'il est identifié.
fn fichier_historique(profil: &Profil, dossier_donnees: Option<&Path>) -> Vec<PathBuf> {
    match (profil.id.as_deref(), dossier_donnees) {
        (Some(id), Some(dd)) => historique::chemin(dd, id).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Contrôle de l'échéance (`duree_max`) et de l'annulation : message
/// d'abandon si l'exécution doit s'arrêter. Appelé avant le scan ; les scans
/// et les exécuteurs font le même contrôle par [`Interruption`].
pub(crate) fn interruption(o: &OptionsLancement) -> Option<String> {
    Interruption::depuis_options(o).verifier()
}

/// Corps de l'exécution (v0.4 inchangé) : variables, cohérence, programme
/// « avant », connexions, préparation et exécution, programme « après ».
/// Les lignes de début et de fin du journal sont écrites par l'appelant.
fn executer_profil(
    profil: &Profil,
    simulation: bool,
    o: &OptionsLancement,
    journal: &mut Journal,
) -> Result<Rapport> {
    // Variables, cohérence, autorisations et élévation : avant le programme
    // « avant » (qui ne s'exécute jamais si le profil est refusé).
    let ctx = Contexte::depuis_profil(profil);
    let profil_dev = developper_profil_verifie(profil, &ctx)?;
    verifier_profil(&profil_dev, o)?;

    // Échéance déjà dépassée ou annulation demandée : rien n'est lancé.
    if let Some(msg) = interruption(o) {
        return Ok(Rapport {
            abandon: Some(msg),
            simulation,
            ..Rapport::default()
        });
    }

    // Programme « avant » : avant tout accès aux dossiers (il peut les monter).
    let mut avertissements_avant = Vec::new();
    let mut abandon_avant = None;
    if let Some(p) = &profil_dev.programme_avant {
        match programmes::executer_avant(p, simulation, journal) {
            DecisionAvant::Continuer(avert) => avertissements_avant.extend(avert),
            DecisionAvant::Abandonner(msg) => abandon_avant = Some(msg),
        }
    }

    let mut session = Session::locale(&profil_dev);
    let mut rapport = match abandon_avant {
        Some(msg) => Rapport {
            abandon: Some(msg),
            simulation,
            ..Rapport::default()
        },
        None => {
            // Connexions réseau : avant tout accès aux dossiers.
            session.connexions =
                reseau::connecter_profil(&profil_dev, o.coffre.as_deref(), o, journal)?;
            match preparer_et_executer(profil, &profil_dev, simulation, journal, o, &mut session) {
                // Interruption non convertie plus bas (filet) : abandon, code 3.
                Err(Erreur::Interrompue(msg)) => {
                    journal.erreur(&msg);
                    Rapport {
                        abandon: Some(msg),
                        simulation,
                        ..Rapport::default()
                    }
                }
                autre => autre?,
            }
        }
    };
    rapport.avertissements.extend(avertissements_avant);
    // Les instantanés sont libérés avant le programme « après ».
    session.liberer_instantanes(&profil_dev);
    // Programme « après » (exécution, échec ou abandon).
    let ctx_apres = ctx
        .avec_supplementaire(
            "PROFILEFAILED",
            if rapport.abandon.is_some() || !rapport.erreurs.is_empty() {
                "1"
            } else {
                "0"
            },
        )
        .avec_supplementaire("RUNRESULT", programmes::resultat_execution(&rapport));
    match developper_profil_verifie(profil, &ctx_apres) {
        Ok(dev) => {
            if let Some(p) = &dev.programme_apres {
                let avert = programmes::executer_apres(p, simulation, &rapport, journal);
                rapport.avertissements.extend(avert);
            }
        }
        Err(e) => {
            let msg = format!("Programme « après » non exécuté : {e}");
            journal.avertissement(&msg);
            rapport.avertissements.push(msg);
        }
    }
    // Déconnexion réseau (connexions créées ici), après le programme « après ».
    drop(session);
    Ok(rapport)
}

/// Contrôles du profil développé, avant tout effet : cohérence des options,
/// instantanés autorisés, élévation du processus.
fn verifier_profil(profil: &Profil, o: &OptionsLancement) -> Result<()> {
    profil.verifier_coherence()?;
    // Côtés distants (v0.4) : client présent, hôtes autorisés, secrets cités.
    verifier_contexte_distant(profil, o)?;
    // Sections réseau et secrets cités : refusés ici, avant le programme « avant ».
    reseau::verifier_connexions(profil, o.coffre.as_deref(), o)?;
    if !o.autoriser_vss && profil.verrous.vss != ModeVss::Non {
        return Err(Erreur::Profil(
            "les instantanés VSS ne sont pas autorisés dans ce contexte \
             (verrous.vss doit valoir « non »)"
                .into(),
        ));
    }
    elevation::verifier(profil)
}

/// Contrôles des côtés distants SANS réseau (v0.4), avant le programme
/// « avant » : une fabrique est injectée, chaque URL est autorisée (serveur MCP)
/// et les secrets cités (`identifiant`, `phrase_cle`) existent dans le coffre.
/// Sans côté distant, ne fait rien.
fn verifier_contexte_distant(profil: &Profil, o: &OptionsLancement) -> Result<()> {
    for c in [CoteProfil::Gauche, CoteProfil::Droite] {
        let Racine::Distante(cible) = profil.racine(c)? else {
            continue;
        };
        let nom = c.nom();
        if o.distant.is_none() {
            return Err(Erreur::Distant(format!(
                "« {nom} » est un emplacement distant ({}), mais ce programme n'a pas de client \
                 distant",
                cible.description()
            )));
        }
        if let Some(autorises) = &o.hotes_autorises {
            if !cible_autorisee(&cible, autorises) {
                return Err(Erreur::Distant(format!(
                    "emplacement distant non autorisé : {} (option --hote-distant, ou serveurs \
                     de test démarrés)",
                    cible.description()
                )));
            }
        }
        let options = profil.options_distant(c);
        for (cle, secret) in [
            ("identifiant", &options.identifiant),
            ("phrase_cle", &options.phrase_cle),
        ] {
            if secret.trim().is_empty() {
                continue;
            }
            let coffre = o.coffre.as_deref().ok_or_else(|| {
                Erreur::Secret(format!(
                    "distant.{nom}.{cle} cite le secret « {secret} », mais aucun coffre de \
                     secrets n'est disponible"
                ))
            })?;
            let s = coffre.lire(secret)?;
            if cle == "identifiant" && s.utilisateur().trim().is_empty() {
                return Err(Erreur::Secret(format!(
                    "le secret « {secret} » n'a pas d'identifiant utilisateur (nécessaire pour \
                     la connexion à {})",
                    cible.description()
                )));
            }
        }
    }
    Ok(())
}

/// Scan des deux côtés : la gauche depuis `racine_gauche`, la droite depuis
/// `racine_droite` ou, si `destination` est fournie (archive), depuis son
/// listing. Combine ensuite les deux scans.
fn scanner_cotes(
    profil: &Profil,
    racine_gauche: &Path,
    racine_droite: &Path,
    destination: Option<&mut Box<dyn Emplacement>>,
    confinement: Option<&Path>,
) -> Result<(CarteEntrees, CarteEntrees, Vec<String>)> {
    let filtre = Filtre::depuis_profil(profil)?;
    // Privilèges de lecture de la sécurité : tenus pendant les deux scans.
    let _privileges = OptionsScan::privileges(profil);
    let sg = scanner_avec(
        racine_gauche,
        &OptionsScan::depuis_profil(profil, &filtre, profil.versions.gauche, confinement),
    )?;
    let sd = match destination {
        Some(dest) => dest.lister(&filtre)?,
        None => scanner_avec(
            racine_droite,
            &OptionsScan::depuis_profil(profil, &filtre, profil.versions.droite, confinement)
                .destination(),
        )?,
    };
    Ok(combiner_scans(profil, sg, sd))
}

/// Calcule le plan d'un profil SANS rien modifier ni créer d'instantané VSS
/// (CLI `plan`, outil MCP `syncrust_plan`). Développe les variables, vérifie la
/// cohérence du profil, connecte les partages réseau le temps du calcul et lit
/// l'état de base (une erreur de lecture est renvoyée).
///
/// Renvoie le plan et les avertissements du scan (noms réservés, liens ignorés…) ;
/// les avertissements du plan sont dans `Plan::avertissements`.
pub fn calculer_plan(p: &Profil, o: &OptionsLancement) -> Result<(Plan, Vec<String>)> {
    let mut profil = developper_profil_verifie(p, &Contexte::depuis_profil(p))?;
    // Mêmes fichiers écartés que l'exécution (journaux au dossier par défaut).
    profil.en_usage = EnUsage {
        journaux: p
            .chemin_fichier
            .as_deref()
            .map(|c| dossier_journaux_profil(p, c)),
        fichiers: fichier_historique(p, dossier_donnees(o).as_deref()),
    };
    profil.verifier_coherence()?;
    valider_exclusions_versions(&profil)?;
    if profil.est_distant() {
        return calculer_plan_distant(p, &profil, o);
    }
    // Même refus que l'exécution : pas de plan vide trompeur.
    if !profil.gauche.is_dir() {
        return Err(Erreur::Profil(format!(
            "le dossier de gauche n'existe pas : {}",
            profil.gauche.display()
        )));
    }
    let mut journal = Journal::new();
    let _connexions = reseau::connecter_profil(&profil, o.coffre.as_deref(), o, &mut journal)?;
    let mut destination = compression::ouvrir_destination(&profil, o.coffre.as_deref())?;
    let (gauche, droite, avertissements) = scanner_cotes(
        &profil,
        &profil.gauche,
        &profil.droite,
        destination.as_mut(),
        o.confinement.as_deref(),
    )?;
    let base = Etat::charger(&profil)?;
    let plan = planifier(&profil, &gauche, &droite, base.as_ref());
    // Champs inconnus du profil : en tête des avertissements.
    let mut tous: Vec<String> = p
        .champs_inconnus
        .iter()
        .map(|c| message_champ_inconnu(c))
        .collect();
    tous.extend(avertissements);
    Ok((plan, tous))
}

/// `profil_brut` sert au compteur `%AUTOINC%` ; `profil` est le profil développé
/// (même contexte que le programme « avant »).
fn preparer_et_executer(
    profil_brut: &Profil,
    profil: &Profil,
    simulation: bool,
    journal: &mut Journal,
    o: &OptionsLancement,
    session: &mut Session,
) -> Result<Rapport> {
    // v0.4 : un côté distant emprunte la branche générique ; le chemin disque
    // → disque ci-dessous est celui de la v0.3, inchangé.
    if profil.est_distant() {
        return preparer_et_executer_distant(profil_brut, profil, simulation, journal, o, session);
    }
    // Les exclusions de versions suivent les mêmes règles que les exclusions :
    // un motif invalide ou qui exclurait tout est une erreur, pas un oubli silencieux.
    valider_exclusions_versions(profil)?;
    // Motifs v0.1 de type chemin (`docs/old`) : signalés dans le journal seulement
    // (pas dans le rapport : ce n'est pas une erreur d'exécution).
    for a in avertissements_barre_oblique(profil) {
        journal.avertissement(&a);
    }
    journal.info(&format!("Gauche : {}", profil.gauche.display()));
    journal.info(&format!("Droite : {}", profil.droite.display()));
    if !profil.gauche.is_dir() {
        return Err(Erreur::Profil(format!(
            "le dossier de gauche n'existe pas : {}",
            profil.gauche.display()
        )));
    }
    // Avant toute création de dossier, même si la droite n'existe pas encore.
    verifier_dossiers_distincts(profil)?;
    // Destination qui n'est pas un dossier ordinaire (archive ZIP) : ouverte
    // (secrets, mot de passe) et filtre validé avant de créer le dossier droit,
    // pour qu'un échec ne laisse aucun dossier derrière lui.
    let mut destination = compression::ouvrir_destination(profil, o.coffre.as_deref())?;
    Filtre::depuis_profil(profil)?;
    if !profil.droite.exists() && !simulation {
        fs::create_dir_all(&profil.droite).map_err(|e| Erreur::io(&profil.droite, e))?;
    }
    if let Some(d) = &destination {
        journal.info(&format!("Destination : {}", d.description()));
    }

    let mut avertissements = Vec::new();
    // Instantanés VSS (mode « toujours » ; jamais en simulation) : la gauche est
    // lue dans l'instantané. La droite n'est lue dans l'instantané qu'en
    // synchro ; en sauvegarde et miroir elle est la destination, lue en direct.
    session.instantanes = Instantanes::preparer(profil, simulation, o, journal);
    // VSS « toujours » qui n'a pas pu être activé : avertissement du rapport
    // (code de retour 1), en plus du journal. Pas en `si_verrouille`.
    avertissements.extend(
        session
            .instantanes
            .avertissements_demarrage()
            .iter()
            .cloned(),
    );
    session.racine_lecture_gauche = session.instantanes.racine_lecture(&profil.gauche);
    session.racine_lecture_droite = if profil.mode == Mode::Synchro {
        session.instantanes.racine_lecture(&profil.droite)
    } else {
        profil.droite.clone()
    };
    // Sécurité NTFS : privilèges, système de fichiers capable d'ACL.
    session.securite = securite::preparer(profil, simulation);
    for a in &session.securite.avertissements {
        journal.avertissement(a);
        avertissements.push(a.clone());
    }

    // Échéance et annulation : contrôlées entre deux dossiers du scan, puis
    // avant chaque action de l'exécuteur.
    let interruption = Interruption::depuis_options(o);
    let scan = {
        let _portee = interruption.activer();
        scanner_cotes(
            profil,
            &session.racine_lecture_gauche,
            &session.racine_lecture_droite,
            destination.as_mut(),
            o.confinement.as_deref(),
        )
    };
    let (gauche, droite, reserves) = match scan {
        Err(Erreur::Interrompue(msg)) => {
            journal.erreur(&msg);
            if let Some(d) = destination.as_mut() {
                d.abandonner();
            }
            incrementer_compteur(profil_brut, simulation, true, journal);
            return Ok(Rapport {
                abandon: Some(msg),
                simulation,
                avertissements,
                ..Rapport::default()
            });
        }
        autre => autre?,
    };
    for r in &reserves {
        journal.avertissement(r);
    }
    journal.info(&format!(
        "Éléments analysés : {} à gauche, {} à droite",
        gauche.len(),
        droite.len()
    ));

    let base = if profil.mode == Mode::Synchro {
        match Etat::charger(profil) {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("État de base illisible, traité comme première exécution : {e}");
                journal.avertissement(&msg);
                avertissements.push(msg);
                None
            }
        }
    } else {
        None
    };
    if profil.mode == Mode::Synchro && crate::etat::chemin_etat(profil).is_none() {
        let msg = "Aucun emplacement d'état de base : les suppressions ne seront jamais propagées";
        journal.avertissement(msg);
        avertissements.push(msg.to_string());
    }

    let plan = planifier(profil, &gauche, &droite, base.as_ref());

    // Garde-fou principal sur le total des deux côtés (une destination dont
    // tout le contenu disparaît sans rien recevoir de la source est bloquée),
    // puis garde-fous optionnels du profil.
    if let Err(abandon) = garde::verifier_tout(profil, &plan, &gauche, &droite) {
        let msg = abandon.to_string();
        journal.erreur(&msg);
        if let Some(d) = destination.as_mut() {
            d.abandonner();
        }
        incrementer_compteur(profil_brut, simulation, true, journal);
        return Ok(Rapport {
            abandon: Some(msg),
            simulation,
            avertissements,
            ..Rapport::default()
        });
    }

    let mut rapport = match destination.as_mut() {
        Some(dest) => {
            let lecteur = LecteurSource::nouveau(&profil.verrous, &session.instantanes);
            executer_vers_emplacement_interruptible(
                profil,
                &plan,
                simulation,
                journal,
                &lecteur,
                dest.as_mut(),
                &interruption,
            )
        }
        None => executer_session_interruptible(
            profil,
            &plan,
            simulation,
            journal,
            session,
            &interruption,
        ),
    };
    rapport.avertissements.extend(avertissements);
    incrementer_compteur(profil_brut, simulation, rapport.abandon.is_some(), journal);
    Ok(rapport)
}

/// Contexte d'ouverture des emplacements distants.
fn contexte_distant<'a>(
    o: &'a OptionsLancement,
    dossier_donnees: Option<&'a Path>,
    simulation: bool,
    plan_seul: bool,
) -> ContexteDistant<'a> {
    ContexteDistant {
        simulation,
        plan_seul,
        coffre: o.coffre.as_deref(),
        dossier_donnees,
        confinement: o.confinement.as_deref(),
    }
}

/// Dossier `data` des données portables (fichier `hotes_connus`).
fn dossier_donnees(o: &OptionsLancement) -> Option<PathBuf> {
    o.dossier_donnees
        .clone()
        .or_else(crate::secrets::dossier_donnees)
}

/// Ce que rapportent les ouvertures des emplacements distants.
#[derive(Default)]
struct BilanOuverture {
    avertissements: Vec<String>,
    cles_memorisees: usize,
}

/// Les deux côtés listés.
struct ScanDistant {
    gauche: CarteEntrees,
    droite: CarteEntrees,
    avertissements: Vec<String>,
    /// Parmi `avertissements`, ceux d'un côté DISTANT (collision de casse, nom
    /// invalide, lien ou élément spécial ignoré, dossier illisible…) : ils
    /// vont aussi au rapport. Ceux d'un côté local restent au journal, comme
    /// pour un profil local.
    a_signaler: Vec<String>,
    mises_de_cote_gauche: Vec<String>,
    mises_de_cote_droite: Vec<String>,
}

/// Ouvre l'emplacement distant d'un côté (connexion, TLS ou clé d'hôte,
/// authentification). `None` pour un côté local. Les avertissements du rapport
/// sont ajoutés à `avertissements`.
fn ouvrir_distant(
    profil: &Profil,
    cote: CoteProfil,
    racine: &Racine,
    o: &OptionsLancement,
    ctx: &ContexteDistant,
    journal: &mut Journal,
    bilan: &mut BilanOuverture,
) -> Result<Option<Box<dyn Emplacement>>> {
    let Racine::Distante(cible) = racine else {
        return Ok(None);
    };
    let fabrique = o.distant.as_ref().ok_or_else(|| {
        Erreur::Distant(format!(
            "aucun client distant pour {} (fabrique absente)",
            cible.description()
        ))
    })?;
    let ouverture = fabrique.ouvrir(cible, &profil.options_distant(cote), ctx, journal)?;
    bilan.avertissements.extend(ouverture.avertissements);
    if ouverture.cle_hote_memorisee {
        bilan.cles_memorisees += 1;
    }
    Ok(Some(ouverture.emplacement))
}

/// Contrôles des côtés locaux d'un profil distant, avant toute création : la
/// gauche locale doit exister (pas de plan vide trompeur).
fn verifier_cotes_locaux(gauche: &Racine) -> Result<()> {
    if let Racine::Locale(g) = gauche {
        if !g.is_dir() {
            return Err(Erreur::Profil(format!(
                "le dossier de gauche n'existe pas : {}",
                g.display()
            )));
        }
    }
    Ok(())
}

/// Côtés distants LUS dont la racine doit exister : la gauche toujours (comme
/// une gauche locale en v0.3), la droite en synchro quand un état de base
/// existe (ses fichiers absents seraient pris pour des suppressions à
/// propager). Une droite absente dans les autres cas est créée à sa première
/// écriture. Même contrôle au plan et à l'exécution. Une racine absente
/// prise pour un dossier vide ferait supprimer toute la droite en miroir.
fn verifier_racines_distantes(
    profil: &Profil,
    gauche: &mut dyn Emplacement,
    droite: &mut dyn Emplacement,
    distants: [bool; 2],
) -> Result<()> {
    let droite_lue = profil.mode == Mode::Synchro && matches!(Etat::charger(profil), Ok(Some(_)));
    let cotes: [(&mut dyn Emplacement, bool, bool, &str); 2] = [
        (gauche, distants[0], true, "gauche"),
        (droite, distants[1], droite_lue, "droite"),
    ];
    for (e, distant, lue, cote) in cotes {
        if !(distant && lue) {
            continue;
        }
        let description = e.description();
        match e.racine_absente() {
            Ok(false) => {}
            Ok(true) => {
                return Err(Erreur::Profil(format!(
                    "le dossier de {cote} n'existe pas : {description}"
                )))
            }
            Err(x) => {
                return Err(Erreur::Distant(format!(
                    "accès au dossier de {cote} {description} impossible : {}",
                    x.message
                )))
            }
        }
    }
    Ok(())
}

/// Éléments de `source` qu'on ne peut pas écrire sous le même nom dans
/// `dest` (voir [`Emplacement::nom_intransposable`]) : clés à écarter des deux
/// côtés (l'élément et l'équivalent listé par `dest`) et avertissements.
fn noms_intransposables(
    source: &crate::scan::ResultatScan,
    dest: &dyn Emplacement,
) -> (Vec<String>, Vec<String>) {
    let mut cles = Vec::new();
    let mut avertissements = Vec::new();
    for e in source.entrees.values() {
        let chemin = e.chemin_relatif.as_str();
        let (dossier, nom) = chemin.rsplit_once('/').unwrap_or(("", chemin));
        if let Some((raison, equivalent)) = dest.nom_intransposable(nom) {
            cles.push(crate::scan::cle(chemin));
            let autre = if dossier.is_empty() {
                equivalent
            } else {
                format!("{dossier}/{equivalent}")
            };
            cles.push(crate::scan::cle(&autre));
            avertissements.push(format!(
                "élément ignoré des deux côtés : {chemin} ({raison})"
            ));
        }
    }
    (cles, avertissements)
}

/// Liste les deux côtés à travers le trait `Emplacement` et substitue les
/// dates connues de la table des dates (lot A), puis combine les scans.
fn scanner_emplacements(
    profil: &Profil,
    gauche: &mut dyn Emplacement,
    droite: &mut dyn Emplacement,
    suivi: &SuiviDistant,
    distants: [bool; 2],
) -> Result<ScanDistant> {
    let filtre = Filtre::depuis_profil(profil)?;
    let mut sg = gauche.lister(&filtre)?;
    let mut sd = droite.lister(&filtre)?;
    suivi.dates.substituer(CoteProfil::Gauche, &mut sg.entrees);
    suivi.dates.substituer(CoteProfil::Droite, &mut sd.entrees);
    // Temporaire d'un transfert interrompu connu du registre de reprise :
    // repris ou supprimé par l'exécution, donc pas « ignoré » (pas d'avertissement).
    sg.reserves
        .retain(|r| !suivi.reprise.est_temporaire_inscrit(CoteProfil::Gauche, r));
    sd.reserves
        .retain(|r| !suivi.reprise.est_temporaire_inscrit(CoteProfil::Droite, r));
    let mises_g = std::mem::take(&mut sg.mises_de_cote);
    let mises_d = std::mem::take(&mut sd.mises_de_cote);
    let mut a_signaler = Vec::new();
    for (scan, distant) in [(&sg, distants[0]), (&sd, distants[1])] {
        if distant {
            a_signaler.extend(scan.avertissements.iter().cloned());
        }
    }
    let nb_scan = a_signaler.len();
    let mut ecartes = Vec::new();
    // Noms d'un côté non transposables de l'autre (traduction des noms) :
    // écartés des deux côtés, avec leur équivalent serveur.
    for (de, vers) in [(&sg, &*droite), (&sd, &*gauche)] {
        let (cles, avertissements) = noms_intransposables(de, vers);
        ecartes.extend(cles);
        a_signaler.extend(avertissements);
    }
    sg.ecartes_attributs.append(&mut ecartes);
    sg.avertissements
        .extend(a_signaler[nb_scan..].iter().cloned());
    let (gauche, droite, avertissements) = combiner_scans(profil, sg, sd);
    Ok(ScanDistant {
        gauche,
        droite,
        avertissements,
        a_signaler,
        mises_de_cote_gauche: mises_g,
        mises_de_cote_droite: mises_d,
    })
}

/// Plan d'un profil distant (`calculer_plan`) : emplacements ouverts en mode
/// « plan seul » (aucune écriture : ni clé d'hôte mémorisée, ni table, ni
/// registre, ni racine créée).
fn calculer_plan_distant(
    brut: &Profil,
    profil: &Profil,
    o: &OptionsLancement,
) -> Result<(Plan, Vec<String>)> {
    verifier_contexte_distant(profil, o)?;
    let rg = profil.racine(CoteProfil::Gauche)?;
    let rd = profil.racine(CoteProfil::Droite)?;
    verifier_cotes_locaux(&rg)?;
    let mut journal = Journal::new();
    let _connexions = reseau::connecter_profil(profil, o.coffre.as_deref(), o, &mut journal)?;
    let donnees = dossier_donnees(o);
    let ctx = contexte_distant(o, donnees.as_deref(), false, true);
    let mut bilan = BilanOuverture::default();
    let dg = ouvrir_distant(
        profil,
        CoteProfil::Gauche,
        &rg,
        o,
        &ctx,
        &mut journal,
        &mut bilan,
    )?;
    let dd = ouvrir_distant(
        profil,
        CoteProfil::Droite,
        &rd,
        o,
        &ctx,
        &mut journal,
        &mut bilan,
    )?;
    let mut gauche = emplacement_du_cote(profil, CoteProfil::Gauche, dg, &rg, &rg, o, None);
    let mut droite = emplacement_du_cote(profil, CoteProfil::Droite, dd, &rd, &rd, o, None);
    let suivi = SuiviDistant {
        dates: crate::distant::dates::TableDates::charger(profil)?,
        ..SuiviDistant::default()
    };
    let distants = [
        matches!(rg, Racine::Distante(_)),
        matches!(rd, Racine::Distante(_)),
    ];
    verifier_racines_distantes(profil, gauche.as_mut(), droite.as_mut(), distants)?;
    let scan = scanner_emplacements(profil, gauche.as_mut(), droite.as_mut(), &suivi, distants)?;
    let (g, d) = (&scan.gauche, &scan.droite);
    let mut avertissements = bilan.avertissements;
    for m in scan
        .mises_de_cote_gauche
        .iter()
        .chain(&scan.mises_de_cote_droite)
    {
        avertissements.push(format!(
            "mise de côté d'une exécution interrompue : {m} (restaurée à la prochaine exécution)"
        ));
    }
    let base = Etat::charger(profil)?;
    let mut comparateur = ComparateurEmplacements {
        gauche: gauche.as_mut(),
        droite: droite.as_mut(),
    };
    let plan = planifier_avec(
        profil,
        g,
        d,
        base.as_ref(),
        crate::plan::maintenant_secondes(),
        &mut comparateur,
    );
    let mut tous: Vec<String> = brut
        .champs_inconnus
        .iter()
        .map(|c| message_champ_inconnu(c))
        .collect();
    tous.extend(avertissements);
    tous.extend(scan.avertissements.iter().cloned());
    Ok((plan, tous))
}

/// Emplacement d'un côté : l'emplacement distant ouvert, ou le dossier local
/// vu comme un emplacement (lot B), avec les réglages de scan de ce côté.
fn emplacement_du_cote<'a>(
    profil: &Profil,
    cote: CoteProfil,
    distant: Option<Box<dyn Emplacement>>,
    racine: &Racine,
    lecture: &Racine,
    o: &OptionsLancement,
    lecteur: Option<(&'a crate::profil::Verrous, &'a Instantanes)>,
) -> Box<dyn Emplacement + 'a> {
    let (r, l) = match (distant, racine, lecture) {
        (Some(e), _, _) => return e,
        (None, Racine::Locale(r), Racine::Locale(l)) => (r.clone(), l.clone()),
        // Impossible : un côté distant a toujours son emplacement ouvert.
        (None, r, _) => (
            PathBuf::from(r.description()),
            PathBuf::from(r.description()),
        ),
    };
    let local = EmplacementLocal::nouveau(r, l).avec_scan(ConfigScanLocal::depuis_profil(
        profil,
        cote,
        o.confinement.as_deref(),
    ));
    match lecteur {
        Some((verrous, instantanes)) => Box::new(local.avec_lecteur(verrous, instantanes)),
        None => Box::new(local),
    }
}

/// Branche distante de [`preparer_et_executer`] (v0.4, `docs/PLAN_v0.4.md`
/// §1.4) : ouverture des emplacements distants AVANT tout accès disque,
/// contrôles des côtés locaux, création de la racine droite (jamais en
/// simulation), instantanés du côté local lu, scan des deux emplacements,
/// plan, garde-fous, exécution générique (lot B), état de base recalculé par
/// une nouvelle liste, table des dates et registre de reprise.
fn preparer_et_executer_distant(
    profil_brut: &Profil,
    profil: &Profil,
    simulation: bool,
    journal: &mut Journal,
    o: &OptionsLancement,
    session: &mut Session,
) -> Result<Rapport> {
    valider_exclusions_versions(profil)?;
    for a in avertissements_barre_oblique(profil) {
        journal.avertissement(&a);
    }
    let rg = profil.racine(CoteProfil::Gauche)?;
    let rd = profil.racine(CoteProfil::Droite)?;
    journal.info(&format!("Gauche : {}", rg.description()));
    journal.info(&format!("Droite : {}", rd.description()));
    Filtre::depuis_profil(profil)?;
    // Contrôle local avant toute connexion : rien ne doit être créé.
    verifier_cotes_locaux(&rg)?;

    let mut bilan = BilanOuverture::default();
    let donnees = dossier_donnees(o);
    let ctx = contexte_distant(o, donnees.as_deref(), simulation, false);
    session.distant_gauche = ouvrir_distant(
        profil,
        CoteProfil::Gauche,
        &rg,
        o,
        &ctx,
        journal,
        &mut bilan,
    )?;
    session.distant_droite = ouvrir_distant(
        profil,
        CoteProfil::Droite,
        &rd,
        o,
        &ctx,
        journal,
        &mut bilan,
    )?;

    let mut avertissements = std::mem::take(&mut bilan.avertissements);

    // Racine droite : créée en exécution réelle seulement (une racine
    // distante absente se liste vide).
    if !simulation {
        match (&rd, session.distant_droite.as_mut()) {
            (Racine::Locale(d), _) => {
                if !d.exists() {
                    fs::create_dir_all(d).map_err(|e| Erreur::io(d, e))?;
                }
            }
            // Racine distante : créée par l'exécuteur juste avant sa première
            // écriture (un garde-fou qui abandonne ne fait ainsi aucun appel
            // d'écriture distant).
            (Racine::Distante(_), _) => {}
        }
    }

    // Instantanés : côté local lu seulement (les URL sont ignorées).
    session.instantanes = Instantanes::preparer(profil, simulation, o, journal);
    avertissements.extend(
        session
            .instantanes
            .avertissements_demarrage()
            .iter()
            .cloned(),
    );
    let lecture = |r: &Racine, lu: bool| match r {
        Racine::Locale(p) if lu => Racine::Locale(session.instantanes.racine_lecture(p)),
        autre => autre.clone(),
    };
    let lg = lecture(&rg, true);
    let ld = lecture(&rd, profil.mode == Mode::Synchro);

    let mut suivi = SuiviDistant {
        dates: crate::distant::dates::TableDates::charger(profil)?,
        reprise: crate::distant::reprise::RegistreReprise::charger(profil)?,
        ..SuiviDistant::default()
    };
    let mut gauche_local = None;
    let mut droite_local = None;
    let gauche: &mut dyn Emplacement = match session.distant_gauche.as_mut() {
        Some(e) => e.as_mut(),
        None => gauche_local
            .insert(emplacement_du_cote(
                profil,
                CoteProfil::Gauche,
                None,
                &rg,
                &lg,
                o,
                Some((&profil.verrous, &session.instantanes)),
            ))
            .as_mut(),
    };
    let droite: &mut dyn Emplacement = match session.distant_droite.as_mut() {
        Some(e) => e.as_mut(),
        None => droite_local
            .insert(emplacement_du_cote(
                profil,
                CoteProfil::Droite,
                None,
                &rd,
                &ld,
                o,
                Some((&profil.verrous, &session.instantanes)),
            ))
            .as_mut(),
    };

    let distants = [
        matches!(rg, Racine::Distante(_)),
        matches!(rd, Racine::Distante(_)),
    ];
    verifier_racines_distantes(profil, &mut *gauche, &mut *droite, distants)?;
    // Échéance et annulation : entre deux dossiers du scan (disque et
    // distant), puis avant chaque action. Le scan qui recalcule l'état après
    // l'exécution n'est pas interruptible (les actions sont déjà faites).
    let interruption = Interruption::depuis_options(o);
    let scan = {
        let _portee = interruption.activer();
        scanner_emplacements(profil, &mut *gauche, &mut *droite, &suivi, distants)
    };
    let ScanDistant {
        gauche: g,
        droite: d,
        avertissements: reserves,
        a_signaler,
        mises_de_cote_gauche: mises_g,
        mises_de_cote_droite: mises_d,
    } = match scan {
        Err(Erreur::Interrompue(msg)) => {
            journal.erreur(&msg);
            incrementer_compteur(profil_brut, simulation, true, journal);
            return Ok(Rapport {
                abandon: Some(msg),
                simulation,
                avertissements,
                cles_hote_memorisees: bilan.cles_memorisees,
                ..Rapport::default()
            });
        }
        autre => autre?,
    };
    for r in &reserves {
        journal.avertissement(r);
    }
    // Éléments d'un serveur ignorés par le scan (collision de casse, nom
    // invalide, lien…) : au rapport aussi, donc au code de retour.
    avertissements.extend(a_signaler);
    // Mises de côté d'une exécution interrompue : restaurées avant toute
    // action (exécution réelle seulement).
    if !simulation {
        avertissements.extend(gauche.restaurer_mises_de_cote(&mises_g, journal));
        avertissements.extend(droite.restaurer_mises_de_cote(&mises_d, journal));
    }
    journal.info(&format!(
        "Éléments analysés : {} à gauche, {} à droite",
        g.len(),
        d.len()
    ));

    let base = if profil.mode == Mode::Synchro {
        match Etat::charger(profil) {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("État de base illisible, traité comme première exécution : {e}");
                journal.avertissement(&msg);
                avertissements.push(msg);
                None
            }
        }
    } else {
        None
    };
    if profil.mode == Mode::Synchro && crate::etat::chemin_etat(profil).is_none() {
        let msg = "Aucun emplacement d'état de base : les suppressions ne seront jamais propagées";
        journal.avertissement(msg);
        avertissements.push(msg.to_string());
    }
    let plan = {
        let mut comparateur = ComparateurEmplacements {
            gauche: &mut *gauche,
            droite: &mut *droite,
        };
        planifier_avec(
            profil,
            &g,
            &d,
            base.as_ref(),
            crate::plan::maintenant_secondes(),
            &mut comparateur,
        )
    };

    if let Err(abandon) = garde::verifier_tout(profil, &plan, &g, &d) {
        let msg = abandon.to_string();
        journal.erreur(&msg);
        incrementer_compteur(profil_brut, simulation, true, journal);
        return Ok(Rapport {
            abandon: Some(msg),
            simulation,
            avertissements,
            cles_hote_memorisees: bilan.cles_memorisees,
            ..Rapport::default()
        });
    }

    suivi.etat = crate::etat::EtatEnCours::nouveau(profil, simulation, base);
    suivi.etat.oublier_absents(&plan);
    let mut rapport = executer_entre_emplacements_interruptible(
        profil,
        &plan,
        simulation,
        journal,
        gauche,
        droite,
        &mut suivi,
        &interruption,
    );
    if !simulation {
        // État de base recalculé par une nouvelle liste des deux
        // emplacements ; après un arrêt ou une erreur, mis à jour pour les
        // seules actions réussies.
        if profil.mode == Mode::Synchro {
            let tout_reussi = rapport.erreurs.is_empty() && rapport.abandon.is_none();
            let erreurs = crate::etat::cloturer(profil, &suivi.etat, tout_reussi, journal, || {
                let s2 = scanner_emplacements(profil, gauche, droite, &suivi, distants)?;
                crate::etat::enregistrer_depuis_cartes(profil, &plan, &s2.gauche, &s2.droite)
            });
            rapport.erreurs.extend(erreurs);
        }
        // Table des dates et registre : enregistrés même après un abandon,
        // pour ce qui a réussi.
        for r in [
            suivi.dates.enregistrer(profil),
            suivi.reprise.enregistrer(profil),
        ] {
            if let Err(e) = r {
                let msg = format!("Suivi distant non enregistré : {e}");
                journal.avertissement(&msg);
                rapport.avertissements.push(msg);
            }
        }
    }
    rapport.cles_hote_memorisees += bilan.cles_memorisees;
    rapport.avertissements.extend(avertissements);
    incrementer_compteur(profil_brut, simulation, rapport.abandon.is_some(), journal);
    Ok(rapport)
}

/// Incrémente `%AUTOINC%` en fin d'exécution ; une erreur n'est qu'un avertissement.
fn incrementer_compteur(profil: &Profil, simulation: bool, abandon: bool, journal: &mut Journal) {
    if let Err(e) = autoinc_incrementer(profil, simulation, abandon) {
        journal.avertissement(&format!("Compteur AUTOINC non mis à jour : {e}"));
    }
}

/// Chemin absolu normalisé, même s'il n'existe pas encore : normalisation
/// lexicale (`.` et `..`), puis le plus long préfixe existant est résolu
/// (liens, casse, `\\?\`) et le reste lui est rajouté.
pub(crate) fn chemin_absolu_normalise(chemin: &Path) -> PathBuf {
    let absolu = std::path::absolute(chemin).unwrap_or_else(|_| chemin.to_path_buf());
    let mut norm = PathBuf::new();
    for c in absolu.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            autre => norm.push(autre.as_os_str()),
        }
    }
    let mut existant = norm.clone();
    let mut reste = Vec::new();
    while !existant.exists() {
        match existant.file_name() {
            Some(n) => reste.push(n.to_os_string()),
            None => break,
        }
        if !existant.pop() {
            break;
        }
    }
    let mut resolu = existant.canonicalize().unwrap_or(existant);
    for n in reste.iter().rev() {
        resolu.push(n);
    }
    resolu
}

/// `chemin` est-il `base` ou situé dessous ? Sous Windows, la casse est ignorée.
fn est_sous(chemin: &Path, base: &Path) -> bool {
    relatif_sous(chemin, base).is_some()
}

/// Clé (relative, en minuscules, séparateur `/`) de `chemin` sous `base` ;
/// vide si c'est `base`, `None` s'il est ailleurs. Chemins déjà normalisés.
pub(crate) fn relatif_sous(chemin: &Path, base: &Path) -> Option<String> {
    let normaliser = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let t = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    t.to_lowercase()
                } else {
                    t
                }
            })
            .collect()
    };
    let (c, b) = (normaliser(chemin), normaliser(base));
    (c.len() >= b.len() && c[..b.len()] == b[..]).then(|| crate::scan::cle(&c[b.len()..].join("/")))
}

/// Refuse un couple de dossiers identiques ou imbriqués, avant toute création
/// de dossier : la droite peut ne pas exister encore (`gauche\sous`).
fn verifier_dossiers_distincts(profil: &Profil) -> Result<()> {
    let g = chemin_absolu_normalise(&profil.gauche);
    let d = chemin_absolu_normalise(&profil.droite);
    if est_sous(&g, &d) || est_sous(&d, &g) {
        return Err(Erreur::Profil(
            "les dossiers gauche et droite sont identiques ou imbriqués".into(),
        ));
    }
    Ok(())
}
