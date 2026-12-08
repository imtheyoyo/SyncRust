//! Fonction de haut niveau : scan, plan, garde, exécution, état et journal.

use crate::compression;
use crate::elevation;
use crate::emplacement::{executer_vers_emplacement, Emplacement};
use crate::erreur::{Erreur, Result};
use crate::etat::Etat;
use crate::executer::{executer_session, Rapport};
use crate::filtre::{avertissements_barre_oblique, Filtre};
use crate::garde;
use crate::journal::{horodatage_compact_maintenant, Journal};
use crate::plan::{planifier, Plan};
use crate::profil::{message_champ_inconnu, Mode, ModeVss, Profil};
use crate::programmes::{self, DecisionAvant};
use crate::reseau;
use crate::scan::{
    combiner_scans, scanner_avec, valider_exclusions_versions, CarteEntrees, OptionsScan,
};
use crate::securite;
use crate::session::{OptionsLancement, Session};
use crate::variables::{autoinc_incrementer, developper_profil_verifie, Contexte};
use crate::verrous::LecteurSource;
use crate::vss::Instantanes;
use std::fs;
use std::path::{Component, Path, PathBuf};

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
/// dans `dossier_journaux`, même en simulation, sous un nom unique.
///
/// Enchaînement (voir `docs/ARCHITECTURE.md`) : journal « Début », variables et
/// cohérence du profil, élévation, programme « avant », connexions réseau,
/// contrôle des dossiers, instantanés VSS, sécurité, scans, plan, garde-fous,
/// exécution, état et `%AUTOINC%`, libération des instantanés, programme
/// « après », déconnexion, journal.
pub fn lancer_avec_options(
    profil: &Profil,
    simulation: bool,
    dossier_journaux: &Path,
    o: &OptionsLancement,
) -> Result<Rapport> {
    let mut journal = Journal::new().avec_verbeux(o.verbeux);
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

    // Nom du journal : horodatage du début, suffixe en cas de collision.
    let nom_journal = Nommage {
        dossier: dossier_journaux,
        base: profil.nom_fichier(),
        horodatage: horodatage_compact_maintenant(),
    };

    // Variables, cohérence, autorisations et élévation : avant le programme
    // « avant » (qui ne s'exécute jamais si le profil est refusé).
    let ctx = Contexte::depuis_profil(profil);
    let profil_dev = match developper_profil_verifie(profil, &ctx) {
        Ok(p) => p,
        Err(e) => return Err(echec(&mut journal, &nom_journal, e)),
    };
    if let Err(e) = verifier_profil(&profil_dev, o) {
        return Err(echec(&mut journal, &nom_journal, e));
    }

    // Programme « avant » : avant tout accès aux dossiers (il peut les monter).
    let mut avertissements_avant = Vec::new();
    let mut abandon_avant = None;
    if let Some(p) = &profil_dev.programme_avant {
        match programmes::executer_avant(p, simulation, &mut journal) {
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
            let connexions =
                reseau::connecter_profil(&profil_dev, o.coffre.as_deref(), o, &mut journal);
            match connexions {
                Ok(c) => session.connexions = c,
                Err(e) => return Err(echec(&mut journal, &nom_journal, e)),
            }
            match preparer_et_executer(
                profil,
                &profil_dev,
                simulation,
                &mut journal,
                o,
                &mut session,
            ) {
                Ok(r) => r,
                Err(e) => return Err(echec(&mut journal, &nom_journal, e)),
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
                let avert = programmes::executer_apres(p, simulation, &rapport, &mut journal);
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
    journal.info("Fin");
    match nom_journal.ecrire(&journal) {
        Ok(chemin) => rapport.journal = Some(chemin),
        Err(e) => rapport
            .avertissements
            .push(format!("Écriture du journal impossible : {e}")),
    }
    Ok(rapport)
}

/// Où et sous quel nom écrire le journal.
struct Nommage<'a> {
    dossier: &'a Path,
    base: String,
    horodatage: String,
}

impl Nommage<'_> {
    fn ecrire(&self, journal: &Journal) -> std::io::Result<PathBuf> {
        journal.ecrire_fichier_unique_horodate(self.dossier, &self.base, &self.horodatage)
    }
}

/// Contrôles du profil développé, avant tout effet : cohérence des options,
/// instantanés autorisés, élévation du processus.
fn verifier_profil(profil: &Profil, o: &OptionsLancement) -> Result<()> {
    profil.verifier_coherence()?;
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

/// Écrit l'erreur dans le journal (écriture au mieux) puis la rend à l'appelant.
fn echec(journal: &mut Journal, nom: &Nommage, e: Erreur) -> Erreur {
    journal.erreur(&e.to_string());
    journal.info("Fin (échec)");
    let _ = nom.ecrire(journal);
    e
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
    let profil = developper_profil_verifie(p, &Contexte::depuis_profil(p))?;
    profil.verifier_coherence()?;
    valider_exclusions_versions(&profil)?;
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

    let (gauche, droite, reserves) = scanner_cotes(
        profil,
        &session.racine_lecture_gauche,
        &session.racine_lecture_droite,
        destination.as_mut(),
        o.confinement.as_deref(),
    )?;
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
            executer_vers_emplacement(profil, &plan, simulation, journal, &lecteur, dest.as_mut())
        }
        None => executer_session(profil, &plan, simulation, journal, session),
    };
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
fn chemin_absolu_normalise(chemin: &Path) -> PathBuf {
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
    c.len() >= b.len() && c[..b.len()] == b[..]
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
