//! Emplacement en mémoire, avec pannes simulées (`docs/PLAN_v0.4.md` §1.3).
//!
//! Sert aux tests du moteur générique sans réseau : arborescence en mémoire
//! (noms sensibles à la casse, comme un serveur Unix), capacités réglables,
//! pannes injectables et compteur d'appels (une simulation ne doit faire
//! aucun appel d'écriture). Il applique les mêmes règles qu'un vrai emplacement
//! distant :
//!
//! - écriture par `<nom>.syncrust.tmp` puis renommage ; le fichier final n'est
//!   jamais tronqué ;
//! - remplacement : renommage écrasant atomique si la capacité existe, sinon
//!   mise de côté `<nom>.ancien.syncrust.tmp` (§5.1) ; version (`$SRV$`)
//!   déplacée seulement après un temporaire complet ;
//! - coupure en cours de transfert : reconnexion et reprise à la position
//!   confirmée (au plus `essais` fois), puis erreur ; d'une exécution à l'autre,
//!   reprise du temporaire si elle est autorisée et que le recouvrement est bon ;
//! - [`Emplacement::renommer`] n'écrase jamais.
//!
//! [`EmplacementMemoire`] est une poignée partagée (`Clone`) : un test garde une
//! copie pour inspecter le contenu après une exécution. [`FabriqueMemoire`]
//! sert ces emplacements au moteur à la place des clients réseau.

use crate::distant::{CibleDistante, ContexteDistant, FabriqueDistant, Ouverture};
use crate::emplacement::{
    Capacites, Ecriture, ElementDistant, Emplacement, ErreurEmplacement, MetaSource, NatureElement,
    OptionsEcriture, Source,
};
use crate::erreur::{Erreur, Result};
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::profil::OptionsDistant;
use crate::scan::ResultatScan;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Suffixe des temporaires d'écriture.
pub const SUFFIXE_TEMPORAIRE: &str = ".syncrust.tmp";
/// Suffixe des mises de côté (ancien contenu pendant un remplacement).
pub const SUFFIXE_MISE_DE_COTE: &str = ".ancien.syncrust.tmp";
/// Taille maximale comparée lors du contrôle de recouvrement d'une reprise.
const RECOUVREMENT_MAX: u64 = 1024 * 1024;

/// Élément de l'arborescence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Noeud {
    Dossier {
        mtime: Option<i64>,
    },
    Fichier {
        contenu: Vec<u8>,
        mtime: Option<i64>,
    },
    /// Lien symbolique (jamais suivi).
    Lien {
        cible: String,
    },
    /// Élément spécial (périphérique, tube…), listé comme
    /// [`NatureElement::Autre`].
    Special,
}

/// Pannes simulées. `Default` : aucune panne.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PannesMemoire {
    /// Chaque transfert d'écriture est coupé après ce nombre d'octets reçus
    /// dans la tentative en cours (le temporaire garde ce qui est reçu).
    pub couper_apres_octets: Option<u64>,
    /// La coupure ne se produit qu'une fois (la reprise réussit ensuite).
    pub une_fois: bool,
    /// Chaque lecture (`ouvrir_lecture`) échoue après ce nombre d'octets lus.
    pub couper_lecture_apres_octets: Option<u64>,
    /// Le renommage écrasant est refusé même si la capacité est annoncée :
    /// le remplacement passe par la mise de côté.
    pub refuser_renommage_ecrasant: bool,
    /// Les dates ne peuvent pas être posées (`poser_date` renvoie `Ok(false)`).
    pub dates_non_posables: bool,
    /// Le renommage final (temporaire vers fichier) échoue : l'ancien contenu
    /// est remis en place et le temporaire supprimé.
    pub echec_renommage_final: bool,
    /// Arrêt brutal juste après la mise de côté : erreur fatale, rien n'est
    /// remis en place (reste `X.ancien.syncrust.tmp` et `X.syncrust.tmp`,
    /// pas de `X`), comme après une coupure définitive ou un arrêt du processus.
    pub arret_apres_mise_de_cote: bool,
    /// Connexion perdue : toute opération renvoie une erreur fatale.
    pub connexion_perdue: bool,
    /// La connexion est perdue après ce nombre d'opérations d'écriture réussies.
    pub perdre_connexion_apres: Option<usize>,
    /// Chemins relatifs dont l'écriture ou la suppression est refusée
    /// (erreur non fatale).
    pub chemins_refuses: Vec<String>,
    /// Les listes de dossiers (`lister_dossier`) échouent (erreur non fatale)
    /// une fois ce nombre de listes faites : liste en direct en panne après
    /// le scan.
    pub refuser_listes_apres: Option<usize>,
}

/// Compteur des appels reçus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Appels {
    pub listes: usize,
    pub lectures: usize,
    pub ecritures: usize,
    pub creations_dossier: usize,
    pub suppressions: usize,
    pub renommages: usize,
    pub poses_date: usize,
    pub restaurations: usize,
    /// Lectures d'un seul élément (`lire_element`).
    pub elements: usize,
}

impl Appels {
    /// Appels qui modifient l'emplacement (y compris ceux qui ont échoué).
    pub fn modifications(&self) -> usize {
        self.ecritures
            + self.creations_dossier
            + self.suppressions
            + self.renommages
            + self.poses_date
            + self.restaurations
    }
}

/// État partagé d'un emplacement en mémoire.
#[derive(Debug, Clone)]
pub struct EtatMemoire {
    pub nom: String,
    /// La racine existe (sinon elle se liste vide ; `creer_dossier("")` la crée).
    pub racine_existe: bool,
    /// Éléments, par chemin relatif exact (séparateur `/`, sans `/` final).
    pub noeuds: BTreeMap<String, Noeud>,
    pub capacites: Capacites,
    pub pannes: PannesMemoire,
    pub appels: Appels,
    /// Reconnexions et reprises permises après une coupure.
    pub essais: u32,
    /// Les dates listées sont arrondies à la minute et marquées `date_approx`
    /// (liste FTP `LIST`).
    pub dates_approx: bool,
    /// Avertissements à signaler au rapport (`prendre_avertissements`), posés
    /// par [`EmplacementMemoire::signaler`].
    pub avertissements: Vec<String>,
    /// Coupures déjà produites (pour `une_fois`).
    coupures: usize,
    /// Écritures réussies (pour `perdre_connexion_apres`).
    ecritures_reussies: usize,
}

/// Emplacement en mémoire (poignée partagée).
#[derive(Debug, Clone)]
pub struct EmplacementMemoire {
    etat: Arc<Mutex<EtatMemoire>>,
}

fn parent(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or("", |(p, _)| p)
}

fn nom_simple(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or(chemin, |(_, n)| n)
}

fn secondes(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn normaliser(chemin: &str) -> String {
    chemin.trim_matches('/').to_string()
}

impl EtatMemoire {
    fn verifier_connexion(&self) -> std::result::Result<(), ErreurEmplacement> {
        if self.pannes.connexion_perdue {
            return Err(ErreurEmplacement::fatale(format!(
                "connexion perdue avec memoire://{} : exécution interrompue",
                self.nom
            )));
        }
        Ok(())
    }

    fn dossier_existe(&self, chemin: &str) -> bool {
        if chemin.is_empty() {
            return self.racine_existe;
        }
        self.racine_existe && matches!(self.noeuds.get(chemin), Some(Noeud::Dossier { .. }))
    }

    fn existe(&self, chemin: &str) -> bool {
        chemin.is_empty() && self.racine_existe || self.noeuds.contains_key(chemin)
    }

    fn refuse(&self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        if self.pannes.chemins_refuses.iter().any(|c| c == chemin) {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : permission refusée (panne simulée)"
            )));
        }
        Ok(())
    }

    fn noter_ecriture_reussie(&mut self) {
        self.ecritures_reussies += 1;
        if let Some(n) = self.pannes.perdre_connexion_apres {
            if self.ecritures_reussies >= n {
                self.pannes.connexion_perdue = true;
            }
        }
    }

    fn creer_dossiers(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        self.racine_existe = true;
        let mut courant = String::new();
        for c in chemin.split('/').filter(|c| !c.is_empty()) {
            if !courant.is_empty() {
                courant.push('/');
            }
            courant.push_str(c);
            match self.noeuds.get(&courant) {
                Some(Noeud::Dossier { .. }) => {}
                Some(_) => {
                    return Err(ErreurEmplacement::simple(format!(
                        "{courant} existe et n'est pas un dossier"
                    )))
                }
                None => {
                    self.noeuds
                        .insert(courant.clone(), Noeud::Dossier { mtime: None });
                }
            }
        }
        Ok(())
    }

    /// Déplace `de` (et sa descendance) vers `vers`, sans jamais écraser.
    fn deplacer(&mut self, de: &str, vers: &str) -> std::result::Result<(), ErreurEmplacement> {
        if !self.noeuds.contains_key(de) {
            return Err(ErreurEmplacement::simple(format!("{de} : introuvable")));
        }
        if self.existe(vers) {
            return Err(ErreurEmplacement::simple(format!(
                "{vers} existe déjà : renommage refusé (jamais d'écrasement)"
            )));
        }
        if !self.dossier_existe(parent(vers)) {
            return Err(ErreurEmplacement::simple(format!(
                "{vers} : dossier parent absent"
            )));
        }
        let prefixe = format!("{de}/");
        let cles: Vec<String> = self
            .noeuds
            .keys()
            .filter(|k| *k == de || k.starts_with(&prefixe))
            .cloned()
            .collect();
        for k in cles {
            if let Some(n) = self.noeuds.remove(&k) {
                let nouvelle = format!("{vers}{}", &k[de.len()..]);
                self.noeuds.insert(nouvelle, n);
            }
        }
        Ok(())
    }

    fn contenu_fichier(&self, chemin: &str) -> Option<&Vec<u8>> {
        match self.noeuds.get(chemin) {
            Some(Noeud::Fichier { contenu, .. }) => Some(contenu),
            _ => None,
        }
    }

    /// Le transfert est-il coupé après `recus` octets dans cette tentative ?
    fn coupure(&self) -> Option<u64> {
        let n = self.pannes.couper_apres_octets?;
        if self.pannes.une_fois && self.coupures > 0 {
            return None;
        }
        Some(n)
    }
}

impl EmplacementMemoire {
    /// Emplacement vide (racine existante), capacités d'un serveur SFTP
    /// complet : lecture, dates exactes, renommage écrasant, reprise.
    pub fn nouveau(nom: &str) -> EmplacementMemoire {
        EmplacementMemoire {
            etat: Arc::new(Mutex::new(EtatMemoire {
                nom: nom.to_string(),
                racine_existe: true,
                noeuds: BTreeMap::new(),
                capacites: Capacites {
                    lecture: true,
                    dates_exactes: true,
                    renommage_ecrasant: true,
                    reprise: true,
                    versions_internes: false,
                },
                pannes: PannesMemoire::default(),
                appels: Appels::default(),
                essais: 3,
                dates_approx: false,
                avertissements: Vec::new(),
                coupures: 0,
                ecritures_reussies: 0,
            })),
        }
    }

    /// Pose un avertissement que [`Emplacement::prendre_avertissements`] rendra
    /// (simule un client qui signale un incident après le scan).
    pub fn signaler(&self, message: &str) {
        self.etat().avertissements.push(message.to_string());
    }

    /// Accès à l'état (réglages, pannes, inspection). Un verrou empoisonné
    /// (panique d'un autre fil de test) est repris tel quel.
    pub fn etat(&self) -> MutexGuard<'_, EtatMemoire> {
        self.etat.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ajoute un fichier (dossiers parents créés).
    pub fn ajouter_fichier(&self, chemin: &str, contenu: &[u8], mtime: i64) {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        let _ = e.creer_dossiers(parent(&chemin));
        e.noeuds.insert(
            chemin,
            Noeud::Fichier {
                contenu: contenu.to_vec(),
                mtime: Some(mtime),
            },
        );
    }

    /// Ajoute un dossier (et ses parents).
    pub fn ajouter_dossier(&self, chemin: &str) {
        let _ = self.etat().creer_dossiers(&normaliser(chemin));
    }

    /// Ajoute un élément spécial (parents créés).
    pub fn ajouter_special(&self, chemin: &str) {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        let _ = e.creer_dossiers(parent(&chemin));
        e.noeuds.insert(chemin, Noeud::Special);
    }

    /// Ajoute un lien symbolique (parents créés).
    pub fn ajouter_lien(&self, chemin: &str, cible: &str) {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        let _ = e.creer_dossiers(parent(&chemin));
        e.noeuds.insert(
            chemin,
            Noeud::Lien {
                cible: cible.to_string(),
            },
        );
    }

    /// Contenu d'un fichier.
    pub fn contenu(&self, chemin: &str) -> Option<Vec<u8>> {
        self.etat().contenu_fichier(&normaliser(chemin)).cloned()
    }

    /// Date d'un élément.
    pub fn mtime(&self, chemin: &str) -> Option<i64> {
        match self.etat().noeuds.get(&normaliser(chemin)) {
            Some(Noeud::Fichier { mtime, .. }) | Some(Noeud::Dossier { mtime }) => *mtime,
            _ => None,
        }
    }

    /// Tous les chemins présents, triés.
    pub fn chemins(&self) -> Vec<String> {
        self.etat().noeuds.keys().cloned().collect()
    }

    /// Compteur des appels.
    pub fn appels(&self) -> Appels {
        self.etat().appels
    }

    /// Applique des pannes (remplace les précédentes ; remet à zéro la coupure unique).
    pub fn configurer(&self, pannes: PannesMemoire) {
        let mut e = self.etat();
        e.pannes = pannes;
        e.coupures = 0;
        e.ecritures_reussies = 0;
    }

    /// Écrit le temporaire `tmp` depuis `source` (position de départ
    /// `depart`), avec coupures, reconnexions et reprises. Renvoie la taille
    /// finale du temporaire, le nombre de reconnexions et la position de la
    /// première reprise dans l'exécution (0 si aucune).
    fn transferer(
        e: &mut EtatMemoire,
        tmp: &str,
        source: &mut dyn Source,
        depart: u64,
    ) -> std::result::Result<(u64, u32, u64), ErreurEmplacement> {
        let mut confirme = depart;
        let mut reconnexions = 0u32;
        let mut premiere_reprise = 0u64;
        let mut tampon = vec![0u8; 8192];
        loop {
            let limite = e.coupure();
            let mut recus_tentative = 0u64;
            let coupe = loop {
                let n = source.read(&mut tampon).map_err(|x| {
                    ErreurEmplacement::simple(format!("lecture de la source : {x}"))
                })?;
                if n == 0 {
                    break false;
                }
                let mut bloc = &tampon[..n];
                let mut coupe = false;
                if let Some(l) = limite {
                    let reste = l.saturating_sub(recus_tentative);
                    if bloc.len() as u64 > reste {
                        bloc = &bloc[..reste as usize];
                        coupe = true;
                    }
                }
                if let Some(Noeud::Fichier { contenu, .. }) = e.noeuds.get_mut(tmp) {
                    contenu.extend_from_slice(bloc);
                }
                recus_tentative += bloc.len() as u64;
                confirme += bloc.len() as u64;
                if coupe {
                    break true;
                }
            };
            if !coupe {
                return Ok((confirme, reconnexions, premiere_reprise));
            }
            e.coupures += 1;
            if reconnexions >= e.essais || !e.capacites.reprise {
                return Err(ErreurEmplacement::simple(format!(
                    "{tmp} : transfert coupé après {confirme} octets (panne simulée), \
                     {reconnexions} reconnexion(s)"
                )));
            }
            reconnexions += 1;
            if premiere_reprise == 0 {
                premiere_reprise = confirme;
            }
            // Reprise à la position confirmée par le serveur (taille du temporaire).
            source
                .repositionner(confirme)
                .map_err(|x| ErreurEmplacement::simple(format!("reprise de la source : {x}")))?;
        }
    }

    /// Reprise d'un temporaire d'une exécution précédente : position de départ
    /// (0 si le temporaire est absent, plus long que la source, ou si son
    /// recouvrement ne correspond pas : il est alors vidé).
    fn position_reprise(
        e: &mut EtatMemoire,
        tmp: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        autorisee: bool,
    ) -> std::result::Result<u64, ErreurEmplacement> {
        let lu =
            |x: std::io::Error| ErreurEmplacement::simple(format!("lecture de la source : {x}"));
        let existant = e.contenu_fichier(tmp).cloned();
        let depart = match existant {
            Some(c) if autorisee && e.capacites.reprise && (c.len() as u64) < meta.taille => {
                let n = c.len() as u64;
                let k = n.min(RECOUVREMENT_MAX);
                let mut attendu = vec![0u8; k as usize];
                source.repositionner(n - k).map_err(lu)?;
                source.read_exact(&mut attendu).map_err(lu)?;
                if attendu[..] == c[(n - k) as usize..] {
                    n
                } else {
                    0
                }
            }
            _ => 0,
        };
        if depart == 0 {
            e.noeuds.insert(
                tmp.to_string(),
                Noeud::Fichier {
                    contenu: Vec::new(),
                    mtime: None,
                },
            );
        }
        source.repositionner(depart).map_err(lu)?;
        Ok(depart)
    }
}

impl Emplacement for EmplacementMemoire {
    fn description(&self) -> String {
        format!("memoire://{}", self.etat().nom)
    }

    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan> {
        crate::distant::scan::parcourir_arborescence(self, filtre)
    }

    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.creations_dossier += 1;
        e.verifier_connexion()?;
        e.refuse(&chemin)?;
        e.creer_dossiers(&chemin)?;
        e.noter_ecriture_reussie();
        Ok(())
    }

    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.ecritures += 1;
        e.verifier_connexion()?;
        e.refuse(&chemin)?;
        if chemin.is_empty() || !e.dossier_existe(parent(&chemin)) {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : dossier parent absent"
            )));
        }
        if matches!(
            e.noeuds.get(&chemin),
            Some(Noeud::Dossier { .. } | Noeud::Lien { .. } | Noeud::Special)
        ) {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} existe et n'est pas un fichier"
            )));
        }
        // 1. Temporaire (repris si autorisé), coupures et reprises.
        let tmp = format!("{chemin}{SUFFIXE_TEMPORAIRE}");
        let depart = Self::position_reprise(&mut e, &tmp, source, meta, options.reprise_autorisee)?;
        // Coupure définitive : erreur ; le temporaire reste (reprise possible
        // au passage suivant), le fichier final est intact.
        let (octets, reconnexions, reprise_interne) =
            Self::transferer(&mut e, &tmp, source, depart)?;
        // Reprise inter-exécutions d'abord, sinon première reprise de l'exécution.
        let repris_depuis = if depart > 0 { depart } else { reprise_interne };
        // 2. Date posée sur le temporaire.
        let date_posee = e.capacites.dates_exactes && !e.pannes.dates_non_posables;
        if let Some(Noeud::Fichier { mtime, .. }) = e.noeuds.get_mut(&tmp) {
            *mtime = date_posee.then(|| secondes(meta.mtime));
        }
        // 3. Version, renommage écrasant ou mise de côté.
        let existe = e.noeuds.contains_key(&chemin);
        let mut version = None;
        let mut mise_de_cote = None;
        if existe {
            if let Some(v) = &options.version {
                let v = normaliser(v);
                if let Err(x) = e
                    .creer_dossiers(parent(&v))
                    .and_then(|_| e.deplacer(&chemin, &v))
                {
                    e.noeuds.remove(&tmp);
                    return Err(x);
                }
                version = Some(v);
            } else if !(e.capacites.renommage_ecrasant && !e.pannes.refuser_renommage_ecrasant) {
                let m = format!("{chemin}{SUFFIXE_MISE_DE_COTE}");
                if e.noeuds.contains_key(&m) {
                    e.noeuds.remove(&m);
                }
                e.deplacer(&chemin, &m)?;
                if e.pannes.arret_apres_mise_de_cote {
                    e.pannes.connexion_perdue = true;
                    return Err(ErreurEmplacement::fatale(format!(
                        "connexion perdue avec memoire://{} après la mise de côté de {chemin} \
                         (panne simulée)",
                        e.nom
                    )));
                }
                mise_de_cote = Some(m);
            } else {
                // Renommage écrasant atomique.
                e.noeuds.remove(&chemin);
            }
        }
        // 4. Renommage final ; en cas d'échec, l'ancien contenu revient.
        let final_ok = !e.pannes.echec_renommage_final && e.deplacer(&tmp, &chemin).is_ok();
        if !final_ok {
            e.noeuds.remove(&tmp);
            let ancien = version.as_ref().or(mise_de_cote.as_ref()).cloned();
            if let Some(a) = ancien {
                if let Err(x) = e.deplacer(&a, &chemin) {
                    return Err(ErreurEmplacement::simple(format!(
                        "{chemin} : renommage final impossible, et l'ancien contenu n'a pas pu \
                         être remis en place : il est dans {a} ({x})"
                    )));
                }
            }
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : renommage final impossible (panne simulée), ancien contenu conservé"
            )));
        }
        // 5. Suppression de la mise de côté.
        if let Some(m) = mise_de_cote {
            e.noeuds.remove(&m);
        }
        e.noter_ecriture_reussie();
        Ok(Ecriture {
            octets,
            version: version.map(PathBuf::from),
            repris_depuis,
            reconnexions,
            date_posee,
        })
    }

    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.suppressions += 1;
        e.verifier_connexion()?;
        e.refuse(&chemin)?;
        match e.noeuds.get(&chemin) {
            None => {
                return Err(ErreurEmplacement::simple(format!("{chemin} : introuvable")));
            }
            Some(Noeud::Dossier { .. }) => {
                let prefixe = format!("{chemin}/");
                if e.noeuds.keys().any(|k| k.starts_with(&prefixe)) {
                    return Err(ErreurEmplacement::simple(format!(
                        "{chemin} : dossier non vide"
                    )));
                }
            }
            Some(_) if est_dossier => {
                return Err(ErreurEmplacement::simple(format!(
                    "{chemin} n'est pas un dossier"
                )));
            }
            Some(_) => {}
        }
        e.noeuds.remove(&chemin);
        e.noter_ecriture_reussie();
        Ok(None)
    }

    fn finaliser(&mut self, _journal: &mut Journal) -> std::result::Result<(), String> {
        Ok(())
    }

    fn abandonner(&mut self) {}

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        match self.etat().noeuds.get(&normaliser(chemin)) {
            Some(Noeud::Dossier { .. }) => Some(true),
            Some(Noeud::Fichier { .. }) => Some(false),
            _ => None,
        }
    }

    fn capacites(&self) -> Capacites {
        self.etat().capacites
    }

    fn lister_dossier(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Vec<ElementDistant>, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.listes += 1;
        e.verifier_connexion()?;
        if e.pannes
            .refuser_listes_apres
            .is_some_and(|n| e.appels.listes > n)
        {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : liste refusée (panne simulée)"
            )));
        }
        if chemin.is_empty() && !e.racine_existe {
            return Ok(Vec::new());
        }
        if !e.dossier_existe(&chemin) {
            return Err(ErreurEmplacement::simple(format!(
                "{chemin} : dossier absent"
            )));
        }
        let approx = e.dates_approx;
        let arrondir = |m: Option<i64>| m.map(|t| if approx { t - t.rem_euclid(60) } else { t });
        Ok(e.noeuds
            .iter()
            .filter(|(k, _)| !k.is_empty() && parent(k) == chemin)
            .map(|(k, n)| {
                let (nature, taille, mtime) = match n {
                    Noeud::Dossier { mtime } => (NatureElement::Dossier, 0, arrondir(*mtime)),
                    Noeud::Fichier { contenu, mtime } => (
                        NatureElement::Fichier,
                        contenu.len() as u64,
                        arrondir(*mtime),
                    ),
                    Noeud::Lien { .. } => (NatureElement::Lien, 0, None),
                    Noeud::Special => (NatureElement::Autre, 0, None),
                };
                ElementDistant {
                    nom: nom_simple(k).to_string(),
                    nature,
                    taille,
                    mtime,
                    date_approx: approx && nature != NatureElement::Lien,
                    date_au_jour: false,
                }
            })
            .collect())
    }

    fn lire_element(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Option<ElementDistant>, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.elements += 1;
        e.verifier_connexion()?;
        let approx = e.dates_approx;
        let arrondir = |m: Option<i64>| m.map(|t| if approx { t - t.rem_euclid(60) } else { t });
        let (nature, taille, mtime) = match e.noeuds.get(&chemin) {
            None => return Ok(None),
            Some(Noeud::Dossier { mtime }) => (NatureElement::Dossier, 0, arrondir(*mtime)),
            Some(Noeud::Fichier { contenu, mtime }) => (
                NatureElement::Fichier,
                contenu.len() as u64,
                arrondir(*mtime),
            ),
            Some(Noeud::Lien { .. }) => (NatureElement::Lien, 0, None),
            Some(Noeud::Special) => (NatureElement::Autre, 0, None),
        };
        Ok(Some(ElementDistant {
            nom: nom_simple(&chemin).to_string(),
            nature,
            taille,
            mtime,
            date_approx: approx && nature != NatureElement::Lien,
            date_au_jour: false,
        }))
    }

    fn racine_absente(&mut self) -> std::result::Result<bool, ErreurEmplacement> {
        let e = self.etat();
        e.verifier_connexion()?;
        Ok(!e.racine_existe)
    }

    fn ouvrir_lecture(
        &mut self,
        chemin: &str,
        position: u64,
    ) -> std::result::Result<Box<dyn Source + '_>, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.lectures += 1;
        e.verifier_connexion()?;
        let contenu = e
            .contenu_fichier(&chemin)
            .cloned()
            .ok_or_else(|| ErreurEmplacement::simple(format!("{chemin} : fichier introuvable")))?;
        let debut = (position as usize).min(contenu.len());
        Ok(Box::new(LectureMemoire {
            contenu: contenu[debut..].to_vec(),
            base: debut as u64,
            position: 0,
            coupure: e.pannes.couper_lecture_apres_octets,
            lus: 0,
        }))
    }

    fn renommer(&mut self, de: &str, vers: &str) -> std::result::Result<(), ErreurEmplacement> {
        let (de, vers) = (normaliser(de), normaliser(vers));
        let mut e = self.etat();
        e.appels.renommages += 1;
        e.verifier_connexion()?;
        e.refuse(&vers)?;
        e.deplacer(&de, &vers)?;
        e.noter_ecriture_reussie();
        Ok(())
    }

    fn poser_date(
        &mut self,
        chemin: &str,
        mtime: SystemTime,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let mut e = self.etat();
        e.appels.poses_date += 1;
        e.verifier_connexion()?;
        if !e.capacites.dates_exactes || e.pannes.dates_non_posables {
            return Ok(false);
        }
        match e.noeuds.get_mut(&chemin) {
            Some(Noeud::Fichier { mtime: m, .. }) | Some(Noeud::Dossier { mtime: m }) => {
                *m = Some(secondes(mtime));
                Ok(true)
            }
            _ => Err(ErreurEmplacement::simple(format!("{chemin} : introuvable"))),
        }
    }

    fn taille(&mut self, chemin: &str) -> std::result::Result<Option<u64>, ErreurEmplacement> {
        let chemin = normaliser(chemin);
        let e = self.etat();
        e.verifier_connexion()?;
        match e.noeuds.get(&chemin) {
            None => Ok(None),
            Some(Noeud::Fichier { contenu, .. }) => Ok(Some(contenu.len() as u64)),
            Some(_) => Err(ErreurEmplacement::simple(format!(
                "{chemin} n'est pas un fichier"
            ))),
        }
    }

    fn prendre_avertissements(&mut self) -> Vec<String> {
        std::mem::take(&mut self.etat().avertissements)
    }

    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        let mut messages = Vec::new();
        let mut e = self.etat();
        for m in chemins {
            e.appels.restaurations += 1;
            if let Err(x) = e.verifier_connexion() {
                messages.push(x.message);
                break;
            }
            let m = normaliser(m);
            let Some(x) = m.strip_suffix(SUFFIXE_MISE_DE_COTE).map(str::to_string) else {
                continue;
            };
            let message = if e.noeuds.contains_key(&x) {
                e.noeuds.remove(&m);
                format!("reste d'une exécution interrompue supprimé : {m}")
            } else {
                match e.deplacer(&m, &x) {
                    Ok(()) => format!("ancien contenu de {x} restauré (exécution interrompue)"),
                    Err(err) => format!("restauration de {x} impossible : {err}"),
                }
            };
            j.avertissement(&message);
            messages.push(message);
        }
        messages
    }
}

/// Lecture d'un fichier en mémoire, coupée au besoin.
struct LectureMemoire {
    contenu: Vec<u8>,
    /// Position du premier octet de `contenu` dans le fichier.
    base: u64,
    position: usize,
    coupure: Option<u64>,
    lus: u64,
}

impl Read for LectureMemoire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut n = buf.len().min(self.contenu.len() - self.position);
        if let Some(c) = self.coupure {
            if self.lus >= c && n > 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "lecture coupée (panne simulée)",
                ));
            }
            n = n.min((c - self.lus) as usize);
        }
        buf[..n].copy_from_slice(&self.contenu[self.position..self.position + n]);
        self.position += n;
        self.lus += n as u64;
        Ok(n)
    }
}

impl Source for LectureMemoire {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        if position < self.base {
            return Err(std::io::Error::other(
                "repositionnement avant le début de la lecture",
            ));
        }
        self.position = ((position - self.base) as usize).min(self.contenu.len());
        Ok(())
    }
}

/// Ouverture enregistrée par [`FabriqueMemoire`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OuvertureNotee {
    pub description: String,
    pub simulation: bool,
    pub plan_seul: bool,
}

/// Fabrique de test : sert des [`EmplacementMemoire`] enregistrés par URL
/// (`CibleDistante::description`, ex. `sftp://h:22/x`). Une cible inconnue
/// donne une erreur de connexion. Les ouvertures sont notées.
#[derive(Debug, Default)]
pub struct FabriqueMemoire {
    emplacements: Mutex<BTreeMap<String, EmplacementMemoire>>,
    ouvertures: Mutex<Vec<OuvertureNotee>>,
}

impl FabriqueMemoire {
    pub fn nouvelle() -> FabriqueMemoire {
        FabriqueMemoire::default()
    }

    /// Enregistre `e` pour l'URL `url` (analysée : ports par défaut compris).
    pub fn enregistrer(&self, url: &str, e: &EmplacementMemoire) -> Result<()> {
        let cible = crate::distant::analyser_url(url)?
            .ok_or_else(|| Erreur::Profil(format!("{url} n'est pas une URL distante")))?;
        self.emplacements
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .insert(cible.description(), e.clone());
        Ok(())
    }

    /// Ouvertures demandées, dans l'ordre.
    pub fn ouvertures(&self) -> Vec<OuvertureNotee> {
        self.ouvertures
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .clone()
    }
}

impl FabriqueDistant for FabriqueMemoire {
    fn ouvrir(
        &self,
        cible: &CibleDistante,
        _options: &OptionsDistant,
        ctx: &ContexteDistant,
        journal: &mut Journal,
    ) -> Result<Ouverture> {
        let description = cible.description();
        self.ouvertures
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .push(OuvertureNotee {
                description: description.clone(),
                simulation: ctx.simulation,
                plan_seul: ctx.plan_seul,
            });
        let e = self
            .emplacements
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .get(&description)
            .cloned()
            .ok_or_else(|| {
                Erreur::Distant(format!(
                    "connexion à {description} impossible : connexion refusée"
                ))
            })?;
        journal.info(&format!("Connexion {description} (emplacement en mémoire)"));
        Ok(Ouverture {
            emplacement: Box::new(e),
            avertissements: Vec::new(),
            cle_hote_memorisee: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const T: i64 = 1_700_000_000;

    fn meta(n: usize) -> MetaSource {
        MetaSource {
            taille: n as u64,
            mtime: UNIX_EPOCH + std::time::Duration::from_secs(T as u64),
        }
    }

    fn ecrire(
        e: &mut EmplacementMemoire,
        chemin: &str,
        contenu: &[u8],
        o: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        e.ecrire_fichier(
            chemin,
            &mut Cursor::new(contenu.to_vec()),
            &meta(contenu.len()),
            o,
        )
    }

    fn sans_temporaire(e: &EmplacementMemoire) {
        assert!(
            !e.chemins().iter().any(|c| c.ends_with(SUFFIXE_TEMPORAIRE)),
            "{:?}",
            e.chemins()
        );
    }

    #[test]
    fn ecriture_simple_avec_date_et_compteurs() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.creer_dossier("a/b").unwrap();
        let r = ecrire(&mut e, "a/b/f.txt", b"bonjour", &OptionsEcriture::default()).unwrap();
        assert_eq!((r.octets, r.repris_depuis, r.reconnexions), (7, 0, 0));
        assert!(r.date_posee);
        assert_eq!(e.contenu("a/b/f.txt").unwrap(), b"bonjour");
        assert_eq!(e.mtime("a/b/f.txt"), Some(T));
        assert_eq!(e.est_dossier("a/b"), Some(true));
        assert_eq!(e.est_dossier("a/b/f.txt"), Some(false));
        assert_eq!(e.taille("a/b/f.txt").unwrap(), Some(7));
        assert_eq!(e.taille("absent").unwrap(), None);
        sans_temporaire(&e);
        let a = e.appels();
        assert_eq!(
            (a.ecritures, a.creations_dossier, a.modifications()),
            (1, 1, 2)
        );
    }

    #[test]
    fn parent_absent_refuse() {
        let mut e = EmplacementMemoire::nouveau("m");
        let x = ecrire(&mut e, "a/f.txt", b"x", &OptionsEcriture::default()).unwrap_err();
        assert!(!x.fatale && x.message.contains("parent absent"));
        assert!(e.chemins().is_empty());
    }

    #[test]
    fn remplacement_ecrasant_ou_par_mise_de_cote() {
        for refuser in [false, true] {
            let mut e = EmplacementMemoire::nouveau("m");
            e.ajouter_fichier("f.txt", b"ancien", T - 10);
            e.configurer(PannesMemoire {
                refuser_renommage_ecrasant: refuser,
                ..Default::default()
            });
            ecrire(&mut e, "f.txt", b"nouveau", &OptionsEcriture::default()).unwrap();
            assert_eq!(e.contenu("f.txt").unwrap(), b"nouveau");
            assert_eq!(e.chemins(), vec!["f.txt".to_string()], "refuser={refuser}");
        }
    }

    #[test]
    fn echec_du_renommage_final_garde_l_ancien_contenu() {
        for ecrasant in [true, false] {
            let mut e = EmplacementMemoire::nouveau("m");
            e.etat().capacites.renommage_ecrasant = ecrasant;
            e.ajouter_fichier("f.txt", b"ancien", T - 10);
            e.configurer(PannesMemoire {
                echec_renommage_final: true,
                ..Default::default()
            });
            let x = ecrire(&mut e, "f.txt", b"nouveau", &OptionsEcriture::default());
            if ecrasant {
                // Le renommage écrasant a déjà retiré l'ancien : impossible à
                // remettre, mais rien n'a été tronqué non plus.
                assert!(x.is_err());
                continue;
            }
            let x = x.unwrap_err();
            assert!(x.message.contains("ancien contenu conservé"), "{x}");
            assert_eq!(e.contenu("f.txt").unwrap(), b"ancien");
            assert_eq!(e.chemins(), vec!["f.txt".to_string()]);
        }
    }

    #[test]
    fn version_deplacee_apres_le_temporaire_complet() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("d/f.txt", b"ancien", T - 10);
        let o = OptionsEcriture {
            version: Some("d/$SRV$/f.txt.v1".into()),
            ..Default::default()
        };
        let r = ecrire(&mut e, "d/f.txt", b"nouveau", &o).unwrap();
        assert_eq!(r.version, Some(PathBuf::from("d/$SRV$/f.txt.v1")));
        assert_eq!(e.contenu("d/$SRV$/f.txt.v1").unwrap(), b"ancien");
        assert_eq!(e.contenu("d/f.txt").unwrap(), b"nouveau");
        // Coupure définitive : la version n'est jamais créée.
        e.configurer(PannesMemoire {
            couper_apres_octets: Some(2),
            ..Default::default()
        });
        let o = OptionsEcriture {
            version: Some("d/$SRV$/f.txt.v2".into()),
            ..Default::default()
        };
        assert!(ecrire(&mut e, "d/f.txt", b"encore plus", &o).is_err());
        assert!(e.contenu("d/$SRV$/f.txt.v2").is_none());
        assert_eq!(e.contenu("d/f.txt").unwrap(), b"nouveau");
        // Création (pas d'ancien contenu) : pas de version.
        e.configurer(PannesMemoire::default());
        let r = ecrire(&mut e, "d/g.txt", b"g", &o).unwrap();
        assert_eq!(r.version, None);
    }

    #[test]
    fn coupure_puis_reprise_dans_l_execution() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin", b"ancien", T - 10);
        let contenu: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        e.configurer(PannesMemoire {
            couper_apres_octets: Some(10_000),
            une_fois: true,
            ..Default::default()
        });
        let r = ecrire(&mut e, "f.bin", &contenu, &OptionsEcriture::default()).unwrap();
        assert_eq!(
            (r.reconnexions, r.repris_depuis, r.octets),
            (1, 10_000, 50_000)
        );
        assert_eq!(e.contenu("f.bin").unwrap(), contenu);
        sans_temporaire(&e);
    }

    #[test]
    fn coupure_definitive_final_intact_temporaire_garde() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin", b"ancien", T - 10);
        e.configurer(PannesMemoire {
            couper_apres_octets: Some(3),
            ..Default::default()
        });
        let x = ecrire(
            &mut e,
            "f.bin",
            b"0123456789abcdef",
            &OptionsEcriture::default(),
        )
        .unwrap_err();
        assert!(!x.fatale && x.message.contains("coupé"), "{x}");
        assert_eq!(e.contenu("f.bin").unwrap(), b"ancien");
        // 1 + 3 essais de 3 octets.
        assert_eq!(e.contenu("f.bin.syncrust.tmp").unwrap(), b"0123456789ab");
        // Sans reprise possible : une seule tentative.
        let mut e = EmplacementMemoire::nouveau("m");
        e.etat().capacites.reprise = false;
        e.configurer(PannesMemoire {
            couper_apres_octets: Some(3),
            ..Default::default()
        });
        assert!(ecrire(&mut e, "f.bin", b"0123456789", &OptionsEcriture::default()).is_err());
        assert_eq!(e.contenu("f.bin.syncrust.tmp").unwrap(), b"012");
    }

    #[test]
    fn reprise_d_une_execution_a_l_autre() {
        let contenu = b"0123456789abcdefghij".to_vec();
        let autorisee = OptionsEcriture {
            reprise_autorisee: true,
            ..Default::default()
        };
        // Recouvrement correct : reprise à 8.
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin.syncrust.tmp", b"01234567", T);
        let r = ecrire(&mut e, "f.bin", &contenu, &autorisee).unwrap();
        assert_eq!(r.repris_depuis, 8);
        assert_eq!(e.contenu("f.bin").unwrap(), contenu);
        sans_temporaire(&e);
        // Recouvrement faux : recommencé à zéro.
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin.syncrust.tmp", b"0123XXXX", T);
        let r = ecrire(&mut e, "f.bin", &contenu, &autorisee).unwrap();
        assert_eq!(r.repris_depuis, 0);
        assert_eq!(e.contenu("f.bin").unwrap(), contenu);
        // Reprise non autorisée : recommencé à zéro.
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin.syncrust.tmp", b"01234567", T);
        let r = ecrire(&mut e, "f.bin", &contenu, &OptionsEcriture::default()).unwrap();
        assert_eq!(r.repris_depuis, 0);
        assert_eq!(e.contenu("f.bin").unwrap(), contenu);
        // Temporaire plus long que la source : recommencé.
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("f.bin.syncrust.tmp", &[b'z'; 40], T);
        let r = ecrire(&mut e, "f.bin", &contenu, &autorisee).unwrap();
        assert_eq!(r.repris_depuis, 0);
        assert_eq!(e.contenu("f.bin").unwrap(), contenu);
    }

    #[test]
    fn arret_apres_mise_de_cote_puis_restauration() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.etat().capacites.renommage_ecrasant = false;
        e.ajouter_fichier("f.txt", b"ancien", T - 10);
        e.configurer(PannesMemoire {
            arret_apres_mise_de_cote: true,
            ..Default::default()
        });
        let x = ecrire(&mut e, "f.txt", b"nouveau", &OptionsEcriture::default()).unwrap_err();
        assert!(x.fatale);
        assert!(e.contenu("f.txt").is_none());
        assert_eq!(e.contenu("f.txt.ancien.syncrust.tmp").unwrap(), b"ancien");
        // Toute opération suivante échoue (connexion perdue).
        assert!(e.lister_dossier("").unwrap_err().fatale);
        // Passage suivant : restauration.
        e.configurer(PannesMemoire::default());
        let mut j = Journal::new();
        let m = e.restaurer_mises_de_cote(&["f.txt.ancien.syncrust.tmp".into()], &mut j);
        assert_eq!(m.len(), 1);
        assert!(m[0].contains("restauré"), "{m:?}");
        assert_eq!(e.contenu("f.txt").unwrap(), b"ancien");
        // Reste à côté d'un fichier présent : supprimé.
        e.ajouter_fichier("g.txt", b"g", T);
        e.ajouter_fichier("g.txt.ancien.syncrust.tmp", b"vieux", T);
        let m = e.restaurer_mises_de_cote(&["g.txt.ancien.syncrust.tmp".into()], &mut j);
        assert!(m[0].contains("supprimé"));
        assert_eq!(e.contenu("g.txt").unwrap(), b"g");
        assert!(e.contenu("g.txt.ancien.syncrust.tmp").is_none());
    }

    #[test]
    fn renommer_n_ecrase_jamais() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("a/x.txt", b"x", T);
        e.ajouter_fichier("b.txt", b"b", T);
        assert!(e.renommer("b.txt", "a/x.txt").is_err());
        assert_eq!(e.contenu("a/x.txt").unwrap(), b"x");
        assert!(e.renommer("absent", "c").is_err());
        assert!(e.renommer("b.txt", "z/b.txt").is_err(), "parent absent");
        e.renommer("a", "c").unwrap();
        assert_eq!(e.contenu("c/x.txt").unwrap(), b"x");
        assert!(e.contenu("a/x.txt").is_none());
    }

    #[test]
    fn liste_lecture_et_liens() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("d/f.txt", b"abcdef", T + 59);
        e.ajouter_lien("d/lien", "/ailleurs");
        e.ajouter_dossier("d/s");
        let mut l = e.lister_dossier("d").unwrap();
        l.sort_by(|a, b| a.nom.cmp(&b.nom));
        assert_eq!(l.len(), 3);
        assert_eq!(
            (l[0].nom.as_str(), l[0].taille, l[0].mtime),
            ("f.txt", 6, Some(T + 59))
        );
        assert_eq!(l[1].nature, NatureElement::Lien);
        assert_eq!(l[2].nature, NatureElement::Dossier);
        assert_eq!(e.lister_dossier("").unwrap().len(), 1);
        assert!(e.lister_dossier("absent").is_err());
        e.etat().dates_approx = true;
        let l = e.lister_dossier("d").unwrap();
        let f = l.iter().find(|x| x.nom == "f.txt").unwrap();
        assert!(f.date_approx);
        assert_eq!(f.mtime, Some(T + 59 - (T + 59).rem_euclid(60)));
        // Lecture depuis une position, et repositionnement.
        let mut s = e.ouvrir_lecture("d/f.txt", 2).unwrap();
        let mut t = String::new();
        s.read_to_string(&mut t).unwrap();
        assert_eq!(t, "cdef");
        s.repositionner(4).unwrap();
        let mut t = String::new();
        s.read_to_string(&mut t).unwrap();
        assert_eq!(t, "ef");
        assert!(s.repositionner(1).is_err());
        drop(s);
        // Lecture coupée.
        e.configurer(PannesMemoire {
            couper_lecture_apres_octets: Some(3),
            ..Default::default()
        });
        let mut s = e.ouvrir_lecture("d/f.txt", 0).unwrap();
        let mut v = Vec::new();
        assert!(s.read_to_end(&mut v).is_err());
        assert_eq!(v, b"abc");
    }

    #[test]
    fn racine_absente_se_liste_vide_et_se_cree() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.etat().racine_existe = false;
        assert!(e.lister_dossier("").unwrap().is_empty());
        assert!(ecrire(&mut e, "f", b"x", &OptionsEcriture::default()).is_err());
        e.creer_dossier("").unwrap();
        ecrire(&mut e, "f", b"x", &OptionsEcriture::default()).unwrap();
    }

    #[test]
    fn suppression_et_pannes() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.ajouter_fichier("d/f.txt", b"x", T);
        assert!(e
            .supprimer("d", true)
            .unwrap_err()
            .message
            .contains("non vide"));
        e.configurer(PannesMemoire {
            chemins_refuses: vec!["d/f.txt".into()],
            ..Default::default()
        });
        assert!(!e.supprimer("d/f.txt", false).unwrap_err().fatale);
        e.configurer(PannesMemoire::default());
        e.supprimer("d/f.txt", false).unwrap();
        e.supprimer("d", true).unwrap();
        assert!(e.chemins().is_empty());
        assert!(e.supprimer("d", true).is_err());
        // Connexion perdue après une écriture réussie.
        e.configurer(PannesMemoire {
            perdre_connexion_apres: Some(1),
            ..Default::default()
        });
        e.creer_dossier("x").unwrap();
        let x = e.creer_dossier("y").unwrap_err();
        assert!(x.fatale && x.message.contains("connexion perdue"));
    }

    #[test]
    fn dates_non_posables() {
        let mut e = EmplacementMemoire::nouveau("m");
        e.configurer(PannesMemoire {
            dates_non_posables: true,
            ..Default::default()
        });
        let r = ecrire(&mut e, "f", b"x", &OptionsEcriture::default()).unwrap();
        assert!(!r.date_posee);
        assert_eq!(e.mtime("f"), None);
        assert!(!e.poser_date("f", UNIX_EPOCH).unwrap());
        e.configurer(PannesMemoire::default());
        assert!(e.poser_date("f", UNIX_EPOCH).unwrap());
        assert_eq!(e.mtime("f"), Some(0));
    }

    #[test]
    fn fabrique_sert_les_emplacements_enregistres() {
        let f = FabriqueMemoire::nouvelle();
        let e = EmplacementMemoire::nouveau("nas");
        f.enregistrer("sftp://nas/srv", &e).unwrap();
        let cible = crate::distant::analyser_url("sftp://nas:22/srv/")
            .unwrap()
            .unwrap();
        let ctx = ContexteDistant {
            simulation: true,
            plan_seul: false,
            coffre: None,
            dossier_donnees: None,
            confinement: None,
        };
        let mut j = Journal::new();
        let o = f
            .ouvrir(&cible, &OptionsDistant::default(), &ctx, &mut j)
            .unwrap();
        assert_eq!(o.emplacement.description(), "memoire://nas");
        let autre = crate::distant::analyser_url("sftp://nas/autre")
            .unwrap()
            .unwrap();
        let x = f
            .ouvrir(&autre, &OptionsDistant::default(), &ctx, &mut j)
            .err()
            .unwrap();
        assert!(matches!(x, Erreur::Distant(_)));
        assert_eq!(f.ouvertures().len(), 2);
        assert!(f.ouvertures()[0].simulation);
    }
}
