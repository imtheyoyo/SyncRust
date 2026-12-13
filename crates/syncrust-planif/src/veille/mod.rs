//! Couche A : `syncrust veille` (`docs/PLAN_v0.5.md` §5.4).
//!
//! Le moteur de la veille ([`MoteurVeille`], lot F) est une machine à états
//! pure : il reçoit des [`Evenement`]s et rend des [`Decision`]s. L'horloge
//! ([`Horloge`]), les sources d'événements ([`SourceEvenements`]) et
//! l'exécutant ([`Executant`]) sont injectés : les tests et le serveur MCP
//! utilisent [`HorlogeSimulee`], [`SourceInjectee`] et [`ExecutantMemoire`].

use chrono::{DateTime, Duration, Local};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::{CleProfil, CoteProfil, Declenchement, Erreur, Profil, Result};

/// Source du temps de la veille.
pub trait Horloge: Send + Sync {
    fn maintenant(&self) -> DateTime<Local>;
}

/// Horloge du système.
#[derive(Debug, Default, Clone, Copy)]
pub struct HorlogeSysteme;

impl Horloge for HorlogeSysteme {
    fn maintenant(&self) -> DateTime<Local> {
        Local::now()
    }
}

/// Horloge simulée (tests, MCP `horloge = "simulee"`) : n'avance que sur demande.
#[derive(Debug)]
pub struct HorlogeSimulee {
    t: Mutex<DateTime<Local>>,
}

impl HorlogeSimulee {
    pub fn nouvelle(debut: DateTime<Local>) -> Self {
        HorlogeSimulee {
            t: Mutex::new(debut),
        }
    }

    /// Avance l'horloge de `d`.
    pub fn avancer(&self, d: Duration) {
        let mut t = self.t.lock().unwrap_or_else(|e| e.into_inner());
        *t += d;
    }

    /// Règle l'horloge à `t`.
    pub fn regler(&self, nouveau: DateTime<Local>) {
        *self.t.lock().unwrap_or_else(|e| e.into_inner()) = nouveau;
    }
}

impl Horloge for HorlogeSimulee {
    fn maintenant(&self) -> DateTime<Local> {
        *self.t.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Demande d'exécution d'un profil.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Demande {
    pub profil: CleProfil,
    /// Fichier du profil.
    pub chemin: PathBuf,
    pub declencheur: Declenchement,
    /// Déclencheur interactif (§5.5) : toast « début », invite UAC permise.
    pub interactif: bool,
}

/// Exécution lancée par un [`Executant`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lancement {
    pub profil: CleProfil,
    /// Processus enfant (`syncrustw.exe run`), s'il y en a un.
    pub pid: Option<u32>,
    pub debut: DateTime<Local>,
}

/// Lance les exécutions décidées par la veille. Production :
/// `ExecutantProcessus` (lot F, `syncrustw.exe run … --declencheur …`,
/// P16) ; MCP : exécution dans le processus (confinement).
pub trait Executant: Send + Sync {
    /// Lance l'exécution, sans attendre sa fin (signalée par
    /// [`Evenement::FinExecution`]).
    fn lancer(&self, d: &Demande) -> Result<Lancement>;
    /// Vrai si une exécution du profil est en cours (sonde du verrou,
    /// [`syncrust_core::VerrouProfil::est_occupe`]).
    fn est_occupe(&self, cle: &CleProfil) -> bool;
}

/// Faux exécutant (tests) : note les demandes ; les profils « occupés » sont
/// fixés par le test.
#[derive(Debug, Default)]
pub struct ExecutantMemoire {
    demandes: Mutex<Vec<Demande>>,
    occupes: Mutex<BTreeSet<CleProfil>>,
}

impl ExecutantMemoire {
    pub fn nouveau() -> Self {
        Self::default()
    }

    /// Demandes reçues, dans l'ordre.
    pub fn demandes(&self) -> Vec<Demande> {
        self.demandes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Déclare un profil occupé (ou libre).
    pub fn definir_occupe(&self, cle: &CleProfil, occupe: bool) {
        let mut o = self.occupes.lock().unwrap_or_else(|e| e.into_inner());
        if occupe {
            o.insert(cle.clone());
        } else {
            o.remove(cle);
        }
    }
}

impl Executant for ExecutantMemoire {
    fn lancer(&self, d: &Demande) -> Result<Lancement> {
        self.demandes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(d.clone());
        Ok(Lancement {
            profil: d.profil.clone(),
            pid: None,
            debut: Local::now(),
        })
    }

    fn est_occupe(&self, cle: &CleProfil) -> bool {
        self.occupes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(cle)
    }
}

/// Événement reçu par la veille.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evenement {
    /// Échéance atteinte (réveil de la boucle).
    Tic,
    /// Changement de fichiers sous un côté surveillé.
    Fichier { profil: CleProfil, cote: CoteProfil },
    /// Arrivée d'un volume (`pret` : lisible ; faux : BitLocker verrouillé…).
    Volume {
        lettre: char,
        etiquette: String,
        numero_serie: String,
        pret: bool,
    },
    /// Raccourci clavier (identifiant `RegisterHotKey`).
    Raccourci { id: u32 },
    /// Démarrage ou arrêt d'un processus.
    Processus {
        nom: String,
        pid: u32,
        demarre: bool,
    },
    /// Inactivité de l'utilisateur.
    Inactivite { secondes: u64 },
    /// Sortie de veille de l'ordinateur.
    Reprise,
    /// Fin d'une exécution lancée par la veille.
    FinExecution { profil: CleProfil, code: i32 },
    /// Profils ou configuration modifiés.
    Recharger,
    /// Arrêt de la veille.
    Arret,
}

/// Décision du moteur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Lancer(Demande),
    MettreEnFile(Demande),
    Ignorer { profil: CleProfil, raison: String },
}

/// Source d'événements (fenêtre cachée, sondage des processus, `notify`…,
/// lot F). Elle envoie ses événements sur le canal jusqu'à [`arreter`].
///
/// [`arreter`]: SourceEvenements::arreter
pub trait SourceEvenements: Send {
    /// Démarre la source (fil propre au besoin).
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()>;
    /// Arrête la source ; sans effet si elle n'est pas démarrée.
    fn arreter(&mut self);
}

/// Source injectée (tests, MCP `syncrust_veille_injecter`) : les événements
/// injectés avant le démarrage sont envoyés au démarrage.
#[derive(Debug, Default, Clone)]
pub struct SourceInjectee {
    etat: Arc<Mutex<EtatSource>>,
}

#[derive(Debug, Default)]
struct EtatSource {
    envoi: Option<mpsc::Sender<Evenement>>,
    en_attente: Vec<Evenement>,
}

impl SourceInjectee {
    pub fn nouvelle() -> Self {
        Self::default()
    }

    /// Injecte un événement (mis en attente si la source n'est pas démarrée).
    pub fn injecter(&self, e: Evenement) {
        let mut s = self.etat.lock().unwrap_or_else(|x| x.into_inner());
        match &s.envoi {
            Some(t) if t.send(e.clone()).is_ok() => {}
            _ => s.en_attente.push(e),
        }
    }
}

impl SourceEvenements for SourceInjectee {
    fn demarrer(&mut self, envoi: mpsc::Sender<Evenement>) -> Result<()> {
        let mut s = self.etat.lock().unwrap_or_else(|x| x.into_inner());
        for e in s.en_attente.drain(..) {
            envoi
                .send(e)
                .map_err(|_| Erreur::Planification("veille arrêtée".into()))?;
        }
        s.envoi = Some(envoi);
        Ok(())
    }

    fn arreter(&mut self) {
        self.etat.lock().unwrap_or_else(|x| x.into_inner()).envoi = None;
    }
}

/// Profil surveillé par la veille.
#[derive(Debug, Clone)]
pub struct ProfilSurveille {
    pub cle: CleProfil,
    pub chemin: PathBuf,
    pub profil: Profil,
}

/// État d'un profil surveillé (pour `data\veille\etat.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EtatProfilVeille {
    /// Nom du profil.
    pub nom: String,
    /// Fichier du profil.
    pub chemin: String,
    /// Faux : désactivé (profil invalide, raccourci déjà pris…).
    pub actif: bool,
    /// Raison de la désactivation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erreur: Option<String>,
    /// Types des déclencheurs actifs.
    pub declencheurs: Vec<String>,
    /// Prochaine échéance (RFC 3339), le cas échéant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prochaine_echeance: Option<String>,
    pub en_cours: bool,
    pub en_file: bool,
}

/// État de la veille (`syncrust veille etat`, MCP `syncrust_veille_etat`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct EtatVeille {
    pub profils: Vec<EtatProfilVeille>,
    /// Prochaine échéance globale (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prochaine_echeance: Option<String>,
}

/// Moteur pur de la veille (lot F).
#[derive(Debug)]
pub struct MoteurVeille {
    _prive: (),
}

impl MoteurVeille {
    /// Moteur pour ces profils (doublons d'`id` ou de raccourci refusés).
    pub fn nouveau(
        config: &ConfigVeille,
        profils: Vec<ProfilSurveille>,
        horloge: Arc<dyn Horloge>,
    ) -> Result<Self> {
        let _ = (config, profils, horloge);
        Err(Erreur::NonImplemente("moteur de la veille (lot F)".into()))
    }

    /// Traite un événement.
    pub fn traiter(&mut self, e: Evenement) -> Vec<Decision> {
        let _ = e;
        Vec::new()
    }

    /// Prochaine échéance (réveil de la boucle).
    pub fn prochaine_echeance(&self) -> Option<DateTime<Local>> {
        None
    }

    /// État courant.
    pub fn etat(&self) -> EtatVeille {
        EtatVeille::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn horloge_simulee() {
        let t0 = Local.with_ymd_and_hms(2026, 12, 14, 7, 30, 0).unwrap();
        let h = HorlogeSimulee::nouvelle(t0);
        h.avancer(Duration::minutes(90));
        assert_eq!(h.maintenant(), t0 + Duration::minutes(90));
        h.regler(t0);
        assert_eq!(h.maintenant(), t0);
        assert!(HorlogeSysteme.maintenant() > t0 - Duration::days(365 * 100));
    }

    #[test]
    fn source_injectee_avant_et_apres_demarrage() {
        let mut s = SourceInjectee::nouvelle();
        s.injecter(Evenement::Reprise);
        let (t, r) = mpsc::channel();
        s.demarrer(t).unwrap();
        s.clone().injecter(Evenement::Raccourci { id: 7 });
        assert_eq!(r.recv().unwrap(), Evenement::Reprise);
        assert_eq!(r.recv().unwrap(), Evenement::Raccourci { id: 7 });
        s.arreter();
        s.injecter(Evenement::Arret);
        assert!(r.try_recv().is_err());
    }

    #[test]
    fn executant_memoire() {
        let x = ExecutantMemoire::nouveau();
        let cle = CleProfil::depuis_id("a");
        let d = Demande {
            profil: cle.clone(),
            chemin: PathBuf::from("a.toml"),
            declencheur: Declenchement::Periodique,
            interactif: false,
        };
        assert!(!x.est_occupe(&cle));
        x.definir_occupe(&cle, true);
        assert!(x.est_occupe(&cle));
        x.lancer(&d).unwrap();
        assert_eq!(x.demandes(), vec![d]);
        assert!(MoteurVeille::nouveau(
            &ConfigVeille::default(),
            Vec::new(),
            Arc::new(HorlogeSysteme)
        )
        .is_err());
    }
}
