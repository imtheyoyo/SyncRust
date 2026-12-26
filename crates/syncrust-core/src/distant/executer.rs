//! Exécuteur générique entre deux emplacements (lot B, `docs/PLAN_v0.4.md`
//! §5), emprunté dès qu'un côté du profil est distant. Le chemin disque →
//! disque v0.3 (`executer::executer_session`) ne passe jamais par ici.
//!
//! Il reproduit les décisions et les effets de l'exécuteur v0.3 à travers le
//! trait [`Emplacement`] (vérifié par les scénarios de parité entre deux
//! `EmplacementLocal`, `tests/v04_parite.rs`) :
//!
//! - toutes les actions du plan dans les deux sens ; `CopierLien*`,
//!   `CopierSecurite*` et les liens physiques sont refusés (« non pris en
//!   charge » : la cohérence du profil les rend impossibles avec un côté
//!   distant) ;
//! - refus de toute écriture ou suppression à travers un lien (composant
//!   listé comme [`NatureElement::Lien`], dont les liens ignorés par le scan
//!   distant), avant même la simulation, comme en v0.3 ;
//! - versions `$SRV$` du côté versionné, même nom et même dossier qu'en v0.3
//!   (partie pure de `versions.rs`) : remplacement par
//!   `OptionsEcriture::version` (l'emplacement déplace l'ancien contenu après
//!   un temporaire complet), suppression par `creer_dossier` + `renommer` ;
//!   purge par `lister_dossier` + `supprimer` (un échec : avertissement) ;
//! - dossier à supprimer qui ne contient plus que des `$SRV$`, ou des éléments
//!   exclus ou ignorés : conservé, sans erreur ; en simulation, prédit comme en
//!   v0.3 (suppressions prévues par le plan) ;
//! - vérification après copie (`copie.verifier`, §5.5) : écriture dans
//!   `<nom>.syncrust.tmp`, hachage de la source au fil du transfert (relue si
//!   le transfert a été repositionné) comparé au fichier écrit relu, puis mise
//!   en place (version ou mise de côté, renommage) ; un échec final laisse la
//!   destination d'origine intacte ;
//! - `max_erreurs` ; erreur **fatale** d'un emplacement (connexion perdue,
//!   §5.7) : abandon (code 3), actions restantes non exécutées ;
//! - synchro : état de base tenu à jour action par action
//!   (`SuiviDistant::etat`), enregistré par le moteur en cas d'arrêt ou d'erreur ;
//! - reprise d'une exécution à l'autre : registre (`SuiviDistant::reprise`)
//!   tenu pour les fichiers d'au moins `reprise_seuil_mo` quand un côté est
//!   distant, autorisation par [`decider_reprise`] ; un temporaire laissé par
//!   un transfert coupé sans entrée au registre est supprimé ;
//! - table des dates (`SuiviDistant::dates`) : dates de référence des sources
//!   distantes, fichiers écrits côté distant notés (date relue si elle n'a pas
//!   été posée), suppressions retirées, identiques présumés adoptés ;
//! - simulation : aucun appel qui modifie un emplacement (seules des listes),
//!   ni le registre, ni la table.

use crate::distant::dates::TableDates;
use crate::distant::memoire::{SUFFIXE_MISE_DE_COTE, SUFFIXE_TEMPORAIRE};
use crate::distant::reprise::{decider_reprise, maintenant_secondes, RegistreReprise};
use crate::distant::{hacher_emplacement, CoteProfil, Racine};
use crate::emplacement::{
    ElementDistant, Emplacement, ErreurEmplacement, MetaSource, NatureElement, OptionsEcriture,
    Source,
};
use crate::etat::EtatEnCours;
use crate::executer::Rapport;
use crate::interruption::{controler_action, Interruption};
use crate::journal::Journal;
use crate::plan::{Action, Plan};
use crate::profil::{EmplacementVersions, OptionsDistant, Profil};
use crate::scan::{cle, CarteEntrees, Entree};
use crate::versions;
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Suivi d'une exécution distante, chargé et enregistré par le moteur : table
/// des dates et registre de reprise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuiviDistant {
    pub dates: TableDates,
    pub reprise: RegistreReprise,
    /// État de base tenu à jour action par action (synchro ; inactif par défaut).
    pub etat: EtatEnCours,
}

/// Échec d'une opération : simple (l'élément garde son ancien état,
/// l'exécution continue) ou fatal (emplacement hors d'usage : abandon).
enum Echec {
    Simple(String),
    Fatale(String),
    /// Vérification après copie toujours en échec après ce nombre de tentatives.
    Verification(u32),
}

impl From<ErreurEmplacement> for Echec {
    fn from(e: ErreurEmplacement) -> Self {
        if e.fatale {
            Echec::Fatale(e.message)
        } else {
            Echec::Simple(e.message)
        }
    }
}

type Res<T> = std::result::Result<T, Echec>;

fn rang(c: CoteProfil) -> usize {
    match c {
        CoteProfil::Gauche => 0,
        CoteProfil::Droite => 1,
    }
}

fn parent(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or("", |(p, _)| p)
}

fn nom_simple(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or(chemin, |(_, n)| n)
}

fn joindre(dossier: &str, nom: &str) -> String {
    if dossier.is_empty() {
        nom.to_string()
    } else {
        format!("{dossier}/{nom}")
    }
}

fn secondes_systeme(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn temps(secondes: i64) -> SystemTime {
    if secondes >= 0 {
        UNIX_EPOCH + Duration::from_secs(secondes as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secondes.unsigned_abs())
    }
}

/// Source qui hache ce qu'elle lit (vérification après copie). Un
/// repositionnement hors de la suite des octets lus invalide le hachage : la
/// source est alors relue.
struct SourceHachee<'s> {
    interne: &'s mut dyn Source,
    hacheur: blake3::Hasher,
    position: u64,
    valide: bool,
}

impl Read for SourceHachee<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.interne.read(buf)?;
        if self.valide {
            self.hacheur.update(&buf[..n]);
        }
        self.position += n as u64;
        Ok(n)
    }
}

impl Source for SourceHachee<'_> {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        if position != self.position {
            self.valide = false;
        }
        self.position = position;
        self.interne.repositionner(position)
    }
}

/// Exécution en cours.
struct Execution<'p, 'e> {
    p: &'p Profil,
    plan: &'p Plan,
    simulation: bool,
    cotes: [&'e mut dyn Emplacement; 2],
    /// Le côté est-il distant ?
    distant: [bool; 2],
    /// Listes des dossiers déjà lues (`None` : dossier absent ou illisible).
    listes: [HashMap<String, Option<Vec<ElementDistant>>>; 2],
    /// Suppressions prévues par le plan, par côté (prédiction de simulation).
    prevues: [BTreeSet<&'p str>; 2],
    suivi: &'p mut SuiviDistant,
    /// La racine du côté existe (créée, pour un côté distant, avant sa
    /// première écriture).
    racine_prete: [bool; 2],
    /// L'ancien contenu de la destination en cours a été mis de côté et n'a
    /// pas pu être remis à sa place.
    destination_ecartee: bool,
    r: Rapport,
}

/// Exécute `plan` entre `gauche` et `droite`. Appelle `finaliser` sur les deux
/// emplacements en cas de succès, `abandonner` en cas d'abandon ou en
/// simulation. Le moteur enregistre ensuite l'état de base (synchro, après
/// une nouvelle liste), la table des dates et le registre (exécution réelle).
pub fn executer_entre_emplacements(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    gauche: &mut dyn Emplacement,
    droite: &mut dyn Emplacement,
    suivi: &mut SuiviDistant,
) -> Rapport {
    executer_entre_emplacements_interruptible(
        p,
        plan,
        simulation,
        j,
        gauche,
        droite,
        suivi,
        &Interruption::aucune(),
    )
}

/// Comme [`executer_entre_emplacements`], avec contrôle de l'échéance et de
/// l'annulation avant chaque action (v0.5). Une action commencée se termine
/// (temporaire puis mise en place) ; en cas d'arrêt, les actions restantes ne
/// sont pas exécutées, les emplacements sont abandonnés et le moteur
/// n'enregistre dans l'état de base que les actions réussies.
#[allow(clippy::too_many_arguments)]
pub fn executer_entre_emplacements_interruptible(
    p: &Profil,
    plan: &Plan,
    simulation: bool,
    j: &mut Journal,
    gauche: &mut dyn Emplacement,
    droite: &mut dyn Emplacement,
    suivi: &mut SuiviDistant,
    interruption: &Interruption,
) -> Rapport {
    let prevues = |c: CoteProfil| -> BTreeSet<&str> {
        plan.actions
            .iter()
            .filter_map(|a| match (a, c) {
                (Action::SupprimerGauche(x), CoteProfil::Gauche)
                | (Action::SupprimerDroite(x), CoteProfil::Droite) => Some(x.as_str()),
                _ => None,
            })
            .collect()
    };
    let distant = |c: CoteProfil| matches!(p.racine(c), Ok(Racine::Distante(_)));
    let mut x = Execution {
        p,
        plan,
        simulation,
        distant: [distant(CoteProfil::Gauche), distant(CoteProfil::Droite)],
        cotes: [gauche, droite],
        listes: [HashMap::new(), HashMap::new()],
        prevues: [prevues(CoteProfil::Gauche), prevues(CoteProfil::Droite)],
        suivi,
        racine_prete: [false; 2],
        destination_ecartee: false,
        r: Rapport {
            simulation,
            ..Rapport::default()
        },
    };
    x.executer(j, interruption);
    x.r
}

impl<'p, 'e> Execution<'p, 'e> {
    fn executer(&mut self, j: &mut Journal, interruption: &Interruption) {
        use CoteProfil::{Droite, Gauche};
        for avert in &self.plan.avertissements {
            j.avertissement(avert);
        }
        if !self.simulation {
            // Fichiers à date non fiable jugés identiques : leur date devient
            // fiable (sinon la règle « tailles égales » s'appliquerait à
            // chaque passage).
            self.suivi.dates.adopter(&self.plan.identiques_presumes);
            if self.p.copie.verifier && self.distant.iter().any(|d| *d) {
                j.info(
                    "Vérification après copie avec un côté distant : chaque fichier écrit est \
                     relu (un téléchargement par fichier)",
                );
            }
        }
        let actions = &self.plan.actions;
        let mut suppressions_commencees = false;
        for (n, action) in actions.iter().enumerate() {
            // Échéance et annulation : entre deux actions seulement.
            if let Some(msg) = controler_action(interruption, j, actions.len() - n) {
                self.r.abandon = Some(msg);
                break;
            }
            if !suppressions_commencees
                && matches!(
                    action,
                    Action::SupprimerGauche(_) | Action::SupprimerDroite(_)
                )
            {
                suppressions_commencees = true;
                if let Err(e) = self.suivi.etat.avant_suppressions(self.p, self.plan) {
                    let msg = format!(
                        "État de base non enregistrable ({e}) : aucune suppression propagée"
                    );
                    j.erreur(&msg);
                    j.info(&format!("{} action(s) non exécutée(s)", actions.len() - n));
                    self.r.abandon = Some(msg);
                    break;
                }
            }
            let res = match action {
                Action::CopierGaucheVersDroite(c) => self.copier(Gauche, Droite, c, j),
                Action::CopierDroiteVersGauche(c) => self.copier(Droite, Gauche, c, j),
                Action::CreerDossierGauche(c) => self.creer_dossier(Gauche, c, j),
                Action::CreerDossierDroite(c) => self.creer_dossier(Droite, c, j),
                Action::SupprimerGauche(c) => self.supprimer(Gauche, c, j),
                Action::SupprimerDroite(c) => self.supprimer(Droite, c, j),
                Action::Conflit(c, raison) => {
                    let msg = format!("{c} : {raison}");
                    j.avertissement(&format!("Conflit non résolu, {msg}"));
                    self.r.conflits.push(msg);
                    Ok(())
                }
                autre => {
                    self.erreur(
                        j,
                        format!("action non prise en charge entre emplacements : {autre:?}"),
                    );
                    Ok(())
                }
            };
            let restantes = actions.len() - n - 1;
            if let Err(echec) = res {
                let message = match echec {
                    Echec::Fatale(m) => m,
                    // Les autres échecs sont traités par chaque action.
                    Echec::Simple(m) => {
                        self.erreur(j, m);
                        continue;
                    }
                    Echec::Verification(n) => {
                        self.erreur(j, format!("vérification échouée après {n} tentative(s)"));
                        continue;
                    }
                };
                // Emplacement hors d'usage : exécution interrompue. Une seule
                // ligne au journal (le message d'abandon reprend l'erreur).
                let abandon = if message.contains("exécution interrompue") {
                    message.clone()
                } else {
                    format!("{message} : exécution interrompue")
                };
                self.r.erreurs.push(message);
                j.erreur(&abandon);
                j.info(&format!("{restantes} action(s) non exécutée(s)"));
                self.r.abandon = Some(abandon);
                break;
            }
            if let Some(max) = self.p.garde.max_erreurs {
                if self.r.erreurs.len() > max as usize {
                    let msg = format!("Trop d'erreurs ({max}) : exécution interrompue");
                    j.erreur(&msg);
                    j.info(&format!("{restantes} action(s) non exécutée(s)"));
                    self.r.abandon = Some(msg);
                    break;
                }
            }
        }
        if self.r.abandon.is_none() && !self.plan.groupes_liens_physiques.is_empty() {
            self.erreur(
                j,
                "liens physiques : non pris en charge avec un emplacement distant".into(),
            );
        }
        for e in self.cotes.iter_mut() {
            if self.r.abandon.is_some() || self.simulation {
                e.abandonner();
            } else if let Err(m) = e.finaliser(j) {
                let msg = format!("Finalisation de {} : {m}", e.description());
                j.erreur(&msg);
                self.r.erreurs.push(msg);
            }
        }
        // Avertissements des emplacements apparus après le scan (au rapport et
        // au journal). Les détails de dates restent au journal seul (écrits par
        // `finaliser`) : le rapport n'a que l'avertissement agrégé ci-dessous.
        for c in 0..2 {
            for a in self.cotes[c].prendre_avertissements() {
                self.avertir(j, a);
            }
        }
        if self.r.dates_non_posees > 0 {
            self.avertir(
                j,
                format!(
                    "{} date(s) non posée(s) par le serveur distant : comparaison par la table \
                     des dates",
                    self.r.dates_non_posees
                ),
            );
        }
        let r = &self.r;
        j.info(&format!(
            "Résumé : {} copie(s), {} suppression(s), {} dossier(s) créé(s), {} octet(s), {} version(s), {} conflit(s), {} erreur(s)",
            r.copies,
            r.suppressions,
            r.dossiers_crees,
            r.octets,
            r.versions_creees,
            r.conflits.len(),
            r.erreurs.len()
        ));
        if r.reprises + r.reconnexions + r.dates_non_posees + r.verifications_echouees > 0 {
            j.info(&format!(
                "Résumé v0.4 : {} reprise(s) ({} octet(s) repris), {} reconnexion(s), {} date(s) non posée(s), {} vérification(s) échouée(s)",
                r.reprises, r.octets_repris, r.reconnexions, r.dates_non_posees, r.verifications_echouees
            ));
        }
    }

    // ---------- outils ----------

    fn erreur(&mut self, j: &mut Journal, msg: String) {
        j.erreur(&msg);
        self.r.erreurs.push(msg);
    }

    fn avertir(&mut self, j: &mut Journal, msg: String) {
        j.avertissement(&msg);
        self.r.avertissements.push(msg);
    }

    fn e(&mut self, c: CoteProfil) -> &mut dyn Emplacement {
        &mut *self.cotes[rang(c)]
    }

    /// Les deux emplacements : (source, destination).
    fn paire(&mut self, src: CoteProfil) -> (&mut dyn Emplacement, &mut dyn Emplacement) {
        let [g, d] = &mut self.cotes;
        match src {
            CoteProfil::Gauche => (&mut **g, &mut **d),
            CoteProfil::Droite => (&mut **d, &mut **g),
        }
    }

    /// Options distantes qui règlent un transfert vers `dst` : celles du côté
    /// distant (la destination, sinon la source) ; `None` si aucun côté du
    /// transfert n'est distant.
    fn options_transfert(&self, src: CoteProfil, dst: CoteProfil) -> Option<OptionsDistant> {
        if self.distant[rang(dst)] {
            Some(self.p.options_distant(dst))
        } else if self.distant[rang(src)] {
            Some(self.p.options_distant(src))
        } else {
            None
        }
    }

    fn doit_versionner(&self, c: CoteProfil, remplacement: bool, chemin: &str) -> bool {
        let actif = match c {
            CoteProfil::Gauche => self.p.versions.gauche,
            CoteProfil::Droite => self.p.versions.droite,
        };
        versions::doit_versionner(&self.p.versions, actif, remplacement, chemin)
    }

    /// Crée la racine d'un côté distant avant sa première écriture
    /// (`mkdir -p` ; exécution réelle seulement).
    fn preparer_racine(&mut self, c: CoteProfil) -> Res<()> {
        if self.simulation || !self.distant[rang(c)] || self.racine_prete[rang(c)] {
            return Ok(());
        }
        let description = self.e(c).description();
        self.e(c).creer_dossier("").map_err(|e| {
            let message = format!("création de {description} impossible : {}", e.message);
            if e.fatale {
                Echec::Fatale(message)
            } else {
                Echec::Simple(message)
            }
        })?;
        self.racine_prete[rang(c)] = true;
        self.oublier(c, "");
        Ok(())
    }

    /// Contenu d'un dossier (lu une fois, puis gardé jusqu'à une modification).
    fn liste(&mut self, c: CoteProfil, dossier: &str) -> Res<Option<Vec<ElementDistant>>> {
        if let Some(l) = self.listes[rang(c)].get(dossier) {
            return Ok(l.clone());
        }
        let l = match self.e(c).lister_dossier(dossier) {
            Ok(l) => Some(l),
            Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
            Err(_) => None,
        };
        self.listes[rang(c)].insert(dossier.to_string(), l.clone());
        Ok(l)
    }

    /// Oublie la liste d'un dossier (et de sa descendance).
    fn oublier(&mut self, c: CoteProfil, dossier: &str) {
        let prefixe = format!("{dossier}/");
        self.listes[rang(c)].retain(|k, _| k != dossier && !k.starts_with(&prefixe));
    }

    /// Met à jour EN PLACE la liste gardée du dossier parent de `chemin`, sans
    /// la relire (sinon chaque copie relirait tout le dossier : O(n²)).
    /// `Some(el)` ajoute l'élément ou remplace celui du même nom (un dossier
    /// déjà présent est gardé tel quel) ; `None` le retire. Parent gardé comme
    /// absent ou illisible : sa liste est oubliée (relue au besoin) ; parent
    /// non gardé : rien.
    fn noter_dans_liste(&mut self, c: CoteProfil, chemin: &str, el: Option<ElementDistant>) {
        let (dossier, nom) = (parent(chemin), nom_simple(chemin));
        let Some(gardee) = self.listes[rang(c)].get_mut(dossier) else {
            return;
        };
        let Some(l) = gardee.as_mut() else {
            self.listes[rang(c)].remove(dossier);
            return;
        };
        let pos = l.iter().position(|e| e.nom == nom);
        match (el, pos) {
            (Some(e), Some(i))
                if !(e.nature == NatureElement::Dossier
                    && l[i].nature == NatureElement::Dossier) =>
            {
                l[i] = e
            }
            (Some(_), Some(_)) => {}
            (Some(e), None) => l.push(e),
            (None, Some(i)) => {
                l.remove(i);
            }
            (None, None) => {}
        }
    }

    /// Fichier `chemin` écrit ou déplacé : noté dans la liste de son dossier.
    fn noter_fichier(&mut self, c: CoteProfil, chemin: &str, taille: u64, mtime: i64) {
        self.noter_dans_liste(
            c,
            chemin,
            Some(ElementDistant {
                nom: nom_simple(chemin).to_string(),
                nature: NatureElement::Fichier,
                taille,
                mtime: Some(mtime),
                date_approx: false,
                date_au_jour: false,
            }),
        );
    }

    /// Dossier `chemin` présent (créé au besoin) : noté dans la liste de son
    /// parent, ancêtres compris.
    fn noter_dossier(&mut self, c: CoteProfil, chemin: &str) {
        let mut courant = String::new();
        for nom in chemin.split('/').filter(|s| !s.is_empty()) {
            courant = joindre(&courant, nom);
            // Gardé comme absent : il existe désormais (relu au besoin).
            if matches!(self.listes[rang(c)].get(&courant), Some(None)) {
                self.listes[rang(c)].remove(&courant);
            }
            self.noter_dans_liste(
                c,
                &courant,
                Some(ElementDistant {
                    nom: nom.to_string(),
                    nature: NatureElement::Dossier,
                    taille: 0,
                    mtime: None,
                    date_approx: false,
                    date_au_jour: false,
                }),
            );
        }
    }

    /// Version `v` créée (ancien contenu déplacé) : notée avec son dossier.
    fn noter_version(&mut self, c: CoteProfil, v: &str, taille: u64) {
        self.noter_dossier(c, parent(v));
        self.noter_fichier(c, v, taille, 0);
    }

    /// Élément `chemin` d'après la liste de son dossier (nom exact, sinon
    /// insensible à la casse).
    fn element_brut(&mut self, c: CoteProfil, chemin: &str) -> Res<Option<ElementDistant>> {
        if chemin.is_empty() {
            return Ok(None);
        }
        let nom = nom_simple(chemin);
        let Some(l) = self.liste(c, parent(chemin))? else {
            return Ok(None);
        };
        Ok(l.iter()
            .find(|e| e.nom == nom)
            .or_else(|| {
                l.iter()
                    .find(|e| e.nom.to_lowercase() == nom.to_lowercase())
            })
            .cloned())
    }

    /// Comme [`Self::element_brut`] ; une mise de côté orpheline
    /// `X.ancien.syncrust.tmp` tient lieu de `X` (le plan la voit comme `X`,
    /// et elle est restaurée avant l'exécution réelle).
    fn element(&mut self, c: CoteProfil, chemin: &str) -> Res<Option<ElementDistant>> {
        match self.element_brut(c, chemin)? {
            Some(e) => Ok(Some(e)),
            None => self.element_brut(c, &format!("{chemin}{SUFFIXE_MISE_DE_COTE}")),
        }
    }

    /// Chemin sous lequel écrire `chemin` du côté `c` : chaque composant déjà
    /// présent garde son nom réel (nom exact, sinon insensible à la casse,
    /// comme la clé du scan) ; les composants absents gardent celui de la
    /// source.
    fn chemin_reel(&mut self, c: CoteProfil, chemin: &str) -> Res<String> {
        let mut reel = String::new();
        let mut present = true;
        for nom in chemin.split('/').filter(|s| !s.is_empty()) {
            let trouve = if present {
                self.liste(c, &reel)?.and_then(|l| {
                    l.iter()
                        .find(|e| e.nom == nom)
                        .or_else(|| {
                            let bas = nom.to_lowercase();
                            l.iter().find(|e| e.nom.to_lowercase() == bas)
                        })
                        .map(|e| e.nom.clone())
                })
            } else {
                None
            };
            present = trouve.is_some();
            reel = joindre(&reel, trouve.as_deref().unwrap_or(nom));
        }
        Ok(reel)
    }

    /// Refuse un chemin dont un composant (le dernier compris si
    /// `avec_dernier`) est un lien.
    fn verifier_sans_lien(&mut self, c: CoteProfil, chemin: &str, avec_dernier: bool) -> Res<()> {
        let composants: Vec<&str> = chemin.split('/').filter(|s| !s.is_empty()).collect();
        let mut courant = String::new();
        for (i, nom) in composants.iter().enumerate() {
            courant = joindre(&courant, nom);
            match self.element_brut(c, &courant)? {
                Some(e) if e.nature == NatureElement::Lien => {
                    if i + 1 < composants.len() || avec_dernier {
                        return Err(Echec::Simple(format!(
                            "chemin traversant un lien : {courant}"
                        )));
                    }
                }
                Some(e) if e.nature == NatureElement::Dossier => {}
                _ => return Ok(()),
            }
        }
        Ok(())
    }

    /// Métadonnées de la source d'une copie : taille et date (date de
    /// référence de la table des dates pour un côté distant qui ne garde pas
    /// les dates).
    fn meta_source(&mut self, c: CoteProfil, chemin: &str, e: &ElementDistant) -> MetaSource {
        let mut mtime = e.mtime.unwrap_or(0);
        if self.distant[rang(c)] {
            let k = cle(chemin);
            let mut carte = CarteEntrees::new();
            carte.insert(
                k.clone(),
                Entree {
                    chemin_relatif: chemin.to_string(),
                    taille: e.taille,
                    mtime,
                    date_approx: e.date_approx,
                    date_au_jour: e.date_au_jour,
                    ..Entree::default()
                },
            );
            self.suivi.dates.substituer(c, &mut carte);
            if let Some(s) = carte.get(&k) {
                mtime = s.mtime;
            }
        }
        MetaSource {
            taille: e.taille,
            mtime: temps(mtime),
        }
    }

    /// Chemin libre de la nouvelle version de `chemin` du côté `c`.
    fn chemin_version(&mut self, c: CoteProfil, chemin: &str) -> Res<String> {
        let dossier = versions::dossier_versions_relatif(chemin, &self.p.versions);
        let noms: Vec<String> = self
            .liste(c, &dossier)?
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.nom)
            .collect();
        Ok(versions::chemin_version_libre(
            chemin,
            &self.p.versions,
            versions::maintenant_local(),
            &noms,
        ))
    }

    /// Purge les anciennes versions de `chemin` (un échec : avertissement).
    fn purger(&mut self, c: CoteProfil, chemin: &str, j: &mut Journal) -> Res<()> {
        let dossier = versions::dossier_versions_relatif(chemin, &self.p.versions);
        // Liste gardée, tenue à jour en place (`noter_version`).
        let noms: Vec<String> = self
            .liste(c, &dossier)?
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.nature == NatureElement::Fichier)
            .map(|e| e.nom)
            .collect();
        let a_purger = versions::versions_a_purger(
            chemin,
            &noms,
            &self.p.versions,
            versions::maintenant_local(),
        );
        for nom in a_purger {
            let version = joindre(&dossier, &nom);
            if let Err(e) = self.e(c).supprimer(&version, false) {
                if e.fatale {
                    return Err(Echec::Fatale(e.message));
                }
                let msg = format!(
                    "Purge des versions de {chemin} ({}) impossible : {}",
                    c.nom(),
                    e.message
                );
                self.avertir(j, msg);
                self.oublier(c, &dossier);
                break;
            }
            self.noter_dans_liste(c, &version, None);
        }
        Ok(())
    }

    /// Supprime sans bruit un élément de travail (temporaire) s'il existe.
    fn nettoyer(&mut self, c: CoteProfil, chemin: &str) -> Res<()> {
        self.oublier(c, parent(chemin));
        match self.e(c).taille(chemin) {
            Ok(Some(_)) => match self.e(c).supprimer(chemin, false) {
                Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
                _ => {}
            },
            Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
            _ => {}
        }
        self.oublier(c, parent(chemin));
        Ok(())
    }

    /// Note dans la table des dates un fichier écrit côté distant ; renvoie
    /// la date observée (relue sur ce seul fichier si elle n'a pas été posée).
    fn noter_date(
        &mut self,
        c: CoteProfil,
        chemin: &str,
        meta: &MetaSource,
        posee: bool,
    ) -> Res<i64> {
        let reference = secondes_systeme(meta.mtime);
        let observe = if posee {
            reference
        } else {
            match self.e(c).lire_element(chemin) {
                Ok(e) => e.and_then(|e| e.mtime).unwrap_or(0),
                Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
                Err(_) => 0,
            }
        };
        self.suivi.dates.noter(
            c,
            chemin,
            meta.taille,
            observe,
            reference,
            self.p.tolerance_s,
        );
        Ok(observe)
    }

    /// Suppression tentée : retire l'entrée de l'état de base si elle a
    /// réussi, si l'élément est de toute façon absent, ou si la connexion s'est
    /// perdue avant la réponse (dans le doute, un élément réapparaît, il n'est
    /// jamais effacé à tort). Refusée par le serveur : l'entrée reste.
    fn retirer_si_supprime(
        &mut self,
        c: CoteProfil,
        chemin: &str,
        erreur: Option<&ErreurEmplacement>,
    ) {
        let retirer = match erreur {
            None => true,
            Some(e) if e.fatale => true,
            Some(_) => matches!(self.e(c).lire_element(chemin), Ok(None)),
        };
        if retirer {
            self.suivi.etat.retirer(chemin);
        }
    }

    // ---------- actions ----------

    fn creer_dossier(&mut self, c: CoteProfil, chemin: &str, j: &mut Journal) -> Res<()> {
        j.detail(&format!("Création du dossier ({}) : {chemin}", c.nom()));
        // Parents existants sous leur nom réel (voir `chemin_reel`).
        let reel = self.chemin_reel(c, chemin)?;
        let chemin = reel.as_str();
        match self.verifier_sans_lien(c, chemin, true) {
            Err(Echec::Simple(m)) => {
                self.erreur(j, format!("Création du dossier {chemin} refusée : {m}"));
                return Ok(());
            }
            autre => autre?,
        }
        if self.simulation {
            self.r.dossiers_crees += 1;
            return Ok(());
        }
        match self.preparer_racine(c) {
            Err(Echec::Simple(m)) => {
                self.erreur(j, format!("Création du dossier {chemin} impossible : {m}"));
                return Ok(());
            }
            autre => autre?,
        }
        let res = self.e(c).creer_dossier(chemin);
        match res {
            Ok(()) => {
                self.noter_dossier(c, chemin);
                self.suivi.etat.dossier(chemin);
                self.r.dossiers_crees += 1
            }
            Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
            Err(e) => {
                self.oublier(c, parent(chemin));
                self.erreur(
                    j,
                    format!("Création du dossier {chemin} impossible : {}", e.message),
                )
            }
        }
        Ok(())
    }

    fn copier(
        &mut self,
        src: CoteProfil,
        dst: CoteProfil,
        chemin: &str,
        j: &mut Journal,
    ) -> Res<()> {
        j.detail(&format!(
            "Copie ({} -> {}) : {chemin}",
            src.nom(),
            dst.nom()
        ));
        let element_source = match self.element(src, chemin)? {
            Some(e) if e.nature == NatureElement::Fichier => e,
            Some(_) => {
                self.erreur(
                    j,
                    format!("Copie de {chemin} impossible : ce n'est pas un fichier"),
                );
                return Ok(());
            }
            None => {
                self.erreur(
                    j,
                    format!("Copie de {chemin} impossible : source introuvable"),
                );
                return Ok(());
            }
        };
        // Écrit sous le nom déjà présent côté destination (dossiers compris) :
        // sur un serveur sensible à la casse, `Photo.JPG` ne doit pas créer un
        // doublon à côté de `photo.jpg` (collision perpétuelle ensuite).
        let cible = self.chemin_reel(dst, chemin)?;
        let cible = cible.as_str();
        let remplace = self
            .element(dst, cible)?
            .is_some_and(|e| e.nature == NatureElement::Fichier);
        // La version ne dépend pas de la liste en direct (une liste en panne
        // ferait croire à une création et perdre l'ancien contenu) : elle est
        // toujours proposée quand le côté est versionné, et l'emplacement
        // l'ignore si le fichier final est absent. `remplace` ne sert qu'au
        // compte de la simulation.
        let versionner = self.doit_versionner(dst, true, cible);
        let versionne = remplace && versionner;
        let dossier_versions = versions::dossier_versions_relatif(cible, &self.p.versions);
        let controle = self.verifier_sans_lien(dst, cible, true).and_then(|_| {
            if versionner {
                self.verifier_sans_lien(dst, &dossier_versions, true)
            } else {
                Ok(())
            }
        });
        match controle {
            Err(Echec::Simple(m)) => {
                self.erreur(j, format!("Copie de {chemin} refusée : {m}"));
                return Ok(());
            }
            autre => autre?,
        }
        let meta = self.meta_source(src, chemin, &element_source);
        if self.simulation {
            self.r.copies += 1;
            self.r.octets += meta.taille;
            if versionne {
                self.r.versions_creees += 1;
            }
            return Ok(());
        }
        match self.preparer_racine(dst) {
            Err(Echec::Simple(m)) => {
                self.erreur(j, format!("Copie de {chemin} impossible : {m}"));
                return Ok(());
            }
            autre => autre?,
        }
        // Dossier parent absent (ne devrait pas arriver : le plan crée les
        // dossiers d'abord) : créé sans être compté, comme en v0.3.
        let dossier = parent(cible).to_string();
        if !dossier.is_empty() && self.liste(dst, &dossier)?.is_none() {
            if let Err(e) = self.e(dst).creer_dossier(&dossier) {
                let echec = Echec::from(e);
                if let Echec::Simple(m) = echec {
                    self.erreur(j, format!("Copie de {chemin} impossible : {m}"));
                    return Ok(());
                }
                return Err(echec);
            }
            self.noter_dossier(dst, &dossier);
        }
        let version = if versionner {
            Some(self.chemin_version(dst, cible)?)
        } else {
            None
        };
        // Reprise d'une exécution à l'autre (côté distant, gros fichiers).
        let tmp = format!("{cible}{SUFFIXE_TEMPORAIRE}");
        let mut inscrit = false;
        let mut reprise_autorisee = false;
        if let Some(o) = self.options_transfert(src, dst) {
            let seuil = u64::from(o.reprise_seuil_mo) * 1024 * 1024;
            if o.reprise
                && !self.p.copie.verifier
                && self.e(dst).capacites().reprise
                && meta.taille >= seuil
            {
                let taille_tmp = match self.e(dst).taille(&tmp) {
                    Ok(t) => t,
                    Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
                    Err(_) => None,
                };
                let mtime_s = secondes_systeme(meta.mtime);
                reprise_autorisee = decider_reprise(
                    self.suivi.reprise.chercher(dst, cible),
                    meta.taille,
                    mtime_s,
                    taille_tmp,
                );
                self.suivi.reprise.inscrire(
                    dst,
                    cible,
                    meta.taille,
                    mtime_s,
                    maintenant_secondes(),
                );
                inscrit = true;
            }
        }
        self.destination_ecartee = false;
        let resultat = if self.p.copie.verifier {
            self.copier_verifie(src, dst, chemin, cible, &meta, version.as_deref(), j)
        } else {
            let options = OptionsEcriture {
                version: version.clone(),
                reprise_autorisee,
            };
            let (s, d) = self.paire(src);
            match s.ouvrir_lecture(chemin, 0) {
                Ok(mut lecture) => d
                    .ecrire_fichier(cible, &mut *lecture, &meta, &options)
                    .map_err(Echec::from),
                Err(e) => Err(Echec::from(e)),
            }
        };
        match resultat {
            Ok(e) => {
                if inscrit {
                    self.suivi.reprise.retirer(dst, cible);
                }
                self.r.copies += 1;
                self.r.octets += e.octets;
                // Avant toute requête suivante (date relue, purge) : une
                // coupure ne fait plus oublier la copie.
                self.suivi
                    .etat
                    .fichier(chemin, e.octets, secondes_systeme(meta.mtime));
                self.r.reconnexions += e.reconnexions as usize;
                if e.repris_depuis > 0 {
                    self.r.reprises += 1;
                    self.r.octets_repris += e.repris_depuis;
                    j.detail(&format!(
                        "{chemin} : transfert repris à {} octet(s)",
                        e.repris_depuis
                    ));
                }
                if e.octets != meta.taille {
                    let msg = format!(
                        "{chemin} : fichier modifié pendant la lecture ({} octets annoncés, {} lus)",
                        meta.taille, e.octets
                    );
                    self.avertir(j, msg);
                }
                // Listes gardées tenues à jour en place (jamais relues après
                // chaque copie : O(n) listes pour n fichiers).
                let ancienne_taille = self.listes[rang(dst)]
                    .get(parent(cible))
                    .and_then(|l| l.as_ref())
                    .and_then(|l| l.iter().find(|x| x.nom == nom_simple(cible)))
                    .map(|x| x.taille);
                let observe = if self.distant[rang(dst)] {
                    if !e.date_posee {
                        self.r.dates_non_posees += 1;
                    }
                    let meta_ecrite = MetaSource {
                        taille: e.octets,
                        mtime: meta.mtime,
                    };
                    self.noter_date(dst, cible, &meta_ecrite, e.date_posee)?
                } else {
                    secondes_systeme(meta.mtime)
                };
                self.noter_dans_liste(dst, &tmp, None);
                self.noter_fichier(dst, cible, e.octets, observe);
                if let Some(v) = e.version {
                    match &version {
                        Some(rel) => self.noter_version(dst, rel, ancienne_taille.unwrap_or(0)),
                        None => self.oublier(dst, parent(cible)),
                    }
                    self.r.versions_creees += 1;
                    j.detail(&format!("Version conservée : {}", v.display()));
                    self.purger(dst, cible, j)?;
                }
                Ok(())
            }
            Err(Echec::Fatale(m)) => {
                // Coupure entre la mise de côté et le renommage : la
                // destination, absente, ne doit pas passer pour supprimée.
                // (Coupure pendant le transfert : elle est intacte, l'entrée
                // reste pour détecter un conflit.)
                if self.destination_ecartee {
                    self.suivi.etat.retirer(chemin);
                }
                Err(Echec::Fatale(format!("Copie de {chemin} : {m}")))
            }
            Err(echec) => {
                // État de la destination incertain : listes relues au besoin.
                self.oublier(dst, parent(cible));
                if let Some(v) = &version {
                    self.oublier(dst, parent(v));
                }
                // Destination prouvée absente (ancien contenu resté dans sa
                // version) : elle ne doit pas passer pour supprimée.
                if let Ok(None) = self.e(dst).taille(cible) {
                    self.suivi.etat.retirer(chemin);
                }
                match echec {
                    Echec::Verification(n) => {
                        self.r.verifications_echouees += 1;
                        self.erreur(
                            j,
                            format!(
                                "Copie de {chemin} : vérification échouée après {n} tentative(s), \
                                 la destination d'origine est conservée"
                            ),
                        );
                    }
                    Echec::Simple(m) | Echec::Fatale(m) => self.erreur(
                        j,
                        format!(
                            "Copie de {chemin} impossible : {m} (l'ancienne version est conservée)"
                        ),
                    ),
                }
                // Temporaire laissé par une coupure : gardé s'il est inscrit au
                // registre (reprise au passage suivant), sinon supprimé.
                let reste = match self.e(dst).taille(&tmp) {
                    Ok(t) => t,
                    Err(e) if e.fatale => return Err(Echec::Fatale(e.message)),
                    Err(_) => None,
                };
                if reste.is_some() && !inscrit {
                    self.nettoyer(dst, &tmp)?;
                } else if reste.is_none() && inscrit {
                    self.suivi.reprise.retirer(dst, cible);
                }
                Ok(())
            }
        }
    }

    /// Copie vérifiée (§5.5) : écriture dans `<nom>.syncrust.tmp`, comparaison
    /// des hachages, puis mise en place. Recommence jusqu'à `copie.essais` fois.
    #[allow(clippy::too_many_arguments)]
    fn copier_verifie(
        &mut self,
        src: CoteProfil,
        dst: CoteProfil,
        chemin: &str,
        cible: &str,
        meta: &MetaSource,
        version: Option<&str>,
        j: &mut Journal,
    ) -> Res<crate::emplacement::Ecriture> {
        let copie = self.p.copie.clone();
        let etape = format!("{cible}{SUFFIXE_TEMPORAIRE}");
        let tentatives = copie.essais.saturating_add(1);
        for tentative in 1..=tentatives {
            if tentative > 1 && copie.pause_s > 0 {
                std::thread::sleep(Duration::from_secs(u64::from(copie.pause_s)));
            }
            // Un reste d'une copie précédente est retiré d'abord.
            self.nettoyer(dst, &etape)?;
            let (s, d) = self.paire(src);
            let mut lecture = s.ouvrir_lecture(chemin, 0)?;
            let mut hachee = SourceHachee {
                interne: &mut *lecture,
                hacheur: blake3::Hasher::new(),
                position: 0,
                valide: true,
            };
            let ecriture = d.ecrire_fichier(&etape, &mut hachee, meta, &OptionsEcriture::default());
            let hache_source = hachee.valide.then(|| hachee.hacheur.finalize());
            drop(lecture);
            self.oublier(dst, parent(cible));
            let ecriture = match ecriture {
                Ok(e) => e,
                Err(e) => {
                    let echec = Echec::from(e);
                    if matches!(echec, Echec::Simple(_)) {
                        self.nettoyer(dst, &etape)?;
                    }
                    return Err(echec);
                }
            };
            let hache_source = match hache_source {
                Some(h) => Ok(h),
                None => hacher_emplacement(self.e(src), chemin),
            };
            let hache_dest = hacher_emplacement(self.e(dst), &etape);
            let identiques = match (hache_source, hache_dest) {
                (Ok(a), Ok(b)) => a == b,
                (Err(e), _) | (_, Err(e)) => {
                    self.nettoyer(dst, &etape)?;
                    return Err(Echec::Simple(format!(
                        "relecture pour la vérification : {e}"
                    )));
                }
            };
            if identiques {
                if tentative > 1 {
                    j.avertissement(&format!(
                        "Vérification de {chemin} réussie à la tentative {tentative}"
                    ));
                }
                let version = self.mettre_en_place(dst, &etape, cible, version)?;
                return Ok(crate::emplacement::Ecriture {
                    version: version.map(std::path::PathBuf::from),
                    ..ecriture
                });
            }
            j.avertissement(&format!(
                "Vérification de {chemin} échouée (tentative {tentative}/{tentatives})"
            ));
        }
        self.nettoyer(dst, &etape)?;
        Err(Echec::Verification(tentatives))
    }

    /// Met en place le fichier vérifié `etape` sous `chemin` : l'ancien
    /// contenu va dans sa version, ou dans `<nom>.ancien.syncrust.tmp` le
    /// temps du renommage ; en cas d'échec, il est remis à sa place.
    fn mettre_en_place(
        &mut self,
        c: CoteProfil,
        etape: &str,
        chemin: &str,
        version: Option<&str>,
    ) -> Res<Option<String>> {
        self.oublier(c, parent(chemin));
        let existe = self
            .element_brut(c, chemin)?
            .is_some_and(|e| e.nature == NatureElement::Fichier);
        let mise_de_cote = format!("{chemin}{SUFFIXE_MISE_DE_COTE}");
        let mut ancien: Option<String> = None;
        let mut version_creee = None;
        let echec = |x: &mut Self, e: ErreurEmplacement| -> Res<Option<String>> {
            let echec = Echec::from(e);
            if matches!(echec, Echec::Simple(_)) {
                x.nettoyer(c, etape)?;
            }
            Err(echec)
        };
        if existe {
            let cible = match version {
                Some(v) => {
                    if let Err(e) = self.e(c).creer_dossier(parent(v)) {
                        return echec(self, e);
                    }
                    version_creee = Some(v.to_string());
                    v.to_string()
                }
                None => {
                    if self.element_brut(c, &mise_de_cote)?.is_some() {
                        self.nettoyer(c, &mise_de_cote)?;
                    }
                    mise_de_cote.clone()
                }
            };
            if let Err(e) = self.e(c).renommer(chemin, &cible) {
                return echec(self, e);
            }
            ancien = Some(cible);
        }
        if let Err(e) = self.e(c).renommer(etape, chemin) {
            let mut message = e.message.clone();
            if let Some(a) = &ancien {
                if let Err(e2) = self.e(c).renommer(a, chemin) {
                    self.destination_ecartee = true;
                    message = format!(
                        "{message} ; remise en place impossible, l'ancien contenu reste dans {a} \
                         ({})",
                        e2.message
                    );
                }
            }
            self.oublier(c, parent(chemin));
            return echec(
                self,
                ErreurEmplacement {
                    fatale: e.fatale,
                    message,
                },
            );
        }
        if ancien.is_some() && version_creee.is_none() {
            self.nettoyer(c, &mise_de_cote)?;
        }
        self.oublier(c, parent(chemin));
        if let Some(v) = &version_creee {
            self.oublier(c, parent(v));
        }
        Ok(version_creee)
    }

    /// Le dossier ne contient-il que des dossiers `$SRV$` (directement ou
    /// dans des sous-dossiers qui n'en contiennent que) ? Vide : non.
    fn ne_contient_que_versions(&mut self, c: CoteProfil, dossier: &str) -> Res<bool> {
        let Some(l) = self.liste(c, dossier)? else {
            return Ok(false);
        };
        if l.is_empty() {
            return Ok(false);
        }
        for e in l {
            if e.nature != NatureElement::Dossier {
                return Ok(false);
            }
            if !versions::est_dossier_versions(&e.nom)
                && !self.ne_contient_que_versions(c, &joindre(dossier, &e.nom))?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Simulation : le dossier sera-t-il vide une fois faites toutes les
    /// suppressions du plan ? (Même règle que l'exécuteur v0.3.)
    fn serait_vide(&mut self, c: CoteProfil, dossier: &str) -> Res<bool> {
        let Some(l) = self.liste(c, dossier)? else {
            return Ok(false);
        };
        for e in l {
            let enfant = joindre(dossier, &e.nom);
            if !self.prevues[rang(c)].contains(enfant.as_str()) {
                return Ok(false);
            }
            match e.nature {
                NatureElement::Dossier => {
                    if !self.serait_vide(c, &enfant)? {
                        return Ok(false);
                    }
                }
                NatureElement::Lien => {}
                _ => {
                    if self.doit_versionner(c, false, &enfant)
                        && self.p.versions.emplacement == EmplacementVersions::ParDossier
                    {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    fn supprimer(&mut self, c: CoteProfil, chemin: &str, j: &mut Journal) -> Res<()> {
        j.detail(&format!("Suppression ({}) : {chemin}", c.nom()));
        let element = self.element(c, chemin)?;
        let refus = |x: &mut Self, j: &mut Journal, r: Res<()>| -> Res<bool> {
            match r {
                Err(Echec::Simple(m)) => {
                    x.erreur(j, format!("Suppression de {chemin} refusée : {m}"));
                    Ok(true)
                }
                Err(f) => Err(f),
                Ok(()) => Ok(false),
            }
        };
        // Un lien se supprime seul : jamais sa cible, jamais de version.
        if element
            .as_ref()
            .is_some_and(|e| e.nature == NatureElement::Lien)
        {
            let controle = self.verifier_sans_lien(c, parent(chemin), true);
            if refus(self, j, controle)? {
                return Ok(());
            }
            if self.simulation {
                self.r.suppressions += 1;
                return Ok(());
            }
            let res = self.e(c).supprimer(chemin, false);
            if res.is_ok() {
                self.noter_dans_liste(c, chemin, None);
            } else {
                self.oublier(c, parent(chemin));
            }
            self.retirer_si_supprime(c, chemin, res.as_ref().err());
            return match res {
                Ok(_) => {
                    self.r.suppressions += 1;
                    Ok(())
                }
                Err(e) if e.fatale => Err(Echec::Fatale(e.message)),
                Err(e) => {
                    self.erreur(
                        j,
                        format!("Suppression du lien {chemin} impossible : {}", e.message),
                    );
                    Ok(())
                }
            };
        }
        let est_dossier = element
            .as_ref()
            .is_some_and(|e| e.nature == NatureElement::Dossier);
        if est_dossier && self.ne_contient_que_versions(c, chemin)? {
            j.detail(&format!(
                "Dossier conservé (il ne contient plus que {}) : {chemin}",
                versions::NOM_DOSSIER_VERSIONS
            ));
            return Ok(());
        }
        let versionne = element
            .as_ref()
            .is_some_and(|e| e.nature == NatureElement::Fichier)
            && self.doit_versionner(c, false, chemin);
        let dossier_versions = versions::dossier_versions_relatif(chemin, &self.p.versions);
        let controle = self.verifier_sans_lien(c, chemin, true).and_then(|_| {
            if versionne {
                self.verifier_sans_lien(c, &dossier_versions, true)
            } else {
                Ok(())
            }
        });
        if refus(self, j, controle)? {
            return Ok(());
        }
        if self.simulation {
            if est_dossier && !self.serait_vide(c, chemin)? {
                j.detail(&format!(
                    "Dossier conservé (il contient des éléments exclus ou ignorés) : {chemin}"
                ));
                return Ok(());
            }
            self.r.suppressions += 1;
            if versionne {
                self.r.versions_creees += 1;
            }
            return Ok(());
        }
        if versionne {
            let v = self.chemin_version(c, chemin)?;
            let taille = element.as_ref().map_or(0, |e| e.taille);
            let res = self
                .e(c)
                .creer_dossier(parent(&v))
                .and_then(|_| self.e(c).renommer(chemin, &v));
            if res.is_ok() {
                self.noter_dans_liste(c, chemin, None);
                self.noter_version(c, &v, taille);
            } else {
                self.oublier(c, parent(chemin));
                self.oublier(c, parent(&v));
            }
            self.retirer_si_supprime(c, chemin, res.as_ref().err());
            return match res {
                Ok(()) => {
                    self.r.suppressions += 1;
                    self.r.versions_creees += 1;
                    j.detail(&format!("Version conservée : {v}"));
                    if self.distant[rang(c)] {
                        self.suivi.dates.retirer(c, chemin);
                    }
                    self.purger(c, chemin, j)
                }
                Err(e) if e.fatale => Err(Echec::Fatale(e.message)),
                Err(e) => {
                    self.erreur(
                        j,
                        format!("Suppression de {chemin} impossible : {}", e.message),
                    );
                    Ok(())
                }
            };
        }
        if est_dossier {
            // Liste à jour : un dossier qui contient encore des éléments
            // (exclus, ignorés, versions) est conservé, sans erreur.
            self.oublier(c, chemin);
            if self.liste(c, chemin)?.is_some_and(|l| !l.is_empty()) {
                j.detail(&format!(
                    "Dossier conservé (il contient des éléments exclus ou ignorés) : {chemin}"
                ));
                return Ok(());
            }
        }
        let res = self.e(c).supprimer(chemin, est_dossier);
        if res.is_ok() {
            self.noter_dans_liste(c, chemin, None);
        } else {
            self.oublier(c, parent(chemin));
        }
        self.oublier(c, chemin);
        self.retirer_si_supprime(c, chemin, res.as_ref().err());
        match res {
            Ok(_) => {
                self.r.suppressions += 1;
                if self.distant[rang(c)] {
                    self.suivi.dates.retirer(c, chemin);
                }
                Ok(())
            }
            Err(e) if e.fatale => Err(Echec::Fatale(e.message)),
            Err(e) => {
                self.erreur(
                    j,
                    format!("Suppression de {chemin} impossible : {}", e.message),
                );
                Ok(())
            }
        }
    }
}
