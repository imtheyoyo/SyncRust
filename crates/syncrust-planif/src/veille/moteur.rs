//! Moteur pur de la veille (`docs/PLAN_v0.5.md` §5.4) : machine à états qui
//! reçoit des [`Evenement`]s et rend des [`Decision`]s.
//!
//! Le moteur ne lance rien et ne lit ni l'horloge du système ni le disque :
//! l'horloge est injectée ([`Horloge`]) et l'appelant (le pilote, voir
//! [`super::pilote`]) exécute les décisions. Il est donc testé de façon
//! déterministe avec [`super::HorlogeSimulee`].
//!
//! Règles principales :
//! - **périodique** : échéance = dernière exécution + N min, alignée sur la
//!   fenêtre et les jours ; hors fenêtre : prochaine ouverture ; une échéance
//!   manquée (veille de l'ordinateur) ne donne qu'**une** exécution ;
//! - **fichiers** : délai de calme remis à zéro à chaque événement ;
//!   événements ignorés pendant l'exécution du profil et 2 s après ;
//! - **périphérique** : filtres en ET, volume non prêt ignoré, une seule
//!   exécution par numéro de série dans une fenêtre de 60 s ;
//! - **programme** : `demarrage` à chaque nouvelle instance, `arret` quand la
//!   dernière instance disparaît ; `delai_s` avant de lancer ;
//! - **file d'attente** (`[veille] file_attente`) : vrai, une exécution à la
//!   fois dans l'ordre d'arrivée, au plus une demande en attente par profil ;
//!   faux, profils différents en parallèle et demande pour un profil occupé
//!   ignorée.

use super::filtres::{programme_correspond, volume_correspond, Plage, VolumeArrive};
use super::{
    Decision, Demande, EtatProfilVeille, EtatVeille, Evenement, ExecutionVeille, Horloge,
    ProfilSurveille,
};
use chrono::{DateTime, Duration, Local};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::profil_v05::{
    CotesSurveilles, DeclPeripherique, EvenementProgramme, GenreDeclencheur,
};
use syncrust_core::{CleProfil, CoteProfil, Declenchement, Raccourci, Result};

/// Fenêtre pendant laquelle les événements de fichiers d'un profil qui vient
/// de s'exécuter sont encore ignorés (ses propres écritures).
pub const APRES_EXECUTION_S: i64 = 2;
/// Fenêtre de dédoublonnage des arrivées d'un même volume.
pub const DOUBLON_VOLUME_S: i64 = 60;
/// Nombre d'exécutions gardées dans l'état.
pub const EXECUTIONS_GARDEES: usize = 100;

/// Profil que la veille n'a pas pu charger (TOML illisible, profil refusé) :
/// affiché désactivé, avec son erreur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilInvalide {
    pub chemin: PathBuf,
    pub erreur: String,
}

#[derive(Debug, Clone)]
enum EtatDecl {
    Periodique {
        plage: Plage,
        minutes: u32,
        inactivite_min: u32,
        prochaine: Option<DateTime<Local>>,
        attend_inactivite: bool,
    },
    Fichiers {
        cotes: CotesSurveilles,
        calme_s: u32,
        inactivite_min: u32,
        echeance: Option<DateTime<Local>>,
        cote: Option<CoteProfil>,
        attend_inactivite: bool,
    },
    Peripherique(DeclPeripherique),
    Raccourci {
        id: u32,
        raccourci: Raccourci,
        /// Enregistrement refusé par Windows (déjà pris par un autre programme).
        refuse: Option<String>,
    },
    Programme {
        evenement: EvenementProgramme,
        motif: String,
        delai_s: u32,
        pids: BTreeSet<u32>,
    },
}

impl EtatDecl {
    fn description(&self) -> String {
        match self {
            EtatDecl::Periodique { minutes, .. } => format!("periodique ({minutes} min)"),
            EtatDecl::Fichiers { cotes, .. } => format!(
                "fichiers ({})",
                match cotes {
                    CotesSurveilles::Gauche => "gauche",
                    CotesSurveilles::Droite => "droite",
                    CotesSurveilles::LesDeux => "les_deux",
                }
            ),
            EtatDecl::Peripherique(_) => "peripherique".to_string(),
            EtatDecl::Raccourci {
                raccourci, refuse, ..
            } => match refuse {
                None => format!("raccourci {}", raccourci.normalise()),
                Some(e) => format!("raccourci {} (inactif : {e})", raccourci.normalise()),
            },
            EtatDecl::Programme {
                evenement, motif, ..
            } => format!(
                "programme {} {motif}",
                match evenement {
                    EvenementProgramme::Demarrage => "demarrage",
                    EvenementProgramme::Arret => "arret",
                }
            ),
        }
    }

    fn echeance(&self) -> Option<DateTime<Local>> {
        match self {
            EtatDecl::Periodique {
                prochaine,
                attend_inactivite: false,
                ..
            } => *prochaine,
            EtatDecl::Fichiers {
                echeance,
                attend_inactivite: false,
                ..
            } => *echeance,
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct DeclSuivi {
    etat: EtatDecl,
    interactif: bool,
}

#[derive(Debug, Clone)]
struct Suivi {
    cle: CleProfil,
    chemin: PathBuf,
    nom: String,
    /// Profil chargé (`None` : invalide).
    profil: Option<syncrust_core::Profil>,
    erreur: Option<String>,
    decls: Vec<DeclSuivi>,
    en_cours: bool,
    en_file: Option<Demande>,
    fin_derniere: Option<DateTime<Local>>,
    /// Lancements différés (`delai_s` des périphériques et programmes).
    differes: Vec<(DateTime<Local>, Demande)>,
}

impl Suivi {
    fn actif(&self) -> bool {
        self.erreur.is_none() && self.profil.is_some()
    }
}

/// Moteur pur de la veille.
pub struct MoteurVeille {
    horloge: Arc<dyn Horloge>,
    file_attente: bool,
    profils: Vec<Suivi>,
    /// File d'attente globale (`file_attente = true`), dans l'ordre d'arrivée.
    file: VecDeque<CleProfil>,
    /// Profils retirés au rechargement alors qu'ils s'exécutaient.
    retires_en_cours: BTreeSet<CleProfil>,
    /// Dernière inactivité reçue (secondes) et instant de réception.
    inactivite: Option<(u64, DateTime<Local>)>,
    /// Dernière arrivée prête de chaque volume (numéro de série ou lettre).
    volumes_vus: BTreeMap<String, DateTime<Local>>,
    executions: VecDeque<ExecutionVeille>,
    prochain_id: u32,
}

impl std::fmt::Debug for MoteurVeille {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MoteurVeille")
            .field("profils", &self.profils.len())
            .field("file_attente", &self.file_attente)
            .finish()
    }
}

impl MoteurVeille {
    /// Moteur pour ces profils. Un profil invalide, ou qui reprend l'`id` ou
    /// un raccourci d'un profil précédent, est désactivé avec une erreur
    /// (visible dans [`MoteurVeille::etat`]) : la veille continue avec les
    /// autres.
    pub fn nouveau(
        config: &ConfigVeille,
        profils: Vec<ProfilSurveille>,
        horloge: Arc<dyn Horloge>,
    ) -> Result<Self> {
        let mut m = MoteurVeille {
            horloge,
            file_attente: config.file_attente,
            profils: Vec::new(),
            file: VecDeque::new(),
            retires_en_cours: BTreeSet::new(),
            inactivite: None,
            volumes_vus: BTreeMap::new(),
            executions: VecDeque::new(),
            prochain_id: 1,
        };
        m.recharger(profils, Vec::new());
        Ok(m)
    }

    /// Change le mode de file d'attente (configuration globale rechargée).
    pub fn definir_file_attente(&mut self, file_attente: bool) {
        self.file_attente = file_attente;
    }

    fn maintenant(&self) -> DateTime<Local> {
        self.horloge.maintenant()
    }

    /// Remplace les profils surveillés. Un profil inchangé garde ses
    /// échéances ; un profil modifié repart de zéro (son exécution en cours
    /// reste suivie). Renvoie les lignes à écrire au journal de la veille.
    pub fn recharger(
        &mut self,
        profils: Vec<ProfilSurveille>,
        invalides: Vec<ProfilInvalide>,
    ) -> Vec<String> {
        let maintenant = self.maintenant();
        let mut anciens: Vec<Suivi> = std::mem::take(&mut self.profils);
        let mut messages = Vec::new();
        let mut nouveaux: Vec<Suivi> = Vec::new();
        let mut raccourcis: BTreeMap<String, String> = BTreeMap::new();
        for ps in profils {
            let ancien = anciens
                .iter()
                .position(|a| a.cle == ps.cle && a.chemin == ps.chemin)
                .map(|i| anciens.remove(i));
            let mut s = match ancien {
                Some(a) if a.profil.as_ref() == Some(&ps.profil) && a.erreur.is_none() => a,
                autre => {
                    let mut s = self.construire(&ps, maintenant);
                    let etait_actif = autre.as_ref().is_some_and(Suivi::actif);
                    if let Some(a) = autre {
                        s.en_cours = a.en_cours;
                        s.en_file = a.en_file;
                        s.fin_derniere = a.fin_derniere;
                    }
                    if etait_actif {
                        if s.erreur.is_none() {
                            messages.push(format!("profil {} modifié : rechargé", s.nom));
                        }
                    } else if s.erreur.is_none() {
                        messages.push(format!(
                            "profil {} chargé ({})",
                            s.nom,
                            descriptions(&s).join(", ")
                        ));
                    }
                    s
                }
            };
            // Doublons d'identifiant ou de raccourci : le profil arrivé en
            // second est désactivé.
            if s.erreur.is_none() {
                if let Some(autre) = nouveaux.iter().find(|n| n.cle == s.cle) {
                    s.erreur = Some(format!(
                        "même identifiant (ou même fichier) que le profil {}",
                        autre.nom
                    ));
                }
            }
            if s.erreur.is_none() {
                for d in &s.decls {
                    if let EtatDecl::Raccourci { raccourci, .. } = &d.etat {
                        if let Some(autre) = raccourcis.get(&raccourci.normalise()) {
                            s.erreur = Some(format!(
                                "raccourci {} déjà utilisé par le profil {autre}",
                                raccourci.normalise()
                            ));
                            break;
                        }
                    }
                }
            }
            if s.erreur.is_none() {
                for d in &s.decls {
                    if let EtatDecl::Raccourci { raccourci, .. } = &d.etat {
                        raccourcis.insert(raccourci.normalise(), s.nom.clone());
                    }
                }
            }
            if let Some(e) = &s.erreur {
                messages.push(format!("profil {} désactivé : {e}", s.nom));
            }
            nouveaux.push(s);
        }
        for inv in invalides {
            let nom = inv
                .chemin
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let cle = CleProfil::depuis_chemin(&inv.chemin);
            let ancien = anciens
                .iter()
                .position(|a| a.chemin == inv.chemin)
                .map(|i| anciens.remove(i));
            messages.push(format!("profil {nom} désactivé : {}", inv.erreur));
            nouveaux.push(Suivi {
                cle: ancien.as_ref().map_or(cle, |a| a.cle.clone()),
                chemin: inv.chemin,
                nom,
                profil: None,
                erreur: Some(inv.erreur),
                decls: Vec::new(),
                en_cours: ancien.as_ref().is_some_and(|a| a.en_cours),
                en_file: None,
                fin_derniere: ancien.and_then(|a| a.fin_derniere),
                differes: Vec::new(),
            });
        }
        for a in anciens {
            messages.push(format!("profil {} retiré de la veille", a.nom));
            if a.en_cours {
                self.retires_en_cours.insert(a.cle);
            }
        }
        messages.retain(|m| !m.is_empty());
        // Un profil désactivé ne reste pas en file.
        for s in nouveaux.iter_mut().filter(|s| !s.actif()) {
            s.en_file = None;
            s.differes.clear();
        }
        let actifs: BTreeSet<CleProfil> = nouveaux
            .iter()
            .filter(|s| s.en_file.is_some())
            .map(|s| s.cle.clone())
            .collect();
        self.file.retain(|c| actifs.contains(c));
        self.profils = nouveaux;
        messages
    }

    fn construire(&mut self, ps: &ProfilSurveille, maintenant: DateTime<Local>) -> Suivi {
        let mut s = Suivi {
            cle: ps.cle.clone(),
            chemin: ps.chemin.clone(),
            nom: ps.profil.nom.clone(),
            profil: Some(ps.profil.clone()),
            erreur: None,
            decls: Vec::new(),
            en_cours: false,
            en_file: None,
            fin_derniere: None,
            differes: Vec::new(),
        };
        if let Err(e) = ps.profil.verifier_v05() {
            s.erreur = Some(e.to_string());
            return s;
        }
        for d in ps.profil.declencheurs.iter().filter(|d| d.actif) {
            let etat = match &d.genre {
                GenreDeclencheur::Periodique(x) => {
                    let plage = match Plage::depuis(&x.fenetre, &x.jours) {
                        Ok(p) => p,
                        Err(e) => {
                            s.erreur = Some(e.to_string());
                            return s;
                        }
                    };
                    let n = Duration::minutes(i64::from(x.toutes_les_min.max(1)));
                    let prochaine = if x.au_demarrage || !plage.admet(&maintenant) {
                        plage.prochaine(maintenant)
                    } else {
                        plage.prochaine(maintenant + n)
                    };
                    EtatDecl::Periodique {
                        plage,
                        minutes: x.toutes_les_min.max(1),
                        inactivite_min: x.inactivite_min,
                        prochaine,
                        attend_inactivite: false,
                    }
                }
                GenreDeclencheur::Fichiers(x) => EtatDecl::Fichiers {
                    cotes: x.cotes,
                    calme_s: x.calme_s.max(2),
                    inactivite_min: x.inactivite_min,
                    echeance: None,
                    cote: None,
                    attend_inactivite: false,
                },
                GenreDeclencheur::Peripherique(x) => EtatDecl::Peripherique(x.clone()),
                GenreDeclencheur::Raccourci(x) => match Raccourci::analyser(&x.touches) {
                    Ok(r) => {
                        let id = self.prochain_id;
                        self.prochain_id += 1;
                        EtatDecl::Raccourci {
                            id,
                            raccourci: r,
                            refuse: None,
                        }
                    }
                    Err(e) => {
                        s.erreur = Some(e.to_string());
                        return s;
                    }
                },
                GenreDeclencheur::Programme(x) => EtatDecl::Programme {
                    evenement: x.evenement,
                    motif: x.nom.clone(),
                    delai_s: x.delai_s,
                    pids: BTreeSet::new(),
                },
            };
            s.decls.push(DeclSuivi {
                etat,
                interactif: d.interactif,
            });
        }
        s
    }

    /// Raccourcis à enregistrer (identifiant, raccourci) : profils actifs,
    /// raccourcis non refusés.
    pub fn raccourcis(&self) -> Vec<(u32, Raccourci)> {
        self.profils
            .iter()
            .filter(|s| s.actif())
            .flat_map(|s| s.decls.iter())
            .filter_map(|d| match &d.etat {
                EtatDecl::Raccourci {
                    id,
                    raccourci,
                    refuse: None,
                } => Some((*id, raccourci.clone())),
                _ => None,
            })
            .collect()
    }

    /// Identifiant du raccourci `touches` (`Ctrl+Alt+S`), s'il est surveillé.
    pub fn id_raccourci(&self, touches: &str) -> Option<u32> {
        let r = Raccourci::analyser(touches).ok()?.normalise();
        self.raccourcis()
            .into_iter()
            .find(|(_, x)| x.normalise() == r)
            .map(|(id, _)| id)
    }

    /// Profils surveillés actifs : (clé, profil, fichier).
    pub fn profils_actifs(&self) -> Vec<(CleProfil, &syncrust_core::Profil, PathBuf)> {
        self.profils
            .iter()
            .filter(|s| s.actif())
            .filter_map(|s| {
                s.profil
                    .as_ref()
                    .map(|p| (s.cle.clone(), p, s.chemin.clone()))
            })
            .collect()
    }

    /// Nom du profil de clé `cle`.
    pub fn nom_profil(&self, cle: &CleProfil) -> Option<String> {
        self.profils
            .iter()
            .find(|s| &s.cle == cle)
            .map(|s| s.nom.clone())
    }

    /// Nombre d'exécutions lancées par la veille et non terminées.
    pub fn en_cours(&self) -> usize {
        self.profils.iter().filter(|s| s.en_cours).count() + self.retires_en_cours.len()
    }

    /// Traite un événement.
    pub fn traiter(&mut self, e: Evenement) -> Vec<Decision> {
        let maintenant = self.maintenant();
        match e {
            Evenement::Tic | Evenement::Reprise => self.echeances(maintenant),
            Evenement::Fichier { profil, cote } => {
                if let Some(s) = self.profils.iter_mut().find(|s| s.cle == profil) {
                    let recent = s.fin_derniere.is_some_and(|f| {
                        maintenant - f < Duration::seconds(APRES_EXECUTION_S) && maintenant >= f
                    });
                    if s.actif() && !s.en_cours && !recent {
                        for d in &mut s.decls {
                            if let EtatDecl::Fichiers {
                                cotes,
                                calme_s,
                                echeance,
                                cote: c,
                                attend_inactivite,
                                ..
                            } = &mut d.etat
                            {
                                let surveille = match cotes {
                                    CotesSurveilles::Gauche => cote == CoteProfil::Gauche,
                                    CotesSurveilles::Droite => cote == CoteProfil::Droite,
                                    CotesSurveilles::LesDeux => true,
                                };
                                if surveille {
                                    *echeance =
                                        Some(maintenant + Duration::seconds(i64::from(*calme_s)));
                                    *attend_inactivite = false;
                                    c.get_or_insert(cote);
                                }
                            }
                        }
                    }
                }
                Vec::new()
            }
            Evenement::Volume {
                lettre,
                etiquette,
                numero_serie,
                pret,
            } => {
                if !pret {
                    return Vec::new();
                }
                let cle_volume = if numero_serie.trim().is_empty() {
                    format!("lettre:{lettre}")
                } else {
                    numero_serie.to_uppercase()
                };
                let doublon = self.volumes_vus.get(&cle_volume).is_some_and(|t| {
                    maintenant >= *t && maintenant - *t < Duration::seconds(DOUBLON_VOLUME_S)
                });
                self.volumes_vus
                    .retain(|_, t| maintenant - *t < Duration::seconds(DOUBLON_VOLUME_S));
                let v = VolumeArrive {
                    lettre: lettre.to_ascii_uppercase(),
                    etiquette: &etiquette,
                    numero_serie: &numero_serie,
                };
                let mut decisions = Vec::new();
                if !doublon {
                    self.volumes_vus.insert(cle_volume, maintenant);
                }
                for s in self.profils.iter_mut().filter(|s| s.actif()) {
                    let mut vu = false;
                    for d in &s.decls {
                        if let EtatDecl::Peripherique(x) = &d.etat {
                            if !vu && volume_correspond(x, &v) {
                                vu = true;
                                if doublon {
                                    decisions.push(Decision::Ignorer {
                                        profil: s.cle.clone(),
                                        raison: format!(
                                            "volume {}: déjà signalé il y a moins de \
                                             {DOUBLON_VOLUME_S} s",
                                            v.lettre
                                        ),
                                    });
                                } else {
                                    let demande = Demande {
                                        profil: s.cle.clone(),
                                        chemin: s.chemin.clone(),
                                        declencheur: Declenchement::Peripherique {
                                            lettre: format!("{}:", v.lettre),
                                        },
                                        interactif: d.interactif,
                                    };
                                    s.differes.push((
                                        maintenant + Duration::seconds(i64::from(x.delai_s)),
                                        demande,
                                    ));
                                }
                            }
                        }
                    }
                }
                decisions.extend(self.echeances(maintenant));
                decisions
            }
            Evenement::Raccourci { id } => {
                let trouve = self.profils.iter().enumerate().find_map(|(i, s)| {
                    if !s.actif() {
                        return None;
                    }
                    s.decls.iter().find_map(|d| match &d.etat {
                        EtatDecl::Raccourci {
                            id: x,
                            raccourci,
                            refuse: None,
                        } if *x == id => Some((i, raccourci.normalise(), d.interactif)),
                        _ => None,
                    })
                });
                match trouve {
                    Some((i, touches, interactif)) => {
                        vec![self.demander(i, Declenchement::Raccourci { touches }, interactif)]
                    }
                    None => Vec::new(),
                }
            }
            Evenement::RaccourciRefuse { id, erreur } => {
                let mut decisions = Vec::new();
                for s in &mut self.profils {
                    for d in &mut s.decls {
                        if let EtatDecl::Raccourci {
                            id: x,
                            raccourci,
                            refuse,
                        } = &mut d.etat
                        {
                            if *x == id {
                                *refuse = Some(erreur.clone());
                                decisions.push(Decision::Ignorer {
                                    profil: s.cle.clone(),
                                    raison: format!(
                                        "raccourci {} inactif : {erreur}",
                                        raccourci.normalise()
                                    ),
                                });
                            }
                        }
                    }
                }
                decisions
            }
            Evenement::ProcessusPresents { processus } => {
                for s in &mut self.profils {
                    for d in &mut s.decls {
                        if let EtatDecl::Programme { motif, pids, .. } = &mut d.etat {
                            for (nom, pid) in &processus {
                                if programme_correspond(motif, nom) {
                                    pids.insert(*pid);
                                }
                            }
                        }
                    }
                }
                Vec::new()
            }
            Evenement::Processus { nom, pid, demarre } => {
                for s in self.profils.iter_mut().filter(|s| s.actif()) {
                    for d in &mut s.decls {
                        if let EtatDecl::Programme {
                            evenement,
                            motif,
                            delai_s,
                            pids,
                        } = &mut d.etat
                        {
                            if !programme_correspond(motif, &nom) {
                                continue;
                            }
                            let lancer = if demarre {
                                let nouveau = pids.insert(pid);
                                nouveau && *evenement == EvenementProgramme::Demarrage
                            } else {
                                pids.remove(&pid);
                                pids.is_empty() && *evenement == EvenementProgramme::Arret
                            };
                            if lancer {
                                let demande = Demande {
                                    profil: s.cle.clone(),
                                    chemin: s.chemin.clone(),
                                    declencheur: Declenchement::Programme {
                                        nom: nom.clone(),
                                        evenement: if demarre { "demarrage" } else { "arret" }
                                            .to_string(),
                                    },
                                    interactif: d.interactif,
                                };
                                s.differes.push((
                                    maintenant + Duration::seconds(i64::from(*delai_s)),
                                    demande,
                                ));
                            }
                        }
                    }
                }
                self.echeances(maintenant)
            }
            Evenement::Inactivite { secondes } => {
                self.inactivite = Some((secondes, maintenant));
                self.echeances(maintenant)
            }
            Evenement::FinExecution {
                profil,
                code,
                journal,
            } => {
                if self.retires_en_cours.remove(&profil) {
                    self.noter_fin(&profil, Some(code), journal, None);
                    return self.lancer_suivants();
                }
                let Some(s) = self.profils.iter_mut().find(|s| s.cle == profil) else {
                    return Vec::new();
                };
                if !s.en_cours {
                    return Vec::new();
                }
                s.en_cours = false;
                s.fin_derniere = Some(maintenant);
                self.noter_fin(&profil, Some(code), journal, None);
                self.lancer_suivants()
            }
            Evenement::Recharger | Evenement::Arret => Vec::new(),
        }
    }

    /// Exécution décidée mais refusée par le pilote (profil déjà en cours
    /// hors de la veille, lancement impossible) : le profil est libéré, sans
    /// la fenêtre « après exécution », et la file avance.
    pub fn refuser(&mut self, profil: &CleProfil, raison: &str) -> Vec<Decision> {
        if let Some(s) = self.profils.iter_mut().find(|s| &s.cle == profil) {
            s.en_cours = false;
        }
        self.retires_en_cours.remove(profil);
        self.noter_fin(profil, None, None, Some(raison.to_string()));
        self.lancer_suivants()
    }

    fn noter_fin(
        &mut self,
        profil: &CleProfil,
        code: Option<i32>,
        journal: Option<String>,
        refus: Option<String>,
    ) {
        let fin = syncrust_core::journal::schema::horodater(&self.maintenant());
        if let Some(x) = self
            .executions
            .iter_mut()
            .rev()
            .find(|x| &x.cle == profil && x.fin.is_none())
        {
            x.fin = Some(fin);
            x.code = code;
            x.journal = journal;
            x.refus = refus;
        }
    }

    /// Inactivité estimée (secondes) : dernière mesure + temps écoulé depuis.
    fn inactif_depuis(&self, maintenant: DateTime<Local>) -> u64 {
        match self.inactivite {
            Some((s, t)) => s + u64::try_from((maintenant - t).num_seconds()).unwrap_or(0),
            None => 0,
        }
    }

    fn echeances(&mut self, maintenant: DateTime<Local>) -> Vec<Decision> {
        let inactif = self.inactif_depuis(maintenant);
        let mut a_lancer: Vec<(usize, Declenchement, bool)> = Vec::new();
        for (i, s) in self.profils.iter_mut().enumerate() {
            if !s.actif() {
                continue;
            }
            for d in &mut s.decls {
                match &mut d.etat {
                    EtatDecl::Periodique {
                        plage,
                        minutes,
                        inactivite_min,
                        prochaine,
                        attend_inactivite,
                    } => {
                        let Some(p) = *prochaine else { continue };
                        if p > maintenant {
                            continue;
                        }
                        if !plage.admet(&maintenant) {
                            // Échéance manquée hors de la fenêtre (veille de
                            // l'ordinateur) : prochaine ouverture.
                            *prochaine = plage.prochaine(maintenant);
                            *attend_inactivite = false;
                            continue;
                        }
                        if inactif < u64::from(*inactivite_min) * 60 {
                            *attend_inactivite = true;
                            continue;
                        }
                        *attend_inactivite = false;
                        // Une seule exécution, même après plusieurs échéances
                        // manquées : la suivante part de maintenant.
                        *prochaine =
                            plage.prochaine(maintenant + Duration::minutes(i64::from(*minutes)));
                        a_lancer.push((i, Declenchement::Periodique, d.interactif));
                    }
                    EtatDecl::Fichiers {
                        inactivite_min,
                        echeance,
                        cote,
                        attend_inactivite,
                        ..
                    } => {
                        let Some(t) = *echeance else { continue };
                        if t > maintenant {
                            continue;
                        }
                        if inactif < u64::from(*inactivite_min) * 60 {
                            *attend_inactivite = true;
                            continue;
                        }
                        *attend_inactivite = false;
                        *echeance = None;
                        let c = cote.take().unwrap_or(CoteProfil::Gauche);
                        a_lancer.push((
                            i,
                            Declenchement::Fichiers {
                                cote: c.nom().to_string(),
                            },
                            d.interactif,
                        ));
                    }
                    _ => {}
                }
            }
            let mut j = 0;
            while j < s.differes.len() {
                if s.differes[j].0 <= maintenant {
                    let (_, dm) = s.differes.remove(j);
                    a_lancer.push((i, dm.declencheur, dm.interactif));
                } else {
                    j += 1;
                }
            }
        }
        a_lancer
            .into_iter()
            .map(|(i, decl, interactif)| self.demander(i, decl, interactif))
            .collect()
    }

    fn demander(&mut self, i: usize, declencheur: Declenchement, interactif: bool) -> Decision {
        let file_attente = self.file_attente;
        let autre_en_cours =
            self.profils.iter().any(|s| s.en_cours) || !self.retires_en_cours.is_empty();
        let file_non_vide = !self.file.is_empty();
        let s = &mut self.profils[i];
        let d = Demande {
            profil: s.cle.clone(),
            chemin: s.chemin.clone(),
            declencheur,
            interactif,
        };
        if s.en_cours && !file_attente {
            return Decision::Ignorer {
                profil: d.profil,
                raison: format!(
                    "{} : {}",
                    d.declencheur.vers_argument(),
                    syncrust_core::exclusion::MESSAGE_OCCUPE
                ),
            };
        }
        if file_attente && (s.en_cours || autre_en_cours || file_non_vide) {
            if s.en_file.is_some() {
                return Decision::Ignorer {
                    profil: d.profil,
                    raison: format!(
                        "{} : une demande est déjà en file pour ce profil",
                        d.declencheur.vers_argument()
                    ),
                };
            }
            s.en_file = Some(d.clone());
            self.file.push_back(d.profil.clone());
            return Decision::MettreEnFile(d);
        }
        self.marquer_lance(i, &d);
        Decision::Lancer(d)
    }

    fn marquer_lance(&mut self, i: usize, d: &Demande) {
        let debut = syncrust_core::journal::schema::horodater(&self.maintenant());
        let s = &mut self.profils[i];
        s.en_cours = true;
        self.executions.push_back(ExecutionVeille {
            cle: s.cle.clone(),
            profil: s.nom.clone(),
            declencheur: d.declencheur.vers_argument(),
            debut,
            fin: None,
            code: None,
            journal: None,
            refus: None,
        });
        while self.executions.len() > EXECUTIONS_GARDEES {
            self.executions.pop_front();
        }
    }

    fn lancer_suivants(&mut self) -> Vec<Decision> {
        let mut decisions = Vec::new();
        if !self.file_attente {
            return decisions;
        }
        while self.en_cours() == 0 {
            let Some(cle) = self.file.pop_front() else {
                break;
            };
            let Some(i) = self.profils.iter().position(|s| s.cle == cle) else {
                continue;
            };
            let Some(d) = self.profils[i].en_file.take() else {
                continue;
            };
            if !self.profils[i].actif() {
                continue;
            }
            self.marquer_lance(i, &d);
            decisions.push(Decision::Lancer(d));
        }
        decisions
    }

    /// Prochaine échéance (réveil de la boucle) : déclencheurs périodiques,
    /// délais de calme, lancements différés.
    pub fn prochaine_echeance(&self) -> Option<DateTime<Local>> {
        self.profils
            .iter()
            .filter(|s| s.actif())
            .flat_map(|s| {
                s.decls
                    .iter()
                    .filter_map(|d| d.etat.echeance())
                    .chain(s.differes.iter().map(|(t, _)| *t))
            })
            .min()
    }

    /// État courant.
    pub fn etat(&self) -> EtatVeille {
        let h = |t: DateTime<Local>| syncrust_core::journal::schema::horodater(&t);
        EtatVeille {
            profils: self
                .profils
                .iter()
                .map(|s| EtatProfilVeille {
                    nom: s.nom.clone(),
                    chemin: s.chemin.to_string_lossy().into_owned(),
                    actif: s.actif(),
                    erreur: s.erreur.clone(),
                    declencheurs: descriptions(s),
                    prochaine_echeance: s
                        .decls
                        .iter()
                        .filter_map(|d| d.etat.echeance())
                        .chain(s.differes.iter().map(|(t, _)| *t))
                        .min()
                        .map(h),
                    en_cours: s.en_cours,
                    en_file: s.en_file.is_some(),
                })
                .collect(),
            prochaine_echeance: self.prochaine_echeance().map(h),
            file: self
                .file
                .iter()
                .filter_map(|c| self.profils.iter().find(|s| &s.cle == c))
                .map(|s| s.nom.clone())
                .collect(),
            executions: self.executions.iter().cloned().collect(),
        }
    }
}

fn descriptions(s: &Suivi) -> Vec<String> {
    s.decls.iter().map(|d| d.etat.description()).collect()
}
