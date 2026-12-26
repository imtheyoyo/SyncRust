//! Calcul du plan d'actions à partir des deux scans (et de l'état de base).

use crate::comparaison::{comparer, contenus_identiques, EtatComparaison, Tolerance};
use crate::etat::{Etat, FichierVu};
use crate::liens::{cible_attendue, empreinte_lien, liens_equivalents};
use crate::profil::{DecisionDeuxCotes, DecisionUnCote, Mode, Profil, ResolutionConflit};
use crate::scan::{cle as cle_de, joindre, Entree, IdentiteFichier, Lien};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// Action élémentaire ; le chemin est relatif, séparé par `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Action {
    CopierGaucheVersDroite(String),
    CopierDroiteVersGauche(String),
    SupprimerGauche(String),
    SupprimerDroite(String),
    CreerDossierGauche(String),
    CreerDossierDroite(String),
    /// Conflit non résolu : chemin et raison.
    Conflit(String, String),
    /// Recrée à droite le lien (symbolique ou jonction) de la gauche (`copier_lien`).
    CopierLienGaucheVersDroite(String),
    /// Recrée à gauche le lien de la droite (`copier_lien`).
    CopierLienDroiteVersGauche(String),
    /// Copie la seule sécurité NTFS de la gauche vers la droite
    /// (`securite.comparer` : le contenu est identique).
    CopierSecuriteGaucheVersDroite(String),
    /// Copie la seule sécurité NTFS de la droite vers la gauche.
    CopierSecuriteDroiteVersGauche(String),
}

/// Conflit signalé (également présent dans les actions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflit {
    pub chemin: String,
    pub raison: String,
}

/// Plan complet : copies/créations dans l'ordre croissant des chemins, puis
/// suppressions dans l'ordre décroissant (contenu avant dossier).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub actions: Vec<Action>,
    pub conflits: Vec<Conflit>,
    pub avertissements: Vec<String>,
    /// Clés des fichiers dont une action a été sautée (lecture seule,
    /// remplacement par un fichier vide évité…) : en synchro, leur ancienne
    /// entrée de l'état de base est conservée, comme pour un conflit, afin que
    /// les modifications des deux côtés restent détectées au passage suivant.
    #[serde(skip)]
    pub base_conservee: Vec<String>,
    /// En synchro, clés de l'état de base absentes des DEUX côtés du scan
    /// filtré (supprimées partout, ou désormais exclues). L'exécution les oublie
    /// même si elle échoue ensuite : sinon un élément restauré, ou de nouveau
    /// inclus, d'un seul côté passerait pour supprimé de l'autre.
    #[serde(skip)]
    pub base_absente: Vec<String>,
    /// Groupes de liens physiques à recréer à droite après les copies
    /// (`liens.liens_physiques`, lot A) : chaque groupe liste les chemins
    /// relatifs (casse d'origine, séparateur `/`) d'au moins deux fichiers de
    /// la gauche partageant la même identité ; le premier est la référence.
    #[serde(skip)]
    pub groupes_liens_physiques: Vec<Vec<String>>,
    /// v0.4 : fichiers présents des deux côtés, dont une date n'est pas fiable
    /// (`Entree::date_approx`), jugés identiques (tailles égales, ou contenu
    /// identique avec `methode_lente`). L'exécuteur les inscrit dans la table
    /// des dates (`TableDates::adopter`, exécution réelle seulement) : au passage
    /// suivant, leur date est fiable. Voir `docs/PLAN_v0.4.md` §4.4.
    #[serde(skip)]
    pub identiques_presumes: Vec<IdentiquePresume>,
}

/// Date d'un côté d'un fichier jugé identique : date observée dans la liste et
/// date de référence (celle de l'autre côté, si elle est fiable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateAdoptee {
    pub observe: i64,
    pub reference: i64,
}

/// Fichier à date non fiable jugé identique à son vis-à-vis (voir
/// [`Plan::identiques_presumes`]). Un côté vaut `None` quand sa date est fiable
/// (ou inconnue) : rien à retenir pour lui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentiquePresume {
    /// Chemin relatif (casse de la gauche), séparateur `/`.
    pub chemin: String,
    pub taille: u64,
    pub gauche: Option<DateAdoptee>,
    pub droite: Option<DateAdoptee>,
}

impl Plan {
    /// Nombre de suppressions prévues (des deux côtés).
    pub fn nb_suppressions(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| matches!(a, Action::SupprimerGauche(_) | Action::SupprimerDroite(_)))
            .count()
    }

    /// Vrai si le plan ne contient aucune action.
    pub fn est_vide(&self) -> bool {
        self.actions.is_empty()
    }
}

/// Côté d'un élément ; pour une copie, c'est le côté qui écrase l'autre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cote {
    Gauche,
    Droite,
}

/// Différence constatée entre deux fichiers présents des deux côtés.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Difference {
    Aucune,
    GaucheRecent,
    DroiteRecent,
    /// Dates égales (selon la tolérance), tailles différentes.
    TailleMemeDate,
    /// Dates et tailles égales, contenu différent (`methode_lente`).
    ContenuMemeDate,
    /// v0.4 : une date n'est pas fiable et les tailles (ou le contenu) diffèrent :
    /// aucun côté ne peut être déclaré le plus récent.
    DateNonFiable,
}

struct Contexte<'a> {
    profil: &'a Profil,
    /// Comparaison du contenu (`methode_lente`) : disque, ou emplacements (v0.4).
    comparateur: &'a mut dyn ComparateurContenu,
    mode: Mode,
    tol: Tolerance,
    base: Option<&'a Etat>,
    /// Secondes Unix « maintenant » (délai de suppression).
    maintenant: i64,
    ecritures: Vec<Action>,
    /// Suppressions avec leur clé, triées puis inversées à la fin.
    suppressions: Vec<(String, Action)>,
    /// Dossiers dont la suppression dépend de leur contenu.
    dossiers_a_supprimer: Vec<(String, Cote)>,
    supprimes_gauche: BTreeSet<String>,
    supprimes_droite: BTreeSet<String>,
    /// Suppressions de fichiers repoussées par `delai_suppression_jours`.
    differees: usize,
    conflits: Vec<Conflit>,
    avertissements: Vec<String>,
    /// Clés dont l'action a été sautée (voir [`Plan::base_conservee`]).
    base_conservee: BTreeSet<String>,
    /// Fichiers à date non fiable jugés identiques (voir [`Plan::identiques_presumes`]).
    identiques_presumes: Vec<IdentiquePresume>,
    /// Parmi eux, ceux jugés identiques sur les seules tailles.
    presumes_sur_taille: usize,
    /// Fichiers à date non fiable dont les tailles ou le contenu diffèrent.
    dates_non_fiables: usize,
    /// Préfixes (clé + `/`) des éléments en conflit « lien d'un côté, élément
    /// réel de l'autre » : rien n'est copié ni supprimé en dessous.
    sous_conflit_lien: Vec<String>,
}

impl Contexte<'_> {
    fn conflit(&mut self, chemin: &str, raison: &str) {
        self.ecritures
            .push(Action::Conflit(chemin.to_string(), raison.to_string()));
        self.conflits.push(Conflit {
            chemin: chemin.to_string(),
            raison: raison.to_string(),
        });
    }

    /// L'élément est-il SOUS un élément en conflit lien/élément réel ? Dans ce
    /// cas, ni copie ni suppression (aucune suppression automatique).
    fn sous_un_conflit_de_lien(&self, cle: &str) -> bool {
        self.sous_conflit_lien.iter().any(|p| cle.starts_with(p))
    }

    fn vu(&self, cle: &str) -> Option<&FichierVu> {
        self.base.and_then(|b| b.fichiers_vus.get(cle))
    }

    /// L'élément du côté `cote` est-il inchangé par rapport à l'état de base ?
    ///
    /// Un lien est enregistré dans l'état sous la forme
    /// `{ taille: empreinte du lien vu de la gauche, mtime: 0 }` : le format de
    /// l'état de base reste celui de la v0.2.
    fn inchange(&self, cote: Cote, e: &Entree, vu: &FichierVu) -> bool {
        if let Some(l) = &e.lien {
            if vu.est_dossier || vu.mtime != 0 {
                return false;
            }
            let vu_de_gauche = match cote {
                Cote::Gauche => l.clone(),
                Cote::Droite => Lien {
                    nature: l.nature,
                    cible: cible_attendue(
                        l,
                        &self.profil.droite.to_string_lossy(),
                        &self.profil.gauche.to_string_lossy(),
                        self.profil.liens.corriger_cible,
                    ),
                },
            };
            return empreinte_lien(&vu_de_gauche) == vu.taille;
        }
        if e.est_dossier || vu.est_dossier {
            return e.est_dossier == vu.est_dossier;
        }
        e.taille == vu.taille && self.tol.dates_egales(e.mtime, vu.mtime)
    }

    /// Le lien de droite est-il ce que donnerait la recopie du lien de gauche ?
    fn liens_equivalents(&self, g: &Lien, d: &Lien) -> bool {
        liens_equivalents(
            g,
            d,
            &self.profil.gauche.to_string_lossy(),
            &self.profil.droite.to_string_lossy(),
            self.profil.liens.corriger_cible,
        )
    }

    /// Compare deux fichiers ; avec `methode_lente`, hache le contenu quand
    /// taille et date sont égales. Une erreur de lecture donne un
    /// avertissement et le fichier est alors considéré identique.
    ///
    /// v0.4 (§4.4) : quand une date n'est pas fiable, `comparer` ne regarde que
    /// les tailles ; tailles égales, le fichier est jugé identique (le contenu
    /// est haché avec `methode_lente`) et inscrit dans
    /// [`Plan::identiques_presumes`] ; tailles ou contenu différents, c'est
    /// [`Difference::DateNonFiable`].
    fn difference(&mut self, g: &Entree, d: &Entree) -> Difference {
        let approx = g.date_approx || d.date_approx;
        match comparer(g, d, &self.tol) {
            EtatComparaison::GaucheRecent => Difference::GaucheRecent,
            EtatComparaison::DroiteRecent => Difference::DroiteRecent,
            EtatComparaison::TailleDiffMemeDate => Difference::TailleMemeDate,
            EtatComparaison::DateNonFiable => {
                self.dates_non_fiables += 1;
                Difference::DateNonFiable
            }
            EtatComparaison::Identique => {
                // `prouve` : le contenu a été comparé sans erreur.
                let mut prouve = false;
                if self.profil.decisions.methode_lente {
                    match self
                        .comparateur
                        .identiques(&g.chemin_relatif, &d.chemin_relatif)
                    {
                        Ok(true) => prouve = true,
                        Ok(false) => {
                            return if approx {
                                self.dates_non_fiables += 1;
                                Difference::DateNonFiable
                            } else {
                                Difference::ContenuMemeDate
                            };
                        }
                        Err(e) => {
                            self.avertissements.push(format!(
                                "{} : comparaison du contenu impossible ({e}), fichier considéré identique",
                                g.chemin_relatif
                            ));
                        }
                    }
                }
                if approx {
                    if !self.profil.decisions.methode_lente {
                        self.presumes_sur_taille += 1;
                    }
                    // Une erreur de lecture n'est pas une preuve : rien n'est retenu.
                    if prouve || !self.profil.decisions.methode_lente {
                        if let Some(p) = adoption(g, d) {
                            self.identiques_presumes.push(p);
                        }
                    }
                }
                Difference::Aucune
            }
        }
    }

    /// Planifie la copie d'un fichier existant des deux côtés : `cote` est le
    /// côté qui écrase l'autre. Respecte `ne_pas_remplacer_par_vide`.
    fn ecraser(&mut self, cote: Cote, g: &Entree, d: &Entree) {
        let (source, destination) = match cote {
            Cote::Gauche => (g, d),
            Cote::Droite => (d, g),
        };
        if self.profil.attributs.ne_pas_ecraser_lecture_seule && destination.lecture_seule {
            self.avertissements.push(format!(
                "{} : remplacement évité (fichier de destination en lecture seule)",
                g.chemin_relatif
            ));
            self.base_conservee
                .insert(crate::scan::cle(&g.chemin_relatif));
            return;
        }
        if self.profil.decisions.ne_pas_remplacer_par_vide
            && source.taille == 0
            && destination.taille > 0
        {
            self.avertissements.push(format!(
                "{} : remplacement d'un fichier non vide par un fichier vide évité",
                g.chemin_relatif
            ));
            self.base_conservee
                .insert(crate::scan::cle(&g.chemin_relatif));
            return;
        }
        self.ecritures.push(match cote {
            Cote::Gauche => copier_g(g),
            Cote::Droite => copier_d(d),
        });
    }

    /// Demande la suppression d'un élément seul de son côté (sauvegarde et
    /// miroir). Un fichier trop récent est épargné ; un dossier est traité à
    /// la fin, selon son contenu.
    fn supprimer(&mut self, cote: Cote, e: &Entree, cle: &str) {
        if e.est_dossier {
            self.dossiers_a_supprimer.push((cle.to_string(), cote));
            return;
        }
        let jours = i64::from(self.profil.decisions.delai_suppression_jours);
        if jours > 0 && e.mtime >= self.maintenant.saturating_sub(jours.saturating_mul(86_400)) {
            self.differees += 1;
            return;
        }
        self.planifier_suppression_fichier(cote, e, cle);
    }

    /// Propagation d'une suppression en synchro (sans délai) : un dossier est
    /// traité à la fin selon son contenu, un fichier tout de suite.
    fn propager_suppression(&mut self, cote: Cote, e: &Entree, cle: &str) {
        if e.est_dossier {
            self.dossiers_a_supprimer.push((cle.to_string(), cote));
        } else {
            self.planifier_suppression_fichier(cote, e, cle);
        }
    }

    /// Inscrit la suppression d'un fichier, sauf s'il est en lecture seule et
    /// protégé par `ne_pas_supprimer_lecture_seule` (avertissement, le fichier
    /// n'est alors pas compté comme supprimé : son dossier est donc conservé).
    fn planifier_suppression_fichier(&mut self, cote: Cote, e: &Entree, cle: &str) {
        if self.profil.attributs.ne_pas_supprimer_lecture_seule && e.lecture_seule {
            self.avertissements.push(format!(
                "{} : suppression évitée (fichier en lecture seule)",
                e.chemin_relatif
            ));
            self.base_conservee.insert(cle.to_string());
            return;
        }
        let (action, supprimes) = match cote {
            Cote::Gauche => (
                Action::SupprimerGauche(e.chemin_relatif.clone()),
                &mut self.supprimes_gauche,
            ),
            Cote::Droite => (
                Action::SupprimerDroite(e.chemin_relatif.clone()),
                &mut self.supprimes_droite,
            ),
        };
        supprimes.insert(cle.to_string());
        self.suppressions.push((cle.to_string(), action));
    }
}

/// Secondes Unix actuelles.
pub(crate) fn maintenant_secondes() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    }
}

/// Comparaison du contenu de deux fichiers présents des deux côtés
/// (`decisions.methode_lente`), par chemins relatifs. Une erreur donne un
/// avertissement et le fichier est considéré identique.
pub trait ComparateurContenu {
    fn identiques(&mut self, gauche: &str, droite: &str) -> std::io::Result<bool>;
}

/// Comparateur du disque : hachage des fichiers sous les racines du profil
/// (comportement v0.2, inchangé).
pub struct ComparateurDisque<'a> {
    pub racine_gauche: &'a std::path::Path,
    pub racine_droite: &'a std::path::Path,
}

impl ComparateurContenu for ComparateurDisque<'_> {
    fn identiques(&mut self, gauche: &str, droite: &str) -> std::io::Result<bool> {
        contenus_identiques(
            &joindre(self.racine_gauche, gauche),
            &joindre(self.racine_droite, droite),
        )
    }
}

/// Calcule le plan. `gauche` et `droite` viennent de [`crate::scan::scanner`] ;
/// `base` n'est utilisé qu'en mode synchro. Les racines `profil.gauche` et
/// `profil.droite` ne sont lues que pour hacher les contenus (`methode_lente`).
pub fn planifier(
    profil: &Profil,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
    base: Option<&Etat>,
) -> Plan {
    planifier_a(profil, gauche, droite, base, maintenant_secondes())
}

/// Comme [`planifier`], avec « maintenant » (secondes Unix) fourni : sert au
/// délai de suppression et rend le calcul testable.
pub fn planifier_a(
    profil: &Profil,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
    base: Option<&Etat>,
    maintenant: i64,
) -> Plan {
    let mut comparateur = ComparateurDisque {
        racine_gauche: &profil.gauche,
        racine_droite: &profil.droite,
    };
    planifier_avec(profil, gauche, droite, base, maintenant, &mut comparateur)
}

/// Comme [`planifier_a`], avec la comparaison du contenu (`methode_lente`)
/// fournie : [`ComparateurDisque`] pour le disque (c'est ce que fait
/// [`planifier_a`]), `distant::ComparateurEmplacements` dès qu'un côté est
/// distant.
pub fn planifier_avec(
    profil: &Profil,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
    base: Option<&Etat>,
    maintenant: i64,
    comparateur: &mut dyn ComparateurContenu,
) -> Plan {
    let mut ctx = Contexte {
        profil,
        comparateur,
        mode: profil.mode,
        tol: Tolerance::depuis_profil(profil),
        base: if profil.mode == Mode::Synchro {
            base
        } else {
            None
        },
        maintenant,
        ecritures: Vec::new(),
        suppressions: Vec::new(),
        dossiers_a_supprimer: Vec::new(),
        supprimes_gauche: BTreeSet::new(),
        supprimes_droite: BTreeSet::new(),
        differees: 0,
        conflits: Vec::new(),
        avertissements: Vec::new(),
        base_conservee: BTreeSet::new(),
        sous_conflit_lien: Vec::new(),
        identiques_presumes: Vec::new(),
        presumes_sur_taille: 0,
        dates_non_fiables: 0,
    };
    let cles: BTreeSet<&String> = gauche.keys().chain(droite.keys()).collect();
    for cle in cles {
        match (gauche.get(cle), droite.get(cle)) {
            (Some(g), Some(d)) => deux_cotes(&mut ctx, cle, g, d),
            (Some(g), None) => seul_gauche(&mut ctx, cle, g),
            (None, Some(d)) => seul_droite(&mut ctx, cle, d),
            (None, None) => {}
        }
    }
    resoudre_dossiers(&mut ctx, gauche, droite);

    let mut avertissements = Vec::new();
    let nb = ctx.suppressions.len();
    if nb > 0 {
        let seulement_droite = ctx
            .suppressions
            .iter()
            .all(|(_, a)| matches!(a, Action::SupprimerDroite(_)));
        avertissements.push(match ctx.mode {
            Mode::Miroir if seulement_droite => {
                format!("{nb} élément(s) présent(s) seulement à droite seront supprimé(s)")
            }
            Mode::Synchro => format!("{nb} suppression(s) propagée(s)"),
            _ => format!("{nb} suppression(s) prévue(s)"),
        });
    }
    if ctx.differees > 0 {
        avertissements.push(format!(
            "{} suppression(s) différée(s) : fichier(s) modifié(s) depuis moins de {} jour(s)",
            ctx.differees, profil.decisions.delai_suppression_jours
        ));
    }
    if profil.liens.liens_physiques && ctx.mode == Mode::Synchro {
        avertissements.push(
            "liens physiques : ignorés en mode synchro (sauvegarde et miroir seulement)"
                .to_string(),
        );
    }
    if ctx.presumes_sur_taille > 0 {
        let mut m = format!(
            "{} fichier(s) à date distante non fiable jugé(s) identique(s) sur leur seule taille",
            ctx.presumes_sur_taille
        );
        if crate::etat::chemin_etat(profil).is_none() {
            m.push_str(
                " (aucun emplacement d'état : la table des dates distantes n'est pas conservée, \
                 la règle s'applique à chaque passage)",
            );
        }
        avertissements.push(m);
    }
    if ctx.dates_non_fiables > 0 {
        avertissements.push(format!(
            "{} fichier(s) à date distante non fiable et de contenu différent : {}",
            ctx.dates_non_fiables,
            if ctx.mode == Mode::Synchro {
                "conflit, rien n'est écrasé"
            } else {
                "la source l'emporte"
            }
        ));
    }
    avertissements.append(&mut ctx.avertissements);
    let groupes_liens_physiques = groupes_liens_physiques(&ctx, gauche, droite);
    let base_absente = ctx
        .base
        .iter()
        .flat_map(|b| b.fichiers_vus.keys())
        .filter(|k| !gauche.contains_key(*k) && !droite.contains_key(*k))
        .cloned()
        .collect();
    ctx.suppressions.sort_by(|a, b| a.0.cmp(&b.0));
    ctx.suppressions.reverse();
    let mut actions = ctx.ecritures;
    actions.extend(ctx.suppressions.into_iter().map(|(_, a)| a));
    Plan {
        actions,
        conflits: ctx.conflits,
        avertissements,
        base_conservee: ctx.base_conservee.into_iter().collect(),
        base_absente,
        groupes_liens_physiques,
        identiques_presumes: ctx.identiques_presumes,
    }
}

/// Groupes de liens physiques à recréer à droite (`liens.liens_physiques`,
/// sauvegarde et miroir). Un groupe réunit au moins deux fichiers de la gauche de
/// même identité ; le premier (ordre des chemins) est la référence. Sont exclus
/// les fichiers en conflit ou dont l'action a été évitée, et les groupes déjà
/// conformes à droite (tous les membres présents et liés entre eux) : un
/// deuxième passage ne donne donc plus rien.
fn groupes_liens_physiques(
    ctx: &Contexte,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
) -> Vec<Vec<String>> {
    if !ctx.profil.liens.liens_physiques || ctx.mode == Mode::Synchro {
        return Vec::new();
    }
    let mut exclus: BTreeSet<String> = ctx.base_conservee.clone();
    exclus.extend(ctx.conflits.iter().map(|c| cle_de(&c.chemin)));
    let mut par_identite: BTreeMap<IdentiteFichier, Vec<&Entree>> = BTreeMap::new();
    for (k, e) in gauche {
        if e.est_dossier || e.lien.is_some() || exclus.contains(k) {
            continue;
        }
        if let Some(id) = e.identite {
            par_identite.entry(id).or_default().push(e);
        }
    }
    let mut groupes = Vec::new();
    for membres in par_identite.into_values() {
        // Un membre dont l'élément de droite n'est pas un fichier ordinaire est écarté.
        let membres: Vec<&Entree> = membres
            .into_iter()
            .filter(|e| {
                droite
                    .get(&cle_de(&e.chemin_relatif))
                    .is_none_or(|d| !d.est_dossier && d.lien.is_none())
            })
            .collect();
        if membres.len() < 2 {
            continue;
        }
        let identites_droite: Vec<Option<IdentiteFichier>> = membres
            .iter()
            .map(|e| {
                droite
                    .get(&cle_de(&e.chemin_relatif))
                    .and_then(|d| d.identite)
            })
            .collect();
        let conforme = identites_droite[0].is_some()
            && identites_droite.iter().all(|i| *i == identites_droite[0]);
        if !conforme {
            groupes.push(membres.iter().map(|e| e.chemin_relatif.clone()).collect());
        }
    }
    groupes
}

/// Un dossier à supprimer ne l'est que si tout son contenu l'est aussi.
/// Du plus profond au moins profond, pour que les sous-dossiers comptent.
fn resoudre_dossiers(
    ctx: &mut Contexte,
    gauche: &BTreeMap<String, Entree>,
    droite: &BTreeMap<String, Entree>,
) {
    let mut dossiers = std::mem::take(&mut ctx.dossiers_a_supprimer);
    dossiers.sort_by(|a, b| b.0.cmp(&a.0));
    for (cle, cote) in dossiers {
        let (carte, supprimes) = match cote {
            Cote::Gauche => (gauche, &mut ctx.supprimes_gauche),
            Cote::Droite => (droite, &mut ctx.supprimes_droite),
        };
        let prefixe = format!("{cle}/");
        let vide_apres = carte
            .range(prefixe.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefixe))
            .all(|(k, _)| supprimes.contains(k));
        if !vide_apres {
            continue;
        }
        let Some(e) = carte.get(&cle) else { continue };
        // Un dossier dont une partie du contenu a été écartée (filtre,
        // attributs, nom réservé, lien ignoré) n'est jamais « vide » : ni
        // action, ni avertissement « seront supprimé(s) » pour un dossier
        // que l'exécution conserverait de toute façon.
        if e.contient_ecartes {
            continue;
        }
        supprimes.insert(cle.clone());
        let action = match cote {
            Cote::Gauche => Action::SupprimerGauche(e.chemin_relatif.clone()),
            Cote::Droite => Action::SupprimerDroite(e.chemin_relatif.clone()),
        };
        ctx.suppressions.push((cle, action));
    }
}

/// Dates à retenir pour un fichier à date non fiable jugé identique : pour
/// chaque côté dont la date est approximative, la date de référence est celle de
/// l'autre côté s'il est fiable, sinon celle de la gauche. Une date inconnue
/// (0) ne sert ni d'observation ni de référence : rien n'est retenu.
fn adoption(g: &Entree, d: &Entree) -> Option<IdentiquePresume> {
    let reference = if !g.date_approx {
        g.mtime
    } else if !d.date_approx {
        d.mtime
    } else {
        g.mtime
    };
    if reference == 0 {
        return None;
    }
    let cote = |e: &Entree| {
        (e.date_approx && e.mtime != 0).then_some(DateAdoptee {
            observe: e.mtime,
            reference,
        })
    };
    let (gauche, droite) = (cote(g), cote(d));
    if gauche.is_none() && droite.is_none() {
        return None;
    }
    Some(IdentiquePresume {
        chemin: g.chemin_relatif.clone(),
        taille: g.taille,
        gauche,
        droite,
    })
}

fn copier_g(g: &Entree) -> Action {
    if g.lien.is_some() {
        Action::CopierLienGaucheVersDroite(g.chemin_relatif.clone())
    } else if g.est_dossier {
        Action::CreerDossierDroite(g.chemin_relatif.clone())
    } else {
        Action::CopierGaucheVersDroite(g.chemin_relatif.clone())
    }
}

fn copier_d(d: &Entree) -> Action {
    if d.lien.is_some() {
        Action::CopierLienDroiteVersGauche(d.chemin_relatif.clone())
    } else if d.est_dossier {
        Action::CreerDossierGauche(d.chemin_relatif.clone())
    } else {
        Action::CopierDroiteVersGauche(d.chemin_relatif.clone())
    }
}

/// Côté qui écrase l'autre selon la décision `deux_cotes` (`None` = rien).
fn gagnant_deux_cotes(
    decision: DecisionDeuxCotes,
    diff: Difference,
    g: &Entree,
    d: &Entree,
) -> Option<Cote> {
    let plus_recent = match diff {
        Difference::GaucheRecent => Some(Cote::Gauche),
        Difference::DroiteRecent => Some(Cote::Droite),
        _ => None,
    };
    let plus_grand = match g.taille.cmp(&d.taille) {
        std::cmp::Ordering::Greater => Some(Cote::Gauche),
        std::cmp::Ordering::Less => Some(Cote::Droite),
        std::cmp::Ordering::Equal => None,
    };
    let inverse = |c: Option<Cote>| {
        c.map(|c| match c {
            Cote::Gauche => Cote::Droite,
            Cote::Droite => Cote::Gauche,
        })
    };
    match decision {
        DecisionDeuxCotes::GaucheEcrase => Some(Cote::Gauche),
        DecisionDeuxCotes::DroiteEcrase => Some(Cote::Droite),
        DecisionDeuxCotes::PlusRecent => plus_recent,
        DecisionDeuxCotes::PlusAncien => inverse(plus_recent),
        DecisionDeuxCotes::PlusGrand => plus_grand,
        DecisionDeuxCotes::PlusPetit => inverse(plus_grand),
        DecisionDeuxCotes::Rien => None,
    }
}

/// Sécurité NTFS seule différente (`securite.comparer`, sauvegarde et miroir) :
/// le contenu est identique, seule l'ACL est recopiée. La gauche écrase par
/// défaut ; `deux_cotes = droite_ecrase` inverse le sens, `rien` ne fait rien.
fn securite_seule(ctx: &mut Contexte, g: &Entree, d: &Entree) {
    if !ctx.profil.securite.comparer || ctx.mode == Mode::Synchro {
        return;
    }
    let (Some(sg), Some(sd)) = (g.securite, d.securite) else {
        return;
    };
    if sg == sd {
        return;
    }
    match ctx
        .profil
        .decisions
        .deux_cotes
        .unwrap_or(DecisionDeuxCotes::GaucheEcrase)
    {
        DecisionDeuxCotes::Rien => {}
        DecisionDeuxCotes::DroiteEcrase => ctx.ecritures.push(
            Action::CopierSecuriteDroiteVersGauche(d.chemin_relatif.clone()),
        ),
        _ => ctx.ecritures.push(Action::CopierSecuriteGaucheVersDroite(
            g.chemin_relatif.clone(),
        )),
    }
}

/// Deux éléments présents des deux côtés dont l'un au moins est un lien. Un lien
/// face à un élément réel (fichier ou dossier) est TOUJOURS un conflit : rien
/// n'est supprimé ni remplacé automatiquement.
fn deux_cotes_liens(ctx: &mut Contexte, cle: &str, g: &Entree, d: &Entree) {
    let (Some(lg), Some(ld)) = (&g.lien, &d.lien) else {
        ctx.conflit(
            &g.chemin_relatif,
            "Un côté est un lien, l'autre un élément réel",
        );
        ctx.sous_conflit_lien.push(format!("{cle}/"));
        return;
    };
    if ctx.liens_equivalents(lg, ld) {
        return;
    }
    if ctx.mode != Mode::Synchro {
        let ecrase = match ctx
            .profil
            .decisions
            .deux_cotes
            .unwrap_or(DecisionDeuxCotes::GaucheEcrase)
        {
            DecisionDeuxCotes::GaucheEcrase => Some(Cote::Gauche),
            DecisionDeuxCotes::DroiteEcrase => Some(Cote::Droite),
            DecisionDeuxCotes::PlusRecent => plus_recent_lien(ctx, g, d),
            DecisionDeuxCotes::PlusAncien => plus_recent_lien(ctx, g, d).map(|c| {
                if c == Cote::Gauche {
                    Cote::Droite
                } else {
                    Cote::Gauche
                }
            }),
            // Un lien n'a pas de taille : ces décisions ne le concernent pas.
            DecisionDeuxCotes::PlusGrand
            | DecisionDeuxCotes::PlusPetit
            | DecisionDeuxCotes::Rien => None,
        };
        if let Some(c) = ecrase {
            ctx.ecritures.push(match c {
                Cote::Gauche => copier_g(g),
                Cote::Droite => copier_d(d),
            });
        }
        return;
    }
    let (g_modifie, d_modifie) = match ctx.vu(cle) {
        Some(vu) => (
            !ctx.inchange(Cote::Gauche, g, vu),
            !ctx.inchange(Cote::Droite, d, vu),
        ),
        // Première exécution : le plus récent l'emporte, sinon conflit.
        None => {
            match plus_recent_lien(ctx, g, d) {
                Some(c) => ctx.ecritures.push(match c {
                    Cote::Gauche => copier_g(g),
                    Cote::Droite => copier_d(d),
                }),
                None => ctx.conflit(&g.chemin_relatif, "Liens différents de même date"),
            }
            return;
        }
    };
    let cote = match (g_modifie, d_modifie) {
        (true, false) => Some(Cote::Gauche),
        (false, true) => Some(Cote::Droite),
        (false, false) => plus_recent_lien(ctx, g, d),
        (true, true) => match ctx.profil.decisions.conflit {
            ResolutionConflit::Signaler => None,
            ResolutionConflit::Gauche => Some(Cote::Gauche),
            ResolutionConflit::Droite => Some(Cote::Droite),
            ResolutionConflit::PlusRecent => plus_recent_lien(ctx, g, d),
        },
    };
    match cote {
        Some(Cote::Gauche) => ctx.ecritures.push(copier_g(g)),
        Some(Cote::Droite) => ctx.ecritures.push(copier_d(d)),
        None => ctx.conflit(
            &g.chemin_relatif,
            "Lien modifié des deux côtés depuis la dernière synchronisation",
        ),
    }
}

/// Côté dont le lien est le plus récent (selon la tolérance), `None` si égaux.
fn plus_recent_lien(ctx: &Contexte, g: &Entree, d: &Entree) -> Option<Cote> {
    if ctx.tol.dates_egales(g.mtime, d.mtime) {
        None
    } else if g.mtime > d.mtime {
        Some(Cote::Gauche)
    } else {
        Some(Cote::Droite)
    }
}

fn deux_cotes(ctx: &mut Contexte, cle: &str, g: &Entree, d: &Entree) {
    if g.lien.is_some() || d.lien.is_some() {
        return deux_cotes_liens(ctx, cle, g, d);
    }
    if g.est_dossier && d.est_dossier {
        securite_seule(ctx, g, d);
        return;
    }
    if g.est_dossier != d.est_dossier {
        ctx.conflit(
            &g.chemin_relatif,
            "Un côté est un fichier, l'autre un dossier",
        );
        return;
    }
    let diff = ctx.difference(g, d);
    if diff == Difference::Aucune {
        securite_seule(ctx, g, d);
        return;
    }
    if ctx.mode != Mode::Synchro {
        // Sauvegarde et miroir : selon `deux_cotes` (la gauche écrase par défaut).
        let mut decision = ctx
            .profil
            .decisions
            .deux_cotes
            .unwrap_or(DecisionDeuxCotes::GaucheEcrase);
        // Date non fiable : « plus récent » et « plus ancien » n'ont pas de
        // sens, le côté source l'emporte (§4.4).
        if diff == Difference::DateNonFiable
            && matches!(
                decision,
                DecisionDeuxCotes::PlusRecent | DecisionDeuxCotes::PlusAncien
            )
        {
            decision = DecisionDeuxCotes::GaucheEcrase;
        }
        if let Some(cote) = gagnant_deux_cotes(decision, diff, g, d) {
            ctx.ecraser(cote, g, d);
        }
        return;
    }
    match diff {
        Difference::DateNonFiable => {
            // Jamais d'écrasement sur une date douteuse, quelle que soit la
            // résolution automatique des conflits du profil.
            ctx.conflit(
                &g.chemin_relatif,
                "Date distante non fiable : tailles différentes, aucun côté ne peut être déclaré le plus récent",
            );
            return;
        }
        Difference::TailleMemeDate => {
            conflit_fichier(ctx, g, d, "Taille différente à la même date");
            return;
        }
        Difference::ContenuMemeDate => {
            conflit_fichier(ctx, g, d, "Contenu différent à taille et date égales");
            return;
        }
        _ => {}
    }
    let plus_recent = if diff == Difference::GaucheRecent {
        Cote::Gauche
    } else {
        Cote::Droite
    };
    let Some(vu) = ctx.vu(cle) else {
        ctx.ecraser(plus_recent, g, d);
        return;
    };
    let g_modifie = !ctx.inchange(Cote::Gauche, g, vu);
    let d_modifie = !ctx.inchange(Cote::Droite, d, vu);
    match (g_modifie, d_modifie) {
        (true, true) => conflit_fichier(
            ctx,
            g,
            d,
            "Modifié des deux côtés depuis la dernière synchronisation",
        ),
        (true, false) => ctx.ecraser(Cote::Gauche, g, d),
        (false, true) => ctx.ecraser(Cote::Droite, g, d),
        (false, false) => ctx.ecraser(plus_recent, g, d),
    }
}

/// Conflit entre deux fichiers : résolu selon `decisions.conflit`, sinon signalé.
fn conflit_fichier(ctx: &mut Contexte, g: &Entree, d: &Entree, raison: &str) {
    let cote = match ctx.profil.decisions.conflit {
        ResolutionConflit::Signaler => None,
        ResolutionConflit::Gauche => Some(Cote::Gauche),
        ResolutionConflit::Droite => Some(Cote::Droite),
        ResolutionConflit::PlusRecent => {
            if ctx.tol.dates_egales(g.mtime, d.mtime) {
                None
            } else if g.mtime > d.mtime {
                Some(Cote::Gauche)
            } else {
                Some(Cote::Droite)
            }
        }
    };
    match cote {
        Some(c) => ctx.ecraser(c, g, d),
        None => ctx.conflit(&g.chemin_relatif, raison),
    }
}

fn seul_gauche(ctx: &mut Contexte, cle: &str, g: &Entree) {
    if ctx.sous_un_conflit_de_lien(cle) {
        return;
    }
    if ctx.mode == Mode::Synchro {
        if let Some(vu) = ctx.vu(cle) {
            if ctx.inchange(Cote::Gauche, g, vu) {
                ctx.propager_suppression(Cote::Gauche, g, cle);
            } else {
                ctx.conflit(&g.chemin_relatif, "Supprimé à droite mais modifié à gauche");
            }
            return;
        }
        ctx.ecritures.push(copier_g(g));
        return;
    }
    match ctx
        .profil
        .decisions
        .seulement_gauche
        .unwrap_or(DecisionUnCote::Copier)
    {
        DecisionUnCote::Copier => ctx.ecritures.push(copier_g(g)),
        DecisionUnCote::Supprimer => ctx.supprimer(Cote::Gauche, g, cle),
        DecisionUnCote::Rien => {}
    }
}

fn seul_droite(ctx: &mut Contexte, cle: &str, d: &Entree) {
    if ctx.sous_un_conflit_de_lien(cle) {
        return;
    }
    if ctx.mode == Mode::Synchro {
        if let Some(vu) = ctx.vu(cle) {
            if ctx.inchange(Cote::Droite, d, vu) {
                ctx.propager_suppression(Cote::Droite, d, cle);
            } else {
                ctx.conflit(&d.chemin_relatif, "Supprimé à gauche mais modifié à droite");
            }
        } else {
            ctx.ecritures.push(copier_d(d));
        }
        return;
    }
    let defaut = if ctx.mode == Mode::Miroir {
        DecisionUnCote::Supprimer
    } else {
        DecisionUnCote::Rien
    };
    match ctx.profil.decisions.seulement_droite.unwrap_or(defaut) {
        DecisionUnCote::Copier => ctx.ecritures.push(copier_d(d)),
        DecisionUnCote::Supprimer => ctx.supprimer(Cote::Droite, d, cle),
        DecisionUnCote::Rien => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::DecisionUnCote;

    fn fic(nom: &str, taille: u64, mtime: i64) -> (String, Entree) {
        (
            nom.to_lowercase(),
            Entree {
                chemin_relatif: nom.into(),
                est_dossier: false,
                taille,
                mtime,
                attributs: 0,
                lecture_seule: false,
                ..Default::default()
            },
        )
    }
    fn dos(nom: &str) -> (String, Entree) {
        (
            nom.to_lowercase(),
            Entree {
                chemin_relatif: nom.into(),
                est_dossier: true,
                taille: 0,
                mtime: 0,
                attributs: 0,
                lecture_seule: false,
                ..Default::default()
            },
        )
    }
    fn carte(v: Vec<(String, Entree)>) -> BTreeMap<String, Entree> {
        v.into_iter().collect()
    }
    fn profil(mode: Mode) -> Profil {
        Profil::nouveau("t", "g", "d", mode)
    }
    fn base(vus: &[(&str, u64, i64)]) -> Etat {
        let p = profil(Mode::Synchro);
        let mut e = Etat::vide(&p);
        for (n, t, m) in vus {
            e.fichiers_vus.insert(
                n.to_string(),
                FichierVu {
                    est_dossier: false,
                    taille: *t,
                    mtime: *m,
                },
            );
        }
        e
    }

    #[test]
    fn sauvegarde_ecrase_meme_si_destination_plus_recente() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 2, 900), fic("seul", 1, 1)]);
        let p = planifier(&profil(Mode::Sauvegarde), &g, &d, None);
        assert_eq!(p.actions, vec![Action::CopierGaucheVersDroite("a".into())]);
    }

    #[test]
    fn miroir_supprime_et_avertit() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 1, 100), dos("rep"), fic("rep/x", 1, 1)]);
        let p = planifier(&profil(Mode::Miroir), &g, &d, None);
        assert_eq!(
            p.actions,
            vec![
                Action::SupprimerDroite("rep/x".into()),
                Action::SupprimerDroite("rep".into())
            ]
        );
        assert_eq!(p.avertissements.len(), 1);
    }

    #[test]
    fn synchro_premiere_execution_sans_suppression() {
        let g = carte(vec![fic("a", 1, 100), dos("r")]);
        let d = carte(vec![fic("b", 1, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert_eq!(p.nb_suppressions(), 0);
        assert!(p
            .actions
            .contains(&Action::CopierGaucheVersDroite("a".into())));
        assert!(p.actions.contains(&Action::CreerDossierDroite("r".into())));
        assert!(p
            .actions
            .contains(&Action::CopierDroiteVersGauche("b".into())));
    }

    #[test]
    fn synchro_le_plus_recent_gagne() {
        let g = carte(vec![fic("a", 1, 100), fic("b", 1, 500)]);
        let d = carte(vec![fic("a", 1, 900), fic("b", 1, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert!(p
            .actions
            .contains(&Action::CopierDroiteVersGauche("a".into())));
        assert!(p
            .actions
            .contains(&Action::CopierGaucheVersDroite("b".into())));
    }

    #[test]
    fn synchro_suppression_propagee_et_conflits() {
        let b = base(&[("a", 1, 100), ("b", 1, 100), ("c", 1, 100)]);
        // a : supprimé à droite, inchangé à gauche ; b : supprimé à droite, modifié à gauche ;
        // c : modifié des deux côtés.
        let g = carte(vec![fic("a", 1, 100), fic("b", 5, 300), fic("c", 2, 300)]);
        let d = carte(vec![fic("c", 3, 400)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, Some(&b));
        assert!(p.actions.contains(&Action::SupprimerGauche("a".into())));
        assert_eq!(p.conflits.len(), 2);
        assert!(p.conflits.iter().any(|c| c.chemin == "b"));
        assert!(p.conflits.iter().any(|c| c.chemin == "c"));
    }

    #[test]
    fn synchro_taille_differente_meme_date_est_conflit() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![fic("a", 2, 100)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, None);
        assert_eq!(p.conflits.len(), 1);
    }

    #[test]
    fn un_seul_cote_modifie_gagne_meme_sil_est_plus_ancien() {
        let b = base(&[("a", 1, 500)]);
        let g = carte(vec![fic("a", 7, 100)]); // modifié, mais daté plus ancien
        let d = carte(vec![fic("a", 1, 500)]);
        let p = planifier(&profil(Mode::Synchro), &g, &d, Some(&b));
        assert_eq!(p.actions, vec![Action::CopierGaucheVersDroite("a".into())]);
    }

    fn profil_avec(mode: Mode, f: impl FnOnce(&mut Profil)) -> Profil {
        let mut p = profil(mode);
        f(&mut p);
        p
    }

    #[test]
    fn delai_suppression_avec_maintenant_injecte() {
        let now = 10_000_000;
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![
            fic("a", 1, 100),
            fic("vieux", 1, now - 31 * 86_400),
            fic("recent", 1, now - 29 * 86_400),
            dos("rep"),
            fic("rep/x", 1, now - 29 * 86_400),
            dos("vide"),
            fic("vide/y", 1, now - 40 * 86_400),
        ]);
        let p = profil_avec(Mode::Miroir, |p| p.decisions.delai_suppression_jours = 30);
        let plan = planifier_a(&p, &g, &d, None, now);
        assert_eq!(
            plan.actions,
            vec![
                Action::SupprimerDroite("vieux".into()),
                Action::SupprimerDroite("vide/y".into()),
                Action::SupprimerDroite("vide".into()),
            ]
        );
        assert!(plan.avertissements.iter().any(|a| a.contains("différée")));
        // sans délai : tout part, dans l'ordre contenu avant dossier
        let plan0 = planifier_a(&profil(Mode::Miroir), &g, &d, None, now);
        assert_eq!(plan0.nb_suppressions(), 6);
    }

    #[test]
    fn decisions_seulement_gauche_et_droite_dans_le_plan() {
        let g = carte(vec![dos("r"), fic("r/a", 1, 5), fic("b", 1, 5)]);
        let d = carte(vec![fic("c", 1, 5)]);
        let p = profil_avec(Mode::Sauvegarde, |p| {
            p.decisions.seulement_gauche = Some(DecisionUnCote::Supprimer);
            p.decisions.seulement_droite = Some(DecisionUnCote::Copier);
        });
        let plan = planifier_a(&p, &g, &d, None, 1_000_000_000);
        assert_eq!(
            plan.actions,
            vec![
                Action::CopierDroiteVersGauche("c".into()),
                Action::SupprimerGauche("r/a".into()),
                Action::SupprimerGauche("r".into()),
                Action::SupprimerGauche("b".into()),
            ]
        );
    }

    fn ro(mut e: (String, Entree)) -> (String, Entree) {
        e.1.lecture_seule = true;
        e
    }

    #[test]
    fn suppression_de_lecture_seule_evitee_dans_tous_les_modes() {
        let g = carte(vec![fic("a", 1, 100)]);
        let d = carte(vec![
            fic("a", 1, 100),
            ro(fic("protege", 1, 1)),
            fic("libre", 1, 1),
            dos("rep"),
            ro(fic("rep/p", 1, 1)),
        ]);
        let p = profil_avec(Mode::Miroir, |p| {
            p.attributs.ne_pas_supprimer_lecture_seule = true
        });
        let plan = planifier_a(&p, &g, &d, None, 1_000_000_000);
        // Le fichier protégé reste, et le dossier qui le contient aussi.
        assert_eq!(plan.actions, vec![Action::SupprimerDroite("libre".into())]);
        assert!(plan
            .avertissements
            .iter()
            .any(|a| a.contains("protege") && a.contains("lecture seule")));
        // Option désactivée : tout part.
        let p = profil(Mode::Miroir);
        let plan = planifier_a(&p, &g, &d, None, 1_000_000_000);
        assert_eq!(plan.nb_suppressions(), 5 - 1);
        // Option activée mais fichier modifiable : supprimé.
        let d2 = carte(vec![fic("libre", 1, 1)]);
        let p = profil_avec(Mode::Miroir, |p| {
            p.attributs.ne_pas_supprimer_lecture_seule = true
        });
        let plan = planifier_a(&p, &g, &d2, None, 1_000_000_000);
        assert_eq!(plan.nb_suppressions(), 1);
    }

    #[test]
    fn suppression_propagee_en_synchro_evitee_si_lecture_seule() {
        let b = base(&[("a", 1, 100), ("b", 1, 100), ("rep", 0, 0)]);
        let g = carte(vec![
            ro(fic("a", 1, 100)),
            fic("b", 1, 100),
            dos("rep"),
            ro(fic("rep/x", 1, 100)),
        ]);
        let d = carte(vec![]);
        let mut b = b;
        b.fichiers_vus.insert(
            "rep".into(),
            FichierVu {
                est_dossier: true,
                taille: 0,
                mtime: 0,
            },
        );
        b.fichiers_vus.insert(
            "rep/x".into(),
            FichierVu {
                est_dossier: false,
                taille: 1,
                mtime: 100,
            },
        );
        let p = profil_avec(Mode::Synchro, |p| {
            p.attributs.ne_pas_supprimer_lecture_seule = true
        });
        let plan = planifier_a(&p, &g, &d, Some(&b), 1_000_000_000);
        assert_eq!(plan.actions, vec![Action::SupprimerGauche("b".into())]);
        assert_eq!(
            plan.avertissements
                .iter()
                .filter(|a| a.contains("suppression évitée"))
                .count(),
            2
        );
    }

    #[test]
    fn ecrasement_de_lecture_seule_evite_dans_tous_les_modes() {
        let g = carte(vec![fic("a", 1, 900), fic("b", 1, 900)]);
        let d = carte(vec![ro(fic("a", 2, 100)), fic("b", 2, 100)]);
        for mode in [Mode::Sauvegarde, Mode::Miroir, Mode::Synchro] {
            let p = profil_avec(mode, |p| p.attributs.ne_pas_ecraser_lecture_seule = true);
            let plan = planifier_a(&p, &g, &d, None, 1_000_000_000);
            assert_eq!(
                plan.actions,
                vec![Action::CopierGaucheVersDroite("b".into())],
                "{mode:?}"
            );
            assert!(
                plan.avertissements
                    .iter()
                    .any(|a| a.contains("a :") && a.contains("remplacement évité")),
                "{mode:?}"
            );
            // Sans l'option : les deux fichiers sont copiés.
            let plan = planifier_a(&profil(mode), &g, &d, None, 1_000_000_000);
            assert_eq!(plan.actions.len(), 2, "{mode:?}");
        }
        // Synchro : la destination est à gauche quand la droite est plus récente.
        let g = carte(vec![ro(fic("a", 1, 100))]);
        let d = carte(vec![fic("a", 2, 900)]);
        let p = profil_avec(Mode::Synchro, |p| {
            p.attributs.ne_pas_ecraser_lecture_seule = true
        });
        let plan = planifier_a(&p, &g, &d, None, 1_000_000_000);
        assert!(plan.actions.is_empty());
        assert_eq!(plan.avertissements.len(), 1);
    }
}
