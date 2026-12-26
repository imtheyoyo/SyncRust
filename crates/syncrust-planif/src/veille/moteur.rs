//! Moteur pur de la veille (`docs/PLAN_v0.5.md` §5.4) : machine à états qui
//! reçoit des [`Evenement`]s et rend des [`Decision`]s.
//!
//! Le moteur ne lance rien et ne lit ni l'horloge du système ni le disque
//! (sauf pour développer les variables `%NOM%` des deux côtés d'un profil à
//! l'arrivée d'un volume) : l'horloge est injectée ([`Horloge`]) et l'appelant (le pilote, voir
//! [`super::pilote`]) exécute les décisions. Il est donc testé de façon
//! déterministe avec [`super::HorlogeSimulee`].
//!
//! Règles principales :
//! - **périodique** : échéance = dernière exécution + N min, alignée sur la
//!   fenêtre et les jours ; hors fenêtre : prochaine ouverture ; une échéance
//!   manquée (veille de l'ordinateur) ne donne qu'**une** exécution ;
//! - **fichiers** : délai de calme remis à zéro à chaque événement, mais
//!   l'attente totale est plafonnée ([`attente_max`]) : un fichier écrit en
//!   continu ne bloque pas la sauvegarde. Un événement reçu pendant
//!   l'exécution du profil (ou 2 s après) n'est ignoré que sur un côté que le
//!   mode écrit seul (droite en sauvegarde et miroir) ; sinon il est
//!   **mémorisé** et donne un passage de contrôle après la fin. Un contrôle
//!   qui ne change rien ne produit aucun événement : la chaîne s'arrête ;
//!   sinon les contrôles successifs sont de plus en plus espacés
//!   ([`delai_controle`]) ;
//! - **périphérique** : filtres en ET, volume non prêt ignoré, une seule
//!   exécution par numéro de série dans une fenêtre de 60 s ; refusé si les
//!   côtés du profil sont sur d'autres lecteurs que celui qui arrive ;
//! - **programme** : `demarrage` à chaque nouvelle instance, `arret` quand la
//!   dernière instance disparaît ; `delai_s` avant de lancer ;
//! - **file d'attente** (`[veille] file_attente`) : vrai, une exécution à la
//!   fois dans l'ordre d'arrivée, au plus une demande en attente par profil ;
//!   faux, profils différents en parallèle ;
//! - **refus** (profil occupé hors de la veille, lancement impossible) : la
//!   demande est reprogrammée, sauf un raccourci clavier (l'utilisateur est
//!   prévenu et peut le refaire).

use super::filtres::{programme_correspond, refus_volume, volume_correspond, Plage, VolumeArrive};
use super::volumes::volume_designe;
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
use syncrust_core::{CleProfil, CoteProfil, Declenchement, Mode, Raccourci, Result};

/// Fenêtre pendant laquelle les événements de fichiers d'un profil qui vient
/// de s'exécuter sont encore ignorés (ses propres écritures).
pub const APRES_EXECUTION_S: i64 = 2;
/// Fenêtre de dédoublonnage des arrivées d'un même volume.
pub const DOUBLON_VOLUME_S: i64 = 60;
/// Espacement maximal des contrôles successifs et plancher de l'attente
/// maximale de calme (secondes).
const CONTROLE_MAX_S: i64 = 3600;
const ATTENTE_MIN_S: i64 = 60;
/// Premier délai avant un nouvel essai après un refus, puis maximum (secondes).
pub const REESSAI_S: i64 = 60;
pub const REESSAI_MAX_S: i64 = 900;
/// Nombre d'exécutions gardées dans l'état.
pub const EXECUTIONS_GARDEES: usize = 100;

/// Profil que la veille n'a pas pu charger (TOML illisible, profil refusé) :
/// affiché désactivé, avec son erreur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilInvalide {
    pub chemin: PathBuf,
    pub erreur: String,
}

/// Attente maximale entre le premier changement et le lancement, quand les
/// changements ne s'arrêtent pas : 10 délais de calme, au moins une minute.
pub fn attente_max(calme_s: u32) -> Duration {
    Duration::seconds((i64::from(calme_s) * 10).max(ATTENTE_MIN_S))
}

/// Délai du n-ième passage de contrôle consécutif (1 : le délai de calme),
/// doublé à chaque fois, une heure au plus.
pub fn delai_controle(calme_s: u32, n: u32) -> Duration {
    let calme = i64::from(calme_s);
    let d = calme.saturating_mul(1 << n.saturating_sub(1).min(20));
    Duration::seconds(d.min(CONTROLE_MAX_S.max(calme)))
}

/// Délai avant le nouvel essai qui suit le n-ième refus consécutif.
fn delai_reessai(n: u32) -> Duration {
    Duration::seconds((REESSAI_S << n.saturating_sub(1).min(10)).min(REESSAI_MAX_S))
}

/// Vrai si le mode écrit sur ce côté : ses changements pendant une exécution
/// peuvent être ceux de l'exécution elle-même.
fn ecrit_par_le_mode(mode: Mode, cote: CoteProfil) -> bool {
    mode == Mode::Synchro || cote == CoteProfil::Droite
}

/// État d'un déclencheur « fichiers ».
#[derive(Debug, Clone, Default)]
struct SuiviFichiers {
    echeance: Option<DateTime<Local>>,
    /// Premier changement non encore sauvegardé (plafond de l'attente).
    premier: Option<DateTime<Local>>,
    /// Premier côté modifié (déclencheur porté au journal).
    cote: Option<CoteProfil>,
    attend_inactivite: bool,
    /// Changement reçu pendant l'exécution en cours : à contrôler à la fin.
    pendant: Option<CoteProfil>,
    /// Passages de contrôle consécutifs.
    chaine: u32,
}

impl SuiviFichiers {
    /// Changement ordinaire : délai de calme remis à zéro, plafonné.
    fn modifier(&mut self, cote: CoteProfil, calme_s: u32, maintenant: DateTime<Local>) {
        let premier = *self.premier.get_or_insert(maintenant);
        let calme = maintenant + Duration::seconds(i64::from(calme_s));
        self.echeance = Some(calme.min(premier + attente_max(calme_s)));
        self.attend_inactivite = false;
        self.cote.get_or_insert(cote);
        self.chaine = 0;
    }

    /// Changement reçu pendant une exécution ou juste après : passage de
    /// contrôle.
    fn controler(&mut self, cote: CoteProfil, calme_s: u32, maintenant: DateTime<Local>) {
        self.chaine = self.chaine.saturating_add(1);
        self.premier = Some(maintenant);
        self.echeance = Some(maintenant + delai_controle(calme_s, self.chaine));
        self.attend_inactivite = false;
        self.cote.get_or_insert(cote);
    }
}

/// Le côté `c` est-il surveillé ?
fn cote_surveille(cotes: CotesSurveilles, c: CoteProfil) -> bool {
    match cotes {
        CotesSurveilles::Gauche => c == CoteProfil::Gauche,
        CotesSurveilles::Droite => c == CoteProfil::Droite,
        CotesSurveilles::LesDeux => true,
    }
}

/// Demande à refaire : lancement refusé, ou demande reçue pendant
/// l'exécution du même profil (sans file d'attente).
#[derive(Debug, Clone)]
struct Reprise {
    quand: DateTime<Local>,
    demande: Demande,
    /// Reçue pendant l'exécution en cours : à lancer après sa fin.
    pendant: bool,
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
        suivi: SuiviFichiers,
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
    /// Type du déclencheur (sans ses réglages).
    fn genre(&self) -> &'static str {
        match self {
            EtatDecl::Periodique { .. } => "periodique",
            EtatDecl::Fichiers { .. } => "fichiers",
            EtatDecl::Peripherique(_) => "peripherique",
            EtatDecl::Raccourci { .. } => "raccourci",
            EtatDecl::Programme { .. } => "programme",
        }
    }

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
            EtatDecl::Fichiers { suivi, .. } if !suivi.attend_inactivite => suivi.echeance,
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
    /// Demande de l'exécution en cours (reprogrammée si elle est refusée).
    demande: Option<Demande>,
    en_file: Option<Demande>,
    reprise: Option<Reprise>,
    /// Refus consécutifs (espacement des nouveaux essais).
    refus: u32,
    fin_derniere: Option<DateTime<Local>>,
    /// Lancements différés (`delai_s` des périphériques et programmes).
    differes: Vec<(DateTime<Local>, Demande)>,
}

impl Suivi {
    fn actif(&self) -> bool {
        self.erreur.is_none() && self.profil.is_some()
    }

    /// Prochaine échéance du profil. Une reprise attend la fin de l'exécution
    /// en cours : elle ne réveille pas la boucle d'ici là.
    fn prochaine(&self) -> Option<DateTime<Local>> {
        self.decls
            .iter()
            .filter_map(|d| d.etat.echeance())
            .chain(self.differes.iter().map(|(t, _)| *t))
            .chain(
                self.reprise
                    .iter()
                    .filter(|_| !self.en_cours)
                    .map(|r| r.quand),
            )
            .min()
    }

    /// Reprend l'état de l'ancienne version du même profil : une modification
    /// ou une demande en attente ne se perd pas au rechargement. Une demande
    /// n'est gardée que si le profil a encore un déclencheur du même type.
    fn reprendre(&mut self, a: Suivi, maintenant: DateTime<Local>) {
        let etait_actif = a.actif();
        for d in &mut self.decls {
            match &mut d.etat {
                EtatDecl::Fichiers {
                    suivi,
                    cotes,
                    calme_s,
                    ..
                } => {
                    let ancien = a.decls.iter().find_map(|x| match &x.etat {
                        EtatDecl::Fichiers { suivi, .. } => Some(suivi.clone()),
                        _ => None,
                    });
                    if let Some(x) = ancien {
                        *suivi = x;
                    }
                    if !etait_actif {
                        // Non surveillé entre-temps : passage de contrôle.
                        let c = match cotes {
                            CotesSurveilles::Droite => CoteProfil::Droite,
                            _ => CoteProfil::Gauche,
                        };
                        suivi.modifier(c, *calme_s, maintenant);
                    }
                }
                EtatDecl::Periodique {
                    plage,
                    minutes,
                    inactivite_min,
                    prochaine,
                    attend_inactivite,
                } => {
                    for x in &a.decls {
                        if let EtatDecl::Periodique {
                            plage: p,
                            minutes: m,
                            inactivite_min: i,
                            prochaine: q,
                            attend_inactivite: w,
                        } = &x.etat
                        {
                            if (p, m, i) == (&*plage, &*minutes, &*inactivite_min) {
                                *prochaine = *q;
                                *attend_inactivite = *w;
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let (cle, chemin) = (self.cle.clone(), self.chemin.clone());
        let adapter = |mut d: Demande| {
            d.profil = cle.clone();
            d.chemin = chemin.clone();
            d
        };
        let types: Vec<_> = self.decls.iter().map(|d| d.etat.genre()).collect();
        let garder = |d: &Demande| types.contains(&genre_demande(&d.declencheur));
        self.fin_derniere = a.fin_derniere;
        self.refus = a.refus;
        self.differes = a
            .differes
            .into_iter()
            .filter(|(_, d)| garder(d))
            .map(|(t, d)| (t, adapter(d)))
            .collect();
        self.reprise = a.reprise.filter(|r| garder(&r.demande)).map(|r| Reprise {
            demande: adapter(r.demande),
            ..r
        });
        if a.cle == self.cle {
            self.en_cours = a.en_cours;
            self.demande = a.demande;
            self.en_file = a.en_file.map(adapter);
        } else if let Some(d) = a.en_file {
            // Clé changée (identifiant ajouté au profil) : l'ancienne place
            // dans la file ne vaut plus, la demande est refaite.
            self.reprise = Some(Reprise {
                quand: maintenant,
                demande: adapter(d),
                pendant: false,
            });
        }
    }
}

/// Type de déclencheur d'une demande de la veille (voir [`EtatDecl::genre`]).
fn genre_demande(d: &Declenchement) -> &'static str {
    match d {
        Declenchement::Periodique => "periodique",
        Declenchement::Fichiers { .. } => "fichiers",
        Declenchement::Peripherique { .. } => "peripherique",
        Declenchement::Raccourci { .. } => "raccourci",
        Declenchement::Programme { .. } => "programme",
        _ => "",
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
    /// Dernière arrivée prête de chaque volume (numéro de série ou lettre) pour
    /// chaque profil. Refusée : la lettre compte, l'utilisateur peut donner la
    /// bonne aussitôt après.
    volumes_vus: BTreeMap<(String, CleProfil, Option<char>), DateTime<Local>>,
    executions: VecDeque<ExecutionVeille>,
    prochain_id: u32,
    /// Processus présents (PID, nom d'image) : un profil (re)chargé connaît
    /// aussitôt les instances en cours.
    processus: BTreeMap<u32, String>,
    /// Profils déjà chargés par cette veille : `au_demarrage` ne vaut qu'une
    /// fois.
    vus: BTreeSet<PathBuf>,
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
            processus: BTreeMap::new(),
            vus: BTreeSet::new(),
        };
        m.recharger(profils, Vec::new());
        Ok(m)
    }

    /// Change le mode de file d'attente (configuration globale rechargée).
    /// Sans file, les demandes en attente partent tout de suite (après la fin
    /// de l'exécution en cours pour le même profil) : décisions à exécuter.
    #[must_use = "les lancements décidés doivent être exécutés"]
    pub fn definir_file_attente(&mut self, file_attente: bool) -> Vec<Decision> {
        self.file_attente = file_attente;
        let mut decisions = Vec::new();
        if file_attente {
            return decisions;
        }
        let maintenant = self.maintenant();
        self.file.clear();
        for i in 0..self.profils.len() {
            let s = &mut self.profils[i];
            let Some(d) = s.en_file.take() else { continue };
            if s.en_cours {
                s.reprise = Some(Reprise {
                    quand: maintenant,
                    demande: d,
                    pendant: true,
                });
            } else if s.actif() {
                self.marquer_lance(i, &d);
                decisions.push(Decision::Lancer(d));
            }
        }
        decisions
    }

    fn maintenant(&self) -> DateTime<Local> {
        self.horloge.maintenant()
    }

    /// Remplace les profils surveillés. Un profil inchangé garde ses
    /// échéances ; un profil modifié garde ce qui est en attente (changement à
    /// sauvegarder, demande, exécution en cours). Renvoie les lignes à écrire
    /// au journal de la veille.
    ///
    /// Deux profils de même identifiant ou de même raccourci : celui qui était
    /// déjà surveillé reste actif. Au premier chargement, le nom de fichier le
    /// plus court l'emporte (« p.toml » avant « p - Copie.toml »).
    pub fn recharger(
        &mut self,
        profils: Vec<ProfilSurveille>,
        invalides: Vec<ProfilInvalide>,
    ) -> Vec<String> {
        let maintenant = self.maintenant();
        let mut anciens: Vec<Suivi> = std::mem::take(&mut self.profils);
        let mut messages = Vec::new();
        let presents: BTreeSet<PathBuf> = profils
            .iter()
            .map(|p| p.chemin.clone())
            .chain(invalides.iter().map(|i| i.chemin.clone()))
            .collect();
        // Ordre de priorité, l'ordre d'affichage étant rétabli à la fin.
        let mut ordre: Vec<(usize, ProfilSurveille)> = profils.into_iter().enumerate().collect();
        ordre.sort_by_key(|(i, ps)| {
            let rang = match anciens.iter().find(|a| a.actif() && a.chemin == ps.chemin) {
                Some(a) if a.profil.as_ref() == Some(&ps.profil) => 0,
                Some(a) if a.cle == ps.cle => 1,
                Some(_) => 2,
                None => 3,
            };
            (rang, ps.chemin.as_os_str().len(), *i)
        });
        let mut nouveaux: Vec<(usize, Suivi)> = Vec::new();
        let mut raccourcis: BTreeMap<String, String> = BTreeMap::new();
        for (rang, ps) in ordre {
            // Même fichier, sinon même identifiant dont le fichier a disparu
            // (profil renommé).
            let ancien = anciens
                .iter()
                .position(|a| a.chemin == ps.chemin)
                .or_else(|| {
                    anciens
                        .iter()
                        .position(|a| a.cle == ps.cle && !presents.contains(&a.chemin))
                })
                .map(|i| anciens.remove(i));
            let mut s = match ancien {
                Some(a)
                    if a.actif()
                        && a.cle == ps.cle
                        && a.chemin == ps.chemin
                        && a.profil.as_ref() == Some(&ps.profil) =>
                {
                    a
                }
                autre => {
                    let mut s = self.construire(&ps, maintenant, autre.is_none());
                    let etait_actif = autre.as_ref().is_some_and(Suivi::actif);
                    if let Some(a) = autre {
                        if a.en_cours && a.cle != s.cle {
                            self.retires_en_cours.insert(a.cle.clone());
                        }
                        s.reprendre(a, maintenant);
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
            // Doublons d'identifiant ou de raccourci : le profil le moins
            // prioritaire est désactivé.
            if s.erreur.is_none() {
                if let Some((_, autre)) = nouveaux
                    .iter()
                    .find(|(_, n)| n.erreur.is_none() && n.cle == s.cle)
                {
                    s.erreur = Some(format!(
                        "même identifiant (ou même fichier) que le profil {} ({}) ; s'il s'agit \
                         d'une copie, supprimez sa ligne « id » (un nouvel identifiant sera \
                         proposé à la planification)",
                        autre.nom,
                        autre.chemin.display()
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
            } else if !s.en_cours && self.retires_en_cours.remove(&s.cle) {
                // Retiré puis remis pendant son exécution.
                s.en_cours = true;
            }
            nouveaux.push((rang, s));
        }
        nouveaux.sort_by_key(|(i, _)| *i);
        let mut nouveaux: Vec<Suivi> = nouveaux.into_iter().map(|(_, s)| s).collect();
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
                demande: None,
                en_file: None,
                reprise: None,
                refus: 0,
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
        // Un profil désactivé ne reste pas en file.
        for s in nouveaux.iter_mut().filter(|s| !s.actif()) {
            s.en_file = None;
            s.reprise = None;
            s.differes.clear();
        }
        let en_file: BTreeSet<CleProfil> = nouveaux
            .iter()
            .filter(|s| s.en_file.is_some())
            .map(|s| s.cle.clone())
            .collect();
        self.file.retain(|c| en_file.contains(c));
        self.profils = nouveaux;
        messages
    }

    /// `nouveau` : profil inconnu de la veille jusque-là.
    fn construire(
        &mut self,
        ps: &ProfilSurveille,
        maintenant: DateTime<Local>,
        nouveau: bool,
    ) -> Suivi {
        let mut s = Suivi {
            cle: ps.cle.clone(),
            chemin: ps.chemin.clone(),
            nom: ps.profil.nom.clone(),
            profil: Some(ps.profil.clone()),
            erreur: None,
            decls: Vec::new(),
            en_cours: false,
            demande: None,
            en_file: None,
            reprise: None,
            refus: 0,
            fin_derniere: None,
            differes: Vec::new(),
        };
        if let Err(e) = ps.profil.verifier_v05() {
            s.erreur = Some(e.to_string());
            return s;
        }
        let premiere_fois = self.vus.insert(ps.chemin.clone()) && nouveau;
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
                    let prochaine =
                        if (x.au_demarrage && premiere_fois) || !plage.admet(&maintenant) {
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
                    suivi: SuiviFichiers::default(),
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
                    pids: self
                        .processus
                        .iter()
                        .filter(|(_, n)| programme_correspond(&x.nom, n))
                        .map(|(p, _)| *p)
                        .collect(),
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

    /// Nom du profil de clé `cle` (le profil actif, s'il a des copies).
    pub fn nom_profil(&self, cle: &CleProfil) -> Option<String> {
        self.profils
            .iter()
            .filter(|s| &s.cle == cle)
            .max_by_key(|s| s.actif())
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
                self.changement(&profil, cote, maintenant, false);
                Vec::new()
            }
            Evenement::SurveillanceRetablie {
                profil,
                cote,
                volume_inconnu,
                ..
            } => {
                // Les changements faits pendant l'interruption sont inconnus :
                // l'exécution les retrouvera. Volume jamais vu à cette place :
                // rien d'automatique (mauvais disque possible).
                if volume_inconnu {
                    self.annuler_attente(&profil);
                } else {
                    self.changement(&profil, cote, maintenant, true);
                }
                Vec::new()
            }
            Evenement::VolumeInattendu { profil, .. } => {
                self.annuler_attente(&profil);
                Vec::new()
            }
            Evenement::SurveillancePerdue { .. } => Vec::new(),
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
                self.volumes_vus.retain(|_, t| {
                    maintenant >= *t && maintenant - *t < Duration::seconds(DOUBLON_VOLUME_S)
                });
                let v = VolumeArrive {
                    lettre: lettre.to_ascii_uppercase(),
                    etiquette: &etiquette,
                    numero_serie: &numero_serie,
                };
                let mut decisions = Vec::new();
                let vus = &mut self.volumes_vus;
                for s in self.profils.iter_mut().filter(|s| s.actif()) {
                    let accepte = (cle_volume.clone(), s.cle.clone(), None);
                    let refuse = (cle_volume.clone(), s.cle.clone(), Some(v.lettre));
                    let doublon = vus.contains_key(&accepte) || vus.contains_key(&refuse);
                    let mut vu = false;
                    for d in &s.decls {
                        if let EtatDecl::Peripherique(x) = &d.etat {
                            if !vu && volume_correspond(x, &v) {
                                vu = true;
                                if let Some(raison) = s
                                    .profil
                                    .as_ref()
                                    .filter(|_| !doublon)
                                    .and_then(|p| refus_volume(p, v.lettre))
                                {
                                    vus.insert(refuse.clone(), maintenant);
                                    decisions.push(Decision::Refuser {
                                        profil: s.cle.clone(),
                                        raison,
                                    });
                                } else if doublon {
                                    decisions.push(Decision::Ignorer {
                                        profil: s.cle.clone(),
                                        raison: format!(
                                            "volume {}: déjà signalé il y a moins de \
                                             {DOUBLON_VOLUME_S} s",
                                            v.lettre
                                        ),
                                    });
                                } else {
                                    vus.insert(accepte.clone(), maintenant);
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
                        self.demander(i, Declenchement::Raccourci { touches }, interactif)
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
                self.processus = processus.iter().map(|(n, p)| (*p, n.clone())).collect();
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
                if demarre {
                    self.processus.insert(pid, nom.clone());
                } else {
                    self.processus.remove(&pid);
                }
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
                let Some(s) = self
                    .profils
                    .iter_mut()
                    .find(|s| s.cle == profil && s.en_cours)
                else {
                    return Vec::new();
                };
                s.en_cours = false;
                s.demande = None;
                s.refus = 0;
                s.fin_derniere = Some(maintenant);
                // Une demande refusée avant cette exécution est satisfaite ;
                // une demande reçue pendant reste à faire.
                s.reprise = s.reprise.take().filter(|r| r.pendant).map(|r| Reprise {
                    quand: maintenant,
                    pendant: false,
                    ..r
                });
                for d in &mut s.decls {
                    if let EtatDecl::Fichiers { suivi, calme_s, .. } = &mut d.etat {
                        if let Some(c) = suivi.pendant.take() {
                            suivi.controler(c, *calme_s, maintenant);
                        }
                    }
                }
                self.noter_fin(&profil, Some(code), journal, None);
                self.lancer_suivants()
            }
            Evenement::Recharger | Evenement::Arret => Vec::new(),
        }
    }

    /// Oublie tout ce qui est en attente pour ce profil : ces demandes visaient
    /// le volume débranché, pas celui qui a pris sa place. Seule reste l'arrivée
    /// d'un disque que l'utilisateur désigne lui-même ([`volume_designe`]). Au
    /// retour du bon volume, la surveillance rétablie relance une exécution.
    fn annuler_attente(&mut self, profil: &CleProfil) {
        let Some(s) = self
            .profils
            .iter_mut()
            .find(|s| &s.cle == profil && s.actif())
        else {
            return;
        };
        for d in &mut s.decls {
            if let EtatDecl::Fichiers { suivi, .. } = &mut d.etat {
                *suivi = SuiviFichiers::default();
            }
        }
        let p = s.profil.as_ref();
        let garder = |d: &Demande| p.is_some_and(|p| volume_designe(p, &d.declencheur).is_some());
        s.differes.retain(|(_, d)| garder(d));
        s.reprise = s.reprise.take().filter(|r| garder(&r.demande));
        s.en_file = s.en_file.take().filter(|d| garder(d));
        if s.en_file.is_none() {
            self.file.retain(|c| c != profil);
        }
    }

    /// Profil actif de clé `cle` et son fichier.
    pub fn profil(&self, cle: &CleProfil) -> Option<(&syncrust_core::Profil, &std::path::Path)> {
        let s = self.profils.iter().find(|s| &s.cle == cle && s.actif())?;
        Some((s.profil.as_ref()?, &s.chemin))
    }

    /// Changement sur un côté surveillé. `sur` : le changement ne peut pas
    /// venir de l'exécution du profil (surveillance rétablie).
    fn changement(
        &mut self,
        profil: &CleProfil,
        cote: CoteProfil,
        maintenant: DateTime<Local>,
        sur: bool,
    ) {
        let Some(s) = self
            .profils
            .iter_mut()
            .find(|s| &s.cle == profil && s.actif())
        else {
            return;
        };
        let recent = s.fin_derniere.is_some_and(|f| {
            maintenant - f < Duration::seconds(APRES_EXECUTION_S) && maintenant >= f
        });
        let mode = s.profil.as_ref().map_or(Mode::Synchro, |p| p.mode);
        // Droite d'une sauvegarde ou d'un miroir : ses propres écritures.
        let ignorable = !sur && mode != Mode::Synchro && ecrit_par_le_mode(mode, cote);
        if ignorable && (s.en_cours || recent) {
            return;
        }
        for d in &mut s.decls {
            let EtatDecl::Fichiers {
                cotes,
                calme_s,
                suivi,
                ..
            } = &mut d.etat
            else {
                continue;
            };
            if !cote_surveille(*cotes, cote) {
                continue;
            }
            if s.en_cours {
                suivi.pendant.get_or_insert(cote);
            } else if recent && !sur {
                // Peut-être une écriture tardive de l'exécution : contrôle,
                // sauf s'il est déjà prévu.
                if suivi.echeance.is_none() {
                    suivi.controler(cote, *calme_s, maintenant);
                }
            } else {
                suivi.modifier(cote, *calme_s, maintenant);
            }
        }
    }

    /// Exécution décidée mais refusée par le pilote (profil déjà en cours
    /// hors de la veille, lancement impossible) : le profil est libéré, sans
    /// la fenêtre « après exécution », la demande est reprogrammée (sauf un
    /// raccourci) et la file avance.
    pub fn refuser(&mut self, profil: &CleProfil, raison: &str) -> Vec<Decision> {
        let maintenant = self.maintenant();
        if let Some(s) = self
            .profils
            .iter_mut()
            .find(|s| &s.cle == profil && s.en_cours)
        {
            s.en_cours = false;
            if let Some(d) = s.demande.take() {
                if !matches!(d.declencheur, Declenchement::Raccourci { .. }) {
                    s.refus = s.refus.saturating_add(1);
                    s.reprise = Some(Reprise {
                        quand: maintenant + delai_reessai(s.refus),
                        demande: d,
                        pendant: false,
                    });
                }
            }
        }
        self.noter_fin(profil, None, None, Some(raison.to_string()));
        self.oublier_refus_precedent(profil);
        self.lancer_suivants()
    }

    /// Essais successifs refusés d'une même demande : seul le dernier reste
    /// dans la liste des exécutions.
    fn oublier_refus_precedent(&mut self, profil: &CleProfil) {
        let mut siennes = self
            .executions
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, x)| &x.cle == profil);
        if let (Some((_, a)), Some((i, b))) = (siennes.next(), siennes.next()) {
            if a.refus.is_some() && b.refus.is_some() && a.declencheur == b.declencheur {
                self.executions.remove(i);
            }
        }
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
                        suivi,
                        ..
                    } => {
                        let Some(t) = suivi.echeance else { continue };
                        if t > maintenant {
                            continue;
                        }
                        if inactif < u64::from(*inactivite_min) * 60 {
                            suivi.attend_inactivite = true;
                            continue;
                        }
                        suivi.attend_inactivite = false;
                        suivi.echeance = None;
                        suivi.premier = None;
                        let c = suivi.cote.take().unwrap_or(CoteProfil::Gauche);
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
        for (i, s) in self.profils.iter_mut().enumerate() {
            if s.en_cours || !s.actif() {
                continue;
            }
            if let Some(r) = s.reprise.take_if(|r| r.quand <= maintenant) {
                // Une demande du même instant fait déjà le travail.
                if !a_lancer.iter().any(|(j, ..)| *j == i) {
                    a_lancer.push((i, r.demande.declencheur, r.demande.interactif));
                }
            }
        }
        let mut decisions = Vec::new();
        for (i, decl, interactif) in a_lancer {
            decisions.extend(self.demander(i, decl, interactif));
        }
        decisions
    }

    fn demander(
        &mut self,
        i: usize,
        declencheur: Declenchement,
        interactif: bool,
    ) -> Vec<Decision> {
        let maintenant = self.maintenant();
        let file_attente = self.file_attente;
        let occupe = self.en_cours() > 0 || !self.file.is_empty();
        let s = &mut self.profils[i];
        let d = Demande {
            profil: s.cle.clone(),
            chemin: s.chemin.clone(),
            declencheur,
            interactif,
        };
        if s.en_cours && !file_attente {
            // Un raccourci se refait, l'échéance périodique suivante est déjà
            // prévue ; les autres demandes ne reviendraient pas.
            let refaire = !matches!(
                d.declencheur,
                Declenchement::Raccourci { .. } | Declenchement::Periodique
            );
            let raison = format!(
                "{} : {}{}",
                d.declencheur.vers_argument(),
                syncrust_core::exclusion::MESSAGE_OCCUPE,
                if refaire {
                    " ; relance prévue à la fin de celle-ci"
                } else {
                    ""
                }
            );
            let profil = d.profil.clone();
            if refaire {
                s.reprise = Some(Reprise {
                    quand: maintenant,
                    demande: d,
                    pendant: true,
                });
            }
            return vec![Decision::Ignorer { profil, raison }];
        }
        if file_attente && occupe {
            let mut decisions = if s.en_file.is_some() {
                vec![Decision::Ignorer {
                    profil: d.profil,
                    raison: format!(
                        "{} : une demande est déjà en file pour ce profil",
                        d.declencheur.vers_argument()
                    ),
                }]
            } else {
                s.en_file = Some(d.clone());
                self.file.push_back(d.profil.clone());
                vec![Decision::MettreEnFile(d)]
            };
            // Filet : une file sans exécution en cours n'attendrait aucune fin.
            decisions.extend(self.lancer_suivants());
            return decisions;
        }
        self.marquer_lance(i, &d);
        vec![Decision::Lancer(d)]
    }

    fn marquer_lance(&mut self, i: usize, d: &Demande) {
        let debut = syncrust_core::journal::schema::horodater(&self.maintenant());
        let s = &mut self.profils[i];
        s.en_cours = true;
        s.demande = Some(d.clone());
        if !matches!(d.declencheur, Declenchement::Fichiers { .. }) {
            for x in &mut s.decls {
                if let EtatDecl::Fichiers { suivi, .. } = &mut x.etat {
                    suivi.chaine = 0;
                }
            }
        }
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
            let Some(i) = self
                .profils
                .iter()
                .position(|s| s.cle == cle && s.en_file.is_some())
            else {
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
            .filter_map(Suivi::prochaine)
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
                    prochaine_echeance: s.prochaine().map(h),
                    en_cours: s.en_cours,
                    en_file: s.en_file.is_some(),
                })
                .collect(),
            prochaine_echeance: self.prochaine_echeance().map(h),
            file: self
                .file
                .iter()
                .filter_map(|c| self.nom_profil(c))
                .collect(),
            executions: self.executions.iter().cloned().collect(),
        }
    }
}

fn descriptions(s: &Suivi) -> Vec<String> {
    s.decls.iter().map(|d| d.etat.description()).collect()
}
