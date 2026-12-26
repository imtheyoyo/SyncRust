//! Scan d'un emplacement distant (lot A, `docs/PLAN_v0.4.md` §6.5 et §9).
//!
//! [`parcourir_arborescence`] parcourt un emplacement par
//! [`Emplacement::lister_dossier`] et applique les règles du scan disque
//! (`scan::scanner_avec`) : filtres, noms réservés, `contient_ecartes`. Les
//! règles propres à un serveur s'y ajoutent.
//!
//! # Noms
//!
//! Les noms sont ceux que renvoie `lister_dossier` : ils sont **déjà traduits**
//! par les clients FTP et SFTP (caractères interdits sous Windows en `%XX`,
//! `%` en `%25`, décision du 11/12/2026). Le scan ne traduit rien et ne
//! retraduit rien : il manipule des noms opaques, la clé de correspondance
//! restant le nom en minuscules ([`crate::scan::cle`]).
//!
//! # Éléments jamais retenus
//!
//! | Élément | Traitement |
//! |---|---|
//! | dossier `$SRV$` (casse indifférente) | ignoré sans bruit (versions) ; le parent porte `contient_ecartes` |
//! | fichier `*.syncrust.tmp` | ignoré, inscrit dans [`ResultatScan::reserves`] |
//! | fichier `X.ancien.syncrust.tmp` | mise de côté inscrite dans [`ResultatScan::mises_de_cote`] ; sans `X` dans le dossier, elle est vue **comme `X`** (aucune suppression propagée) |
//! | lien symbolique | jamais suivi, inscrit dans [`ResultatScan::liens_ignores`], avertissement |
//! | élément spécial (périphérique, tube) | ignoré, avertissement |
//! | nom invalide (`/`, `\`, contrôle, `.`, `..`, vide) | ignoré, avertissement |
//! | collision de casse (`A.txt` et `a.txt`) | **les deux** ignorés, avertissement |
//! | dossier illisible (erreur non fatale) | ignoré avec son contenu, avertissement |
//!
//! Un lien, un élément spécial, un nom invalide, une collision ou un dossier
//! illisible sont aussi inscrits
//! dans [`ResultatScan::ecartes_attributs`] : [`crate::scan::combiner_scans`]
//! les retire alors **des deux côtés**. Sans cela, l'élément du côté local
//! serait vu comme « absent à distance » : copié par-dessus un fichier
//! distant que le scan n'a pas pu comparer, ou, en synchro, pris pour une
//! suppression distante.
//!
//! Une erreur **fatale** (connexion perdue) ou une erreur sur la racine
//! interrompt le scan : jamais de liste partielle prise pour la réalité.
//!
//! # Dates
//!
//! `date_approx` est vrai pour un fichier dont la liste donne une date peu
//! fiable (`ElementDistant::date_approx`), dont la date est inconnue
//! (`mtime = None`, date 0), ou quand l'emplacement ne conserve pas les dates
//! posées (`Capacites::dates_exactes` faux). La table des dates
//! ([`crate::distant::dates`]) lève ce doute pour les fichiers qu'elle connaît ;
//! pour les autres, `comparaison` et `plan` appliquent les règles du §4.4.

use crate::emplacement::{ElementDistant, Emplacement, NatureElement};
use crate::erreur::{Erreur, Result};
use crate::filtre::Filtre;
use crate::scan::{cle, Entree, ResultatScan};
use std::collections::{BTreeMap, BTreeSet};

/// Dossier de versions, toujours ignoré (insensible à la casse).
pub const DOSSIER_VERSIONS: &str = "$SRV$";
/// Suffixe des temporaires d'écriture (insensible à la casse).
pub const SUFFIXE_TEMPORAIRE: &str = ".syncrust.tmp";
/// Suffixe des mises de côté (ancien contenu pendant un remplacement).
pub const SUFFIXE_MISE_DE_COTE: &str = ".ancien.syncrust.tmp";
/// Profondeur maximale parcourue (garde contre un serveur qui boucle).
const PROFONDEUR_MAX: usize = 256;

/// Vrai si `nom` se termine par `suffixe` (ASCII, casse indifférente).
fn finit_par(nom: &str, suffixe: &str) -> bool {
    let (n, s) = (nom.len(), suffixe.len());
    n >= s && nom.is_char_boundary(n - s) && nom[n - s..].eq_ignore_ascii_case(suffixe)
}

/// Nom accepté comme composant de chemin : ni vide, ni `.` ou `..`, ni `/`,
/// `\` ou caractère de contrôle (NUL compris).
fn nom_valide(nom: &str) -> bool {
    !nom.is_empty()
        && nom != "."
        && nom != ".."
        && !nom.chars().any(|c| c == '/' || c == '\\' || c.is_control())
}

/// Ce qu'un élément listé devient dans le scan.
enum Role {
    /// Candidat à une entrée (nom effectif, éventuellement celui de la cible
    /// d'une mise de côté orpheline).
    Candidat { nom: String, depuis_mise: bool },
    /// Déjà traité (réservé, lien, invalide…), le parent porte `contient_ecartes`.
    Ecarte,
}

struct Parcours<'a> {
    filtre: &'a Filtre,
    dates_exactes: bool,
    res: ResultatScan,
    /// Dossiers restant à parcourir : chemin relatif et profondeur.
    pile: Vec<(String, usize)>,
}

fn relatif(parent: &str, nom: &str) -> String {
    if parent.is_empty() {
        nom.to_string()
    } else {
        format!("{parent}/{nom}")
    }
}

impl Parcours<'_> {
    /// Écarte un élément des DEUX côtés (voir l'en-tête du module). Sans effet
    /// si le chemin contient `/` : la clé ne désignerait pas un seul élément.
    fn ecarter_des_deux_cotes(&mut self, chemin: &str) {
        if !chemin.is_empty() {
            self.res.ecartes_attributs.push(cle(chemin));
        }
    }

    /// Traite le contenu du dossier `parent` (`""` : la racine).
    fn traiter_dossier(
        &mut self,
        parent: &str,
        profondeur: usize,
        mut elements: Vec<ElementDistant>,
    ) {
        // Ordre déterministe, quel que soit celui du serveur.
        elements.sort_by(|a, b| a.nom.cmp(&b.nom));
        let presents: BTreeSet<String> = elements.iter().map(|e| e.nom.to_lowercase()).collect();
        let mut ecarte = false;
        let mut candidats: Vec<(String, bool, ElementDistant)> = Vec::new();

        for el in elements {
            match self.classer(parent, &presents, &el) {
                Role::Ecarte => ecarte = true,
                Role::Candidat { nom, depuis_mise } => candidats.push((nom, depuis_mise, el)),
            }
        }

        // Collisions de casse : tous les candidats d'un même nom en minuscules.
        let mut groupes: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, (nom, _, _)) in candidats.iter().enumerate() {
            groupes.entry(nom.to_lowercase()).or_default().push(i);
        }
        let mut en_collision: BTreeSet<usize> = BTreeSet::new();
        for membres in groupes.values().filter(|m| m.len() > 1) {
            let retenus = membres.iter().any(|&i| {
                let (nom, _, el) = &candidats[i];
                self.filtre
                    .retenir(&relatif(parent, nom), el.nature == NatureElement::Dossier)
            });
            if retenus {
                let noms: Vec<String> = membres
                    .iter()
                    .map(|&i| format!("« {} »", relatif(parent, &candidats[i].0)))
                    .collect();
                self.res.avertissements.push(format!(
                    "collision de casse sur le serveur, éléments ignorés : {}",
                    noms.join(", ")
                ));
                for &i in membres {
                    let chemin = relatif(parent, &candidats[i].0);
                    self.ecarter_des_deux_cotes(&chemin);
                }
            }
            en_collision.extend(membres);
        }

        for (i, (nom, depuis_mise, el)) in candidats.into_iter().enumerate() {
            if en_collision.contains(&i) {
                ecarte = true;
                continue;
            }
            let chemin = relatif(parent, &nom);
            let est_dossier = el.nature == NatureElement::Dossier;
            if !self.filtre.retenir(&chemin, est_dossier) {
                ecarte = true;
                continue;
            }
            let mut entree = Entree {
                chemin_relatif: chemin.clone(),
                est_dossier,
                taille: if est_dossier { 0 } else { el.taille },
                mtime: el.mtime.unwrap_or(0),
                ..Entree::default()
            };
            if !est_dossier {
                entree.date_approx =
                    el.date_approx || el.mtime.is_none() || !self.dates_exactes || depuis_mise;
                entree.date_au_jour = el.date_au_jour && el.mtime.is_some();
            }
            self.res.entrees.insert(cle(&chemin), entree);
            if est_dossier {
                if profondeur + 1 >= PROFONDEUR_MAX {
                    self.res.avertissements.push(format!(
                        "dossier distant trop profond, contenu ignoré : « {chemin} »"
                    ));
                    self.ecarter_des_deux_cotes(&chemin);
                    if let Some(e) = self.res.entrees.get_mut(&cle(&chemin)) {
                        e.contient_ecartes = true;
                    }
                } else {
                    self.pile.push((chemin, profondeur + 1));
                }
            }
        }

        if ecarte && !parent.is_empty() {
            if let Some(e) = self.res.entrees.get_mut(&cle(parent)) {
                e.contient_ecartes = true;
            }
        }
    }

    /// Classe un élément listé : noms réservés, liens, invalides ; le reste est
    /// un candidat.
    fn classer(&mut self, parent: &str, presents: &BTreeSet<String>, el: &ElementDistant) -> Role {
        let nom = el.nom.as_str();
        let chemin = relatif(parent, nom);
        if !nom_valide(nom) {
            self.res.avertissements.push(format!(
                "nom distant invalide ignoré : {chemin:?} (dans « {parent} »)"
            ));
            if !nom.contains('/') {
                self.ecarter_des_deux_cotes(&chemin);
            }
            return Role::Ecarte;
        }
        match el.nature {
            NatureElement::Lien => {
                // Un lien au nom réservé (copie en cours) n'est jamais un élément.
                // Écarté des deux côtés : un fichier local homonyme ne doit
                // être ni copié par-dessus le lien, ni supprimé (synchro).
                self.ecarter_des_deux_cotes(&chemin);
                if finit_par(nom, SUFFIXE_TEMPORAIRE) {
                    self.res.reserves.push(chemin);
                } else if self.filtre.retenir(&chemin, false) {
                    self.res.avertissements.push(format!(
                        "lien distant ignoré : {chemin} (les liens ne sont jamais suivis)"
                    ));
                    self.res.liens_ignores.push(chemin);
                }
                Role::Ecarte
            }
            NatureElement::Autre => {
                // Même règle que pour un lien.
                self.ecarter_des_deux_cotes(&chemin);
                if self.filtre.retenir(&chemin, false) {
                    self.res
                        .avertissements
                        .push(format!("élément spécial distant ignoré : {chemin}"));
                }
                Role::Ecarte
            }
            NatureElement::Dossier => {
                if nom.eq_ignore_ascii_case(DOSSIER_VERSIONS) {
                    Role::Ecarte
                } else {
                    Role::Candidat {
                        nom: nom.to_string(),
                        depuis_mise: false,
                    }
                }
            }
            NatureElement::Fichier => {
                if finit_par(nom, SUFFIXE_MISE_DE_COTE) {
                    return self.mise_de_cote(parent, presents, el);
                }
                if finit_par(nom, SUFFIXE_TEMPORAIRE) {
                    self.res.reserves.push(chemin);
                    return Role::Ecarte;
                }
                Role::Candidat {
                    nom: nom.to_string(),
                    depuis_mise: false,
                }
            }
        }
    }

    /// `X.ancien.syncrust.tmp` : toujours inscrite dans `mises_de_cote`. Sans
    /// `X` dans le dossier, c'est l'ancien contenu de `X` : le plan la traite
    /// comme `X` (sa date est suspecte : la mise de côté est un renommage).
    fn mise_de_cote(
        &mut self,
        parent: &str,
        presents: &BTreeSet<String>,
        el: &ElementDistant,
    ) -> Role {
        let nom = el.nom.as_str();
        self.res.mises_de_cote.push(relatif(parent, nom));
        let cible = &nom[..nom.len() - SUFFIXE_MISE_DE_COTE.len()];
        if !nom_valide(cible) || presents.contains(&cible.to_lowercase()) {
            // Reste d'une exécution dont `X` existe : supprimé à l'exécution.
            return Role::Ecarte;
        }
        Role::Candidat {
            nom: cible.to_string(),
            depuis_mise: true,
        }
    }
}

/// Parcourt `e` depuis sa racine (une racine absente donne un résultat vide).
///
/// Une erreur fatale de l'emplacement, ou une erreur sur la racine, est une
/// `Erreur::Distant` : le scan ne renvoie jamais une liste partielle. Un
/// sous-dossier illisible (erreur non fatale) est ignoré avec son contenu, des
/// deux côtés (voir l'en-tête du module).
pub fn parcourir_arborescence(e: &mut dyn Emplacement, filtre: &Filtre) -> Result<ResultatScan> {
    let description = e.description();
    let mut p = Parcours {
        filtre,
        dates_exactes: e.capacites().dates_exactes,
        res: ResultatScan::default(),
        pile: vec![(String::new(), 0)],
    };
    while let Some((dossier, profondeur)) = p.pile.pop() {
        // Échéance et annulation (v0.5) : avant chaque dossier, si le moteur
        // en a activé une pour ce fil. Jamais de liste partielle renvoyée.
        crate::interruption::verifier_scan()?;
        match e.lister_dossier(&dossier) {
            Ok(elements) => p.traiter_dossier(&dossier, profondeur, elements),
            Err(x) if x.fatale || dossier.is_empty() => {
                return Err(Erreur::Distant(format!(
                    "scan de {description} impossible : {}",
                    x.message
                )));
            }
            Err(x) => {
                p.res.avertissements.push(format!(
                    "dossier distant illisible, ignoré avec son contenu : {dossier} ({})",
                    x.message
                ));
                p.ecarter_des_deux_cotes(&dossier);
                if let Some(e) = p.res.entrees.get_mut(&cle(&dossier)) {
                    e.contient_ecartes = true;
                }
                if let Some((haut, _)) = dossier.rsplit_once('/') {
                    if let Some(e) = p.res.entrees.get_mut(&cle(haut)) {
                        e.contient_ecartes = true;
                    }
                }
            }
        }
    }
    // Ordre déterministe (la pile parcourt les dossiers en ordre inverse).
    p.res.liens_ignores.sort();
    p.res.reserves.sort();
    p.res.mises_de_cote.sort();
    Ok(p.res)
}
