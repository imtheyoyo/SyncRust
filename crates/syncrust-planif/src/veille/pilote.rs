//! Pilote de la veille : applique les décisions du moteur ([`MoteurVeille`])
//! avec un [`Executant`], tient le journal de la veille, charge et recharge
//! les profils. Commun à `syncrust veille` (sources réelles, enfants
//! `syncrustw`) et au serveur MCP (horloge simulée, exécution confinée dans
//! le processus).

use super::moteur::{MoteurVeille, ProfilInvalide};
use super::volumes::{places, volume_designe, Refus, VolumesAttendus};
use super::{Decision, Demande, Evenement, Executant, Horloge, ProfilSurveille};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use syncrust_core::config_globale::ConfigVeille;
use syncrust_core::{
    CleProfil, ConfigGlobale, Declenchement, Journal, Profil, Result, VerrouProfil,
};

/// Chargement d'un profil (CLI : [`charger_profil`] ; MCP : chargement
/// confiné à la racine).
pub type Chargeur = dyn Fn(&Path) -> std::result::Result<Profil, String> + Send + Sync;

/// Chargement d'un profil par la veille : lecture, cohérence, et P8 (aucun
/// secret d'un coffre à mot de passe maître, qu'une exécution sans
/// surveillance ne peut pas saisir).
pub fn charger_profil(
    chemin: &Path,
    config: Option<&ConfigGlobale>,
) -> std::result::Result<Profil, String> {
    let p = Profil::charger(chemin).map_err(|e| e.to_string())?;
    p.verifier_coherence().map_err(|e| e.to_string())?;
    if let Some(m) = crate::tache::gestion::refus_secrets(&p, config) {
        return Err(m);
    }
    Ok(p)
}

/// Fichiers désignés par des motifs (`profils\*.toml`) : `*` et `?` dans le
/// dernier composant seulement, `\` ou `/` comme séparateur, relatifs à
/// `base`. Triés, sans doublon.
pub fn fichiers_des_motifs(base: &Path, motifs: &[String]) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for m in motifs {
        let parties: Vec<&str> = m.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
        let Some((dernier, dossiers)) = parties.split_last() else {
            continue;
        };
        let mut dossier = if Path::new(m).is_absolute() || m.starts_with(['\\', '/']) {
            PathBuf::from(if cfg!(windows) { "" } else { "/" })
        } else {
            base.to_path_buf()
        };
        for d in dossiers {
            dossier.push(d);
            #[cfg(windows)]
            if d.ends_with(':') && dossier.as_os_str().len() == d.len() {
                // `E:` seul : racine du lecteur.
                dossier.push("\\");
            }
        }
        if dernier.contains(['*', '?']) {
            if let Ok(l) = std::fs::read_dir(&dossier) {
                for e in l.flatten() {
                    let nom = e.file_name().to_string_lossy().into_owned();
                    if super::filtres::joker(dernier, &nom) && e.path().is_file() {
                        v.push(e.path());
                    }
                }
            }
        } else {
            let f = dossier.join(dernier);
            if f.is_file() {
                v.push(f);
            }
        }
    }
    v.sort();
    v.dedup();
    v
}

/// Profils chargés depuis des fichiers, avec leur texte (détection des
/// modifications).
#[derive(Debug, Default)]
pub struct Chargement {
    pub profils: Vec<ProfilSurveille>,
    pub invalides: Vec<ProfilInvalide>,
    /// Texte de chaque fichier lu (absent : illisible).
    pub signature: BTreeMap<PathBuf, Option<String>>,
}

/// Charge les profils `fichiers` avec `chargeur`.
pub fn charger_fichiers(fichiers: &[PathBuf], chargeur: &Chargeur) -> Chargement {
    let mut c = Chargement::default();
    for f in fichiers {
        c.signature
            .insert(f.clone(), std::fs::read_to_string(f).ok());
        match chargeur(f) {
            Ok(p) => c.profils.push(ProfilSurveille {
                cle: VerrouProfil::cle(&p, Some(f)),
                chemin: f.clone(),
                profil: p,
            }),
            Err(erreur) => c.invalides.push(ProfilInvalide {
                chemin: f.clone(),
                erreur,
            }),
        }
    }
    c
}

/// Écriture d'une ligne au journal de la veille.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Niveau {
    Info,
    Avertissement,
    Erreur,
}

/// Avis à montrer à l'utilisateur (toast), hors des notifications de fin
/// d'exécution, qui sont faites par l'exécution elle-même.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Avis {
    /// Lancement par un déclencheur interactif (§5.5).
    Debut { profil: String, declencheur: String },
    /// Exécutions planifiées manquées (`signaler_manquees`, §5.3).
    Manquees { profil: String, liste: String },
    /// Lancement refusé par sécurité (volume arrivé sous une autre lettre).
    Refuse { profil: String, raison: String },
    /// Raccourci refusé par Windows (§5.4) : déclencheur inactif.
    RaccourciInactif { profil: String, raison: String },
}

impl Avis {
    /// Nom du profil et texte de l'avis (titre et ligne du toast).
    pub fn texte(&self) -> (&str, String) {
        match self {
            Avis::Debut {
                profil,
                declencheur,
            } => (profil, format!("Début de l'exécution ({declencheur})")),
            Avis::Manquees { profil, liste } => {
                (profil, format!("Exécution planifiée manquée : {liste}"))
            }
            Avis::RaccourciInactif { profil, raison } | Avis::Refuse { profil, raison } => {
                (profil, raison.clone())
            }
        }
    }
}

/// Affiche un avis : message en cas de réussite, raison en cas d'échec
/// (jamais bloquant, porté au journal de la veille).
pub type Annonce = Box<dyn Fn(&Avis) -> std::result::Result<String, String> + Send>;

/// Pilote : moteur + exécutant + journal.
pub struct Pilote {
    moteur: MoteurVeille,
    executant: Arc<dyn Executant>,
    journal: Option<Journal>,
    /// Lignes récentes (état, MCP), les plus anciennes d'abord.
    lignes: VecDeque<String>,
    /// Affichage des avis (toasts).
    annonce: Option<Annonce>,
    /// Sortie de veille de l'ordinateur reçue depuis le dernier
    /// [`Pilote::prendre_reprise`].
    reprise: bool,
    /// Volume arrivé depuis le dernier [`Pilote::prendre_volumes`].
    volumes: Vec<char>,
    signature: BTreeMap<PathBuf, Option<String>>,
    /// Volumes attendus, contrôlés avant chaque lancement ; aucun : pas de
    /// contrôle.
    attendus: Option<Arc<VolumesAttendus>>,
    /// Dernier refus écrit par profil : un disque inattendu laissé branché n'est
    /// signalé qu'une fois, pas à chaque nouvel essai.
    refus_volume: BTreeMap<CleProfil, String>,
}

/// Nombre de lignes récentes gardées en mémoire.
const LIGNES_GARDEES: usize = 200;

impl Pilote {
    /// Pilote pour un moteur et un exécutant ; `journal` : journal ouvert de
    /// la veille (aucun dans le serveur MCP).
    pub fn nouveau(
        moteur: MoteurVeille,
        executant: Arc<dyn Executant>,
        journal: Option<Journal>,
    ) -> Self {
        Pilote {
            moteur,
            executant,
            journal,
            lignes: VecDeque::new(),
            annonce: None,
            reprise: false,
            volumes: Vec::new(),
            signature: BTreeMap::new(),
            attendus: None,
            refus_volume: BTreeMap::new(),
        }
    }

    /// Volumes attendus, à contrôler avant chaque lancement.
    pub fn definir_volumes(&mut self, v: Arc<VolumesAttendus>) {
        self.attendus = Some(v);
        self.noter_volumes();
    }

    /// Retient les volumes déjà présents des profils actifs, sauf ceux des
    /// côtés surveillés : la source « fichiers » s'en charge.
    fn noter_volumes(&self) {
        let Some(v) = &self.attendus else { return };
        let mut a_noter = Vec::new();
        for (cle, p, f) in self.moteur.profils_actifs() {
            a_noter.extend(
                places(&cle, p, &f)
                    .into_iter()
                    .filter(|x| !super::fichiers::cote_surveille(p, x.cote)),
            );
        }
        v.noter_presents(a_noter);
    }

    /// Contrôle des volumes d'une demande, juste avant son lancement : c'est la
    /// seule garde valable pour tous les déclencheurs et les deux côtés.
    fn controler_volumes(&mut self, d: &Demande) -> std::result::Result<(), Refus> {
        let (Some(v), Some((p, f))) = (&self.attendus, self.moteur.profil(&d.profil)) else {
            return Ok(());
        };
        let designe = volume_designe(p, &d.declencheur);
        for l in v.controler(&places(&d.profil, p, f), designe)? {
            self.info(&l);
        }
        self.refus_volume.remove(&d.profil);
        Ok(())
    }

    /// Signale un disque inattendu : au journal et par un avis, une fois tant que
    /// la raison ne change pas (`insister` : à chaque fois).
    fn signaler_volume(&mut self, cle: &CleProfil, raison: &str, insister: bool) {
        let ancien = self.refus_volume.insert(cle.clone(), raison.to_string());
        if ancien.as_deref() == Some(raison) && !insister {
            return;
        }
        let profil = self.nom(cle);
        self.avertissement(&format!("{profil} : {raison}"));
        self.aviser(&Avis::Refuse {
            profil,
            raison: raison.to_string(),
        });
    }

    /// Moteur et premier chargement : crée le moteur, puis applique
    /// `chargement` (profils invalides compris) et l'écrit au journal.
    pub fn depuis_chargement(
        config: &ConfigVeille,
        chargement: Chargement,
        horloge: Arc<dyn Horloge>,
        executant: Arc<dyn Executant>,
        journal: Option<Journal>,
    ) -> Result<Self> {
        let moteur = MoteurVeille::nouveau(config, Vec::new(), horloge)?;
        let mut p = Pilote::nouveau(moteur, executant, journal);
        p.appliquer_chargement(chargement);
        Ok(p)
    }

    /// Fonction qui affiche les avis ([`Avis`]) ; aucune : avis au journal
    /// seulement.
    pub fn definir_annonce(&mut self, f: Annonce) {
        self.annonce = Some(f);
    }

    /// Montre un avis ; le résultat est noté au journal de la veille.
    pub fn aviser(&mut self, a: &Avis) {
        let Some(r) = self.annonce.as_ref().map(|f| f(a)) else {
            return;
        };
        let quoi = match a {
            Avis::Debut { profil, .. } => format!("avis de début de {profil}"),
            Avis::Manquees { profil, .. } => format!("avis d'exécution manquée de {profil}"),
            Avis::Refuse { profil, .. } => format!("avis de lancement refusé de {profil}"),
            Avis::RaccourciInactif { profil, .. } => {
                format!("avis de raccourci inactif de {profil}")
            }
        };
        match r {
            Ok(m) | Err(m) => self.info(&format!("{quoi} : {m}")),
        }
    }

    /// Vrai si l'ordinateur est sorti de veille depuis le dernier appel.
    pub fn prendre_reprise(&mut self) -> bool {
        std::mem::take(&mut self.reprise)
    }

    /// Lettres des volumes arrivés depuis le dernier appel.
    pub fn prendre_volumes(&mut self) -> Vec<char> {
        std::mem::take(&mut self.volumes)
    }

    pub fn moteur(&self) -> &MoteurVeille {
        &self.moteur
    }

    pub fn moteur_mut(&mut self) -> &mut MoteurVeille {
        &mut self.moteur
    }

    /// Lignes récentes du journal de la veille.
    pub fn lignes(&self) -> Vec<String> {
        self.lignes.iter().cloned().collect()
    }

    /// Journal de la veille (fin : [`Journal::terminer`]).
    pub fn journal_mut(&mut self) -> Option<&mut Journal> {
        self.journal.as_mut()
    }

    fn ecrire(&mut self, niveau: Niveau, m: &str) {
        if let Some(j) = self.journal.as_mut() {
            match niveau {
                Niveau::Info => j.info(m),
                Niveau::Avertissement => j.avertissement(m),
                Niveau::Erreur => j.erreur(m),
            }
        }
        let prefixe = match niveau {
            Niveau::Info => "",
            Niveau::Avertissement => "AVERTISSEMENT : ",
            Niveau::Erreur => "ERREUR : ",
        };
        self.lignes.push_back(format!("{prefixe}{m}"));
        while self.lignes.len() > LIGNES_GARDEES {
            self.lignes.pop_front();
        }
    }

    /// Ligne d'information au journal de la veille.
    pub fn info(&mut self, m: &str) {
        self.ecrire(Niveau::Info, m);
    }

    /// Ligne d'avertissement au journal de la veille.
    pub fn avertissement(&mut self, m: &str) {
        self.ecrire(Niveau::Avertissement, m);
    }

    /// Ligne d'erreur au journal de la veille.
    pub fn erreur(&mut self, m: &str) {
        self.ecrire(Niveau::Erreur, m);
    }

    /// Remplace les profils surveillés et note les changements.
    pub fn appliquer_chargement(&mut self, c: Chargement) {
        self.signature = c.signature;
        let messages = self.moteur.recharger(c.profils, c.invalides);
        for m in messages {
            if m.contains("désactivé") {
                self.ecrire(Niveau::Erreur, &m);
            } else {
                self.ecrire(Niveau::Info, &m);
            }
        }
        self.noter_volumes();
    }

    /// Vrai si les fichiers de `fichiers` diffèrent du dernier chargement
    /// (ajout, retrait, contenu).
    pub fn a_change(&self, fichiers: &[PathBuf]) -> bool {
        if fichiers.len() != self.signature.len() {
            return true;
        }
        fichiers.iter().any(|f| match self.signature.get(f) {
            None => true,
            Some(t) => std::fs::read_to_string(f).ok() != *t,
        })
    }

    /// Nom d'un profil d'après sa clé (journal).
    fn nom(&self, cle: &syncrust_core::CleProfil) -> String {
        self.moteur.nom_profil(cle).unwrap_or_else(|| "?".into())
    }

    /// Traite un événement et exécute les décisions. Renvoie les décisions
    /// (y compris celles qui découlent d'un refus de lancement).
    pub fn traiter(&mut self, e: Evenement) -> Vec<Decision> {
        match &e {
            Evenement::Volume {
                lettre,
                etiquette,
                numero_serie,
                pret,
            } => {
                let m = if *pret {
                    format!("volume {lettre}: arrivé (étiquette « {etiquette} », numéro {numero_serie})")
                } else {
                    format!("volume {lettre}: arrivé mais illisible (verrouillé ?) : en attente")
                };
                self.info(&m);
                if *pret {
                    self.volumes.push(*lettre);
                }
            }
            Evenement::SurveillancePerdue {
                profil, message, ..
            } => {
                let m = format!("{} : {message}", self.nom(profil));
                self.avertissement(&m);
            }
            Evenement::SurveillanceRetablie {
                profil,
                message,
                volume_inconnu,
                ..
            } => {
                self.refus_volume.remove(profil);
                let m = format!("{} : {message}", self.nom(profil));
                if *volume_inconnu {
                    self.avertissement(&m);
                } else {
                    self.info(&m);
                }
            }
            Evenement::VolumeInattendu {
                profil, message, ..
            } => self.signaler_volume(profil, message, false),
            Evenement::Reprise => {
                self.reprise = true;
                self.info("sortie de veille de l'ordinateur");
            }
            Evenement::FinExecution { profil, code, .. } => {
                let m = format!("fin de {} : code {code}", self.nom(profil));
                if *code >= 2 {
                    self.ecrire(Niveau::Avertissement, &m);
                } else {
                    self.info(&m);
                }
                // Destination créée par cette première exécution.
                self.noter_volumes();
            }
            _ => {}
        }
        let raccourci_refuse = matches!(e, Evenement::RaccourciRefuse { .. });
        let decisions = self.moteur.traiter(e);
        if raccourci_refuse {
            // Déclencheur inactif (§5.4) : erreur au journal et avis.
            for d in &decisions {
                if let Decision::Ignorer { profil, raison } = d {
                    let profil = self.nom(profil);
                    self.erreur(&format!("{profil} : {raison}"));
                    self.aviser(&Avis::RaccourciInactif {
                        profil,
                        raison: raison.clone(),
                    });
                }
            }
            return decisions;
        }
        self.executer(decisions)
    }

    /// Exécute des décisions du moteur.
    pub fn executer(&mut self, decisions: Vec<Decision>) -> Vec<Decision> {
        let mut a_faire: VecDeque<Decision> = decisions.into();
        let mut faites = Vec::new();
        while let Some(d) = a_faire.pop_front() {
            match &d {
                Decision::Lancer(demande) => {
                    let nom = self.nom(&demande.profil);
                    let decl = demande.declencheur.vers_argument();
                    if self.executant.est_occupe(&demande.profil) {
                        let raison = syncrust_core::exclusion::MESSAGE_OCCUPE;
                        self.ecrire(
                            Niveau::Avertissement,
                            &format!("{nom} ({decl}) non lancé : {raison}"),
                        );
                        a_faire.extend(self.moteur.refuser(&demande.profil, raison));
                    } else if let Err(Refus(raison)) = self.controler_volumes(demande) {
                        // Un raccourci est refusé lui aussi : la touche ne dit pas
                        // que l'utilisateur a vu quel disque est branché.
                        let raccourci =
                            matches!(demande.declencheur, Declenchement::Raccourci { .. });
                        self.signaler_volume(&demande.profil, &raison, raccourci);
                        a_faire.extend(self.moteur.refuser(&demande.profil, &raison));
                    } else {
                        if demande.interactif {
                            self.aviser(&Avis::Debut {
                                profil: nom.clone(),
                                declencheur: decl.clone(),
                            });
                        }
                        match self.executant.lancer(demande) {
                            Ok(l) => {
                                let pid = l
                                    .pid
                                    .map(|p| format!(", processus {p}"))
                                    .unwrap_or_default();
                                self.info(&format!("lancement de {nom} ({decl}{pid})"));
                            }
                            Err(e) => {
                                let raison = e.to_string();
                                self.erreur(&format!(
                                    "lancement de {nom} ({decl}) impossible : {raison}"
                                ));
                                a_faire.extend(self.moteur.refuser(&demande.profil, &raison));
                            }
                        }
                    }
                }
                Decision::MettreEnFile(demande) => {
                    let nom = self.nom(&demande.profil);
                    self.info(&format!(
                        "{nom} ({}) mis en file d'attente",
                        demande.declencheur.vers_argument()
                    ));
                }
                Decision::Refuser { profil, raison } => {
                    let profil = self.nom(profil);
                    self.avertissement(&format!("{profil} : {raison}"));
                    self.aviser(&Avis::Refuse {
                        profil,
                        raison: raison.clone(),
                    });
                }
                Decision::Ignorer { profil, raison } => {
                    let nom = self.nom(profil);
                    self.info(&format!("{nom} : demande ignorée : {raison}"));
                }
            }
            faites.push(d);
        }
        faites
    }
}

/// Période maximale sans réveil de la boucle (contrôle des rechargements).
pub const REVEIL_MAX: Duration = Duration::from_secs(5);

/// Boucle de la veille : reçoit les événements, réveille le moteur à ses
/// échéances (horloge réelle) et appelle `apres` après chaque tour (écriture
/// de l'état, rechargement). S'arrête sur [`Evenement::Arret`], quand le
/// canal est fermé, ou quand `apres` renvoie faux.
///
/// Horloge simulée (`temps_reel` faux) : aucun [`Evenement::Tic`] n'est
/// produit par la boucle ; le temps n'avance que sur demande (MCP).
pub fn boucle(
    pilote: &Mutex<Pilote>,
    reception: &mpsc::Receiver<Evenement>,
    horloge: &dyn Horloge,
    temps_reel: bool,
    mut apres: impl FnMut(&mut Pilote) -> bool,
) {
    loop {
        let attente = if temps_reel {
            let p = pilote.lock().unwrap_or_else(|e| e.into_inner());
            match p.moteur().prochaine_echeance() {
                Some(t) => (t - horloge.maintenant())
                    .to_std()
                    .unwrap_or(Duration::ZERO)
                    .min(REVEIL_MAX),
                None => REVEIL_MAX,
            }
        } else {
            REVEIL_MAX
        };
        let e = match reception.recv_timeout(attente) {
            Ok(Evenement::Arret) => return,
            Ok(e) => Some(e),
            Err(mpsc::RecvTimeoutError::Timeout) => temps_reel.then_some(Evenement::Tic),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let mut p = pilote.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = e {
            p.traiter(e);
            if temps_reel {
                // Échéances atteintes pendant le traitement.
                let maintenant = horloge.maintenant();
                if p.moteur()
                    .prochaine_echeance()
                    .is_some_and(|t| t <= maintenant)
                {
                    p.traiter(Evenement::Tic);
                }
            }
        }
        if !apres(&mut p) {
            return;
        }
    }
}
