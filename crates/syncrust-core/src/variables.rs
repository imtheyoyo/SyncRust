//! Variables `%NOM%` : développement dans les chemins, filtres et programmes,
//! et compteur `%AUTOINC%` persistant.

use crate::erreur::{Erreur, Result};
use crate::profil::{Profil, Programme};
use crate::volumes::{self, InfoVolume};
use chrono::{DateTime, Datelike, Local, Timelike};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Profondeur maximale de développement des variables du profil entre elles.
const PROFONDEUR_MAX: usize = 10;

/// Taille maximale (en caractères) du texte produit par le développement d'un
/// texte, récursion comprise (chaque morceau littéral ou valeur obtenu y est
/// compté une fois). Au-delà, le développement s'arrête et le reste est laissé
/// tel quel : une variable qui se contient elle-même ne peut pas faire exploser
/// le texte ni bloquer.
const TAILLE_MAX_DEVELOPPEE: usize = 32_768;

const JOURS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MOIS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Données nécessaires au développement des variables.
#[derive(Debug, Clone)]
pub struct Contexte {
    /// Nom du profil (`%PROFILENAME%`).
    pub profil_nom: String,
    /// Variables utilisateur du profil.
    pub variables: BTreeMap<String, String>,
    /// Valeur courante de `%AUTOINC%` (`None` si le compteur est inactif).
    pub autoinc: Option<u32>,
    /// Instant de référence des variables de date et d'heure.
    pub maintenant: DateTime<Local>,
    /// Variables d'exécution fournies par le moteur (ex. `PROFILEFAILED`, `RUNRESULT`).
    pub supplementaires: BTreeMap<String, String>,
    /// Si vrai, ni les variables d'environnement ni `THISPATH` / `THISDRIVE`
    /// ne sont développées (elles restent telles quelles) : sert aux outils qui
    /// ne doivent rien révéler de l'environnement de la machine.
    pub sans_environnement: bool,
}

impl Contexte {
    /// Contexte d'un profil à l'instant présent.
    pub fn depuis_profil(profil: &Profil) -> Contexte {
        Contexte {
            profil_nom: profil.nom.clone(),
            variables: profil.variables.clone(),
            autoinc: autoinc_courant(profil),
            maintenant: Local::now(),
            supplementaires: BTreeMap::new(),
            sans_environnement: false,
        }
    }

    /// Désactive les variables d'environnement, `THISPATH` et `THISDRIVE`.
    pub fn sans_environnement(mut self) -> Contexte {
        self.sans_environnement = true;
        self
    }

    /// Ajoute une variable d'exécution.
    pub fn avec_supplementaire(mut self, nom: &str, valeur: &str) -> Contexte {
        self.supplementaires
            .insert(nom.to_string(), valeur.to_string());
        self
    }
}

/// Cherche `nom` dans une table sans tenir compte de la casse.
fn chercher<'a>(table: &'a BTreeMap<String, String>, nom: &str) -> Option<&'a String> {
    table.get(nom).or_else(|| {
        let bas = nom.to_lowercase();
        table
            .iter()
            .find(|(k, _)| k.to_lowercase() == bas)
            .map(|(_, v)| v)
    })
}

/// Valeur d'une variable d'environnement, nom insensible à la casse.
fn environnement(nom: &str) -> Option<String> {
    if let Some(v) = std::env::var_os(nom) {
        return Some(v.to_string_lossy().into_owned());
    }
    let bas = nom.to_lowercase();
    std::env::vars_os()
        .find(|(k, _)| k.to_string_lossy().to_lowercase() == bas)
        .map(|(_, v)| v.to_string_lossy().into_owned())
}

/// Dossier de l'exécutable avec séparateur final.
fn dossier_exe() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return String::new();
    };
    let Some(dossier) = exe.parent() else {
        return String::new();
    };
    let mut s = dossier.to_string_lossy().into_owned();
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

/// Lecteur de l'exécutable (ex. `C:`) ; vide s'il n'y en a pas.
fn lecteur_exe() -> String {
    let chemin = dossier_exe();
    let mut c = chemin.chars();
    match (c.next(), c.next()) {
        (Some(l), Some(':')) if l.is_ascii_alphabetic() => format!("{l}:"),
        _ => String::new(),
    }
}

/// Valeur d'une variable interne (`nom` en majuscules).
fn variable_interne(nom: &str, ctx: &Contexte) -> Option<String> {
    let d = &ctx.maintenant;
    let aujourdhui = d.date_naive();
    let hier = aujourdhui.pred_opt().unwrap_or(aujourdhui);
    let demain = aujourdhui.succ_opt().unwrap_or(aujourdhui);
    let mois_prec = if d.month() == 1 { 12 } else { d.month() - 1 };
    let mois_suiv = if d.month() == 12 { 1 } else { d.month() + 1 };
    let v = match nom {
        "DAY" => format!("{:02}", d.day()),
        "DAY_P" => format!("{:02}", hier.day()),
        "DAY_N" => format!("{:02}", demain.day()),
        "MONTH" => format!("{:02}", d.month()),
        "MONTH_P" => format!("{mois_prec:02}"),
        "MONTH_N" => format!("{mois_suiv:02}"),
        "YEAR" => format!("{:04}", d.year()),
        "YEAR2" => format!("{:02}", d.year().rem_euclid(100)),
        "YEAR_P" => format!("{:04}", d.year() - 1),
        "YEAR_N" => format!("{:04}", d.year() + 1),
        "DAYOFWEEK" => d.weekday().number_from_monday().to_string(),
        "DAYOFWEEKNAME" => JOURS[d.weekday().num_days_from_monday() as usize].to_string(),
        "MONTHNAME" => MOIS[d.month0() as usize].to_string(),
        "DAYOFYEAR" => d.ordinal().to_string(),
        "WEEKOF" => d.iso_week().week().to_string(),
        "HOUR" => format!("{:02}", d.hour()),
        "MINUTE" => format!("{:02}", d.minute()),
        "SECOND" => format!("{:02}", d.second()),
        "PROFILENAME" => ctx.profil_nom.clone(),
        "THISPATH" if !ctx.sans_environnement => dossier_exe(),
        "THISDRIVE" if !ctx.sans_environnement => lecteur_exe(),
        "AUTOINC" => ctx.autoinc?.to_string(),
        _ => return None,
    };
    Some(v)
}

/// Valeur d'une variable : environnement, profil, supplémentaires, internes.
fn resoudre(nom: &str, ctx: &Contexte, profondeur: usize, budget: &mut Budget) -> Option<String> {
    // Chaque résolution coûte au moins 1, ce qui borne le nombre d'appels.
    depenser(budget, 1);
    let feuille = |v: String, budget: &mut Budget| {
        depenser(budget, v.chars().count());
        Some(v)
    };
    // Variables de volume : traitées comme l'environnement (jamais développées
    // quand `sans_environnement`, d'où le refus générique des outils MCP).
    if volumes::est_variable_a_valeur(nom) || nom.eq_ignore_ascii_case("IGNORE_ERR") {
        if ctx.sans_environnement {
            return None;
        }
        let v = resoudre_volume(nom, budget)?;
        return feuille(v, budget);
    }
    if !ctx.sans_environnement {
        if let Some(v) = environnement(nom) {
            return feuille(v, budget);
        }
    }
    if let Some(v) = chercher(&ctx.variables, nom) {
        return if profondeur < PROFONDEUR_MAX {
            Some(developper_rec(v, ctx, profondeur + 1, budget))
        } else if peut_contenir_reference(v) {
            // Limite de profondeur : jamais de référence laissée développable.
            budget.tronque = true;
            Some(String::new())
        } else {
            feuille(v.clone(), budget)
        };
    }
    if let Some(v) = chercher(&ctx.supplementaires, nom) {
        return feuille(v.clone(), budget);
    }
    let v = variable_interne(&nom.to_uppercase(), ctx)?;
    feuille(v, budget)
}

/// Résout une variable de volume (`LABEL=x`, `SERIAL=x`, `IGNORE_ERR`…). Sur
/// erreur, la variable reste telle quelle et l'erreur est notée dans le budget
/// (elle devient une [`Erreur::Volume`] dans les fonctions `*_verifie`).
fn resoudre_volume(nom: &str, budget: &mut Budget) -> Option<String> {
    // Une seule valeur de recherche par chaîne (réutilisable plusieurs fois).
    if let Some(valeur) = volumes::valeur_de_recherche(nom) {
        match &budget.valeur_recherche {
            Some(deja) if !deja.eq_ignore_ascii_case(valeur) => {
                let message = format!(
                    "une chaîne ne peut contenir qu'une seule valeur de recherche de volume \
                     (« {deja} » et « {valeur} » trouvées)"
                );
                budget.echec_volume(message);
                return None;
            }
            Some(_) => {}
            None => budget.valeur_recherche = Some(valeur.to_string()),
        }
    }
    let ignorer = budget.ignorer_err;
    let resultat = volumes::resoudre(nom, budget.liste_volumes(), ignorer)?;
    match resultat {
        Ok(v) => Some(v),
        Err(e) => {
            budget.echec_volume(e);
            None
        }
    }
}

/// Seconde passe : `%DISKLABEL%` et `%DISKSERIAL%` désignent le volume du
/// lecteur placé en tête de la chaîne déjà développée.
fn passe_disque(texte: String, budget: &mut Budget) -> String {
    let mut sortie = texte.clone();
    for jeton in ["DISKLABEL", "DISKSERIAL"] {
        let motif = format!("%{jeton}%");
        // Minuscules ASCII : les positions en octets sont celles du texte d'origine.
        if !sortie
            .to_ascii_lowercase()
            .contains(&motif.to_ascii_lowercase())
        {
            continue;
        }
        let resultat = volumes::resoudre_disque(jeton, &texte, budget.liste_volumes());
        let valeur = match resultat {
            Some(Ok(v)) => v,
            Some(Err(e)) => {
                budget.echec_volume(e);
                continue;
            }
            None => continue,
        };
        let mut remplace = String::with_capacity(sortie.len());
        let mut reste = sortie.as_str();
        loop {
            let bas = reste.to_ascii_lowercase();
            match bas.find(&motif.to_ascii_lowercase()) {
                Some(i) => {
                    remplace.push_str(&reste[..i]);
                    remplace.push_str(&valeur);
                    reste = &reste[i + motif.len()..];
                }
                None => {
                    remplace.push_str(reste);
                    break;
                }
            }
        }
        sortie = remplace;
    }
    sortie
}

/// Retire `n` caractères du budget de développement.
fn depenser(budget: &mut Budget, n: usize) {
    budget.reste = budget.reste.saturating_sub(n);
}

/// Budget de développement et indicateur de troncature : dès qu'une limite
/// (profondeur ou taille) est atteinte, le texte concerné est supprimé (jamais
/// laissé avec une référence `%X%` encore développable) et `tronque` est levé.
///
/// Porte aussi l'état des variables de volume d'UNE chaîne : liste des volumes
/// (énumérée une seule fois, à la première variable de volume rencontrée, sauf si
/// elle est fournie), valeur de recherche unique, tolérance `%IGNORE_ERR%` et
/// première erreur de volume.
struct Budget {
    reste: usize,
    tronque: bool,
    volumes: Option<Vec<InfoVolume>>,
    valeur_recherche: Option<String>,
    ignorer_err: bool,
    erreur_volume: Option<String>,
}

impl Budget {
    fn nouveau(texte: &str, fournis: Option<&[InfoVolume]>) -> Budget {
        Budget {
            reste: TAILLE_MAX_DEVELOPPEE,
            tronque: false,
            volumes: fournis.map(<[InfoVolume]>::to_vec),
            valeur_recherche: None,
            ignorer_err: volumes::contient_ignore_err(texte),
            erreur_volume: None,
        }
    }

    /// Liste des volumes : fournie, sinon énumérée (une fois).
    fn liste_volumes(&mut self) -> &[InfoVolume] {
        self.volumes.get_or_insert_with(volumes::enumerer)
    }

    /// Mémorise la première erreur de volume (les suivantes sont moins utiles).
    fn echec_volume(&mut self, message: String) {
        self.erreur_volume.get_or_insert(message);
    }
}

/// Vrai si le texte contient au moins deux `%` (donc une référence possible).
fn peut_contenir_reference(texte: &str) -> bool {
    texte.matches('%').count() >= 2
}

fn developper_rec(texte: &str, ctx: &Contexte, profondeur: usize, budget: &mut Budget) -> String {
    let mut sortie = String::with_capacity(texte.len());
    let mut reste = texte;
    while let Some(debut) = reste.find('%') {
        if budget.reste == 0 {
            // Budget épuisé : le reste du texte (qui contient encore une
            // référence possible) est supprimé et la troncature signalée.
            budget.tronque = true;
            return sortie;
        }
        depenser(budget, debut);
        sortie.push_str(&reste[..debut]);
        let apres = &reste[debut + 1..];
        let Some(fin) = apres.find('%') else {
            // Plus de `%` fermant : le reste est littéral.
            sortie.push_str(&reste[debut..]);
            return sortie;
        };
        let nom = &apres[..fin];
        // Les espaces ne sont permis qu'après un préfixe de volume
        // (`%LABEL=Mon disque%`) : `50% de 100%` reste inchangé.
        let valide = !nom.is_empty()
            && (!nom.chars().any(char::is_whitespace) || volumes::est_variable_a_valeur(nom));
        match valide
            .then(|| resoudre(nom, ctx, profondeur, budget))
            .flatten()
        {
            Some(v) => {
                let mut suite = &apres[fin + 1..];
                // `%LABEL=x%\Dossier` : la valeur finit déjà par un séparateur.
                if v.ends_with('\\')
                    && volumes::est_variable_a_valeur(nom)
                    && suite.starts_with(['\\', '/'])
                {
                    suite = &suite[1..];
                }
                sortie.push_str(&v);
                reste = suite;
            }
            None => {
                // `%%` ou variable inconnue : laissé tel quel ; le second `%`
                // peut ouvrir une autre variable.
                sortie.push('%');
                reste = apres;
            }
        }
    }
    sortie.push_str(reste);
    sortie
}

/// Résultat d'un développement : texte, troncature, première erreur de volume.
struct Developpe {
    texte: String,
    tronque: bool,
    erreur_volume: Option<String>,
}

fn developper_signale(texte: &str, ctx: &Contexte, fournis: Option<&[InfoVolume]>) -> Developpe {
    let mut budget = Budget::nouveau(texte, fournis);
    let mut t = developper_rec(texte, ctx, 0, &mut budget);
    if !ctx.sans_environnement && !budget.tronque && t.contains('%') {
        t = passe_disque(t, &mut budget);
    }
    Developpe {
        texte: t,
        tronque: budget.tronque,
        erreur_volume: budget.erreur_volume,
    }
}

/// Développe les `%NOM%` de `texte`. Une variable inconnue et `%%` sont laissés tels quels.
/// Le développement est borné (profondeur 10, 32 768 caractères de travail) :
/// au-delà, le texte concerné est supprimé, jamais laissé développable.
/// Utiliser [`developper_verifie`] quand la troncature doit être une erreur.
pub fn developper(texte: &str, ctx: &Contexte) -> String {
    developper_signale(texte, ctx, None).texte
}

/// Message d'erreur commun aux développements refusés par les bornes.
const MSG_TROP_PROFOND: &str = "développement des variables trop profond ou trop long";

/// Comme [`developper`], mais échoue si une limite de profondeur ou de taille
/// a été atteinte, ou si une variable de volume (`%LABEL=…%`, `%SERIAL=…%`,
/// `%DISKLABEL%`…) ne peut pas être résolue (volume introuvable, plusieurs
/// volumes correspondants sans `%IGNORE_ERR%`, plusieurs valeurs de recherche
/// dans la chaîne) : [`Erreur::Volume`].
pub fn developper_verifie(texte: &str, ctx: &Contexte) -> Result<String> {
    developper_verifie_interne(texte, ctx, None)
}

/// Comme [`developper_verifie`], avec une liste de volumes imposée au lieu de
/// l'énumération du système (tests, outils).
pub fn developper_verifie_avec_volumes(
    texte: &str,
    ctx: &Contexte,
    volumes: &[InfoVolume],
) -> Result<String> {
    developper_verifie_interne(texte, ctx, Some(volumes))
}

fn developper_verifie_interne(
    texte: &str,
    ctx: &Contexte,
    fournis: Option<&[InfoVolume]>,
) -> Result<String> {
    let d = developper_signale(texte, ctx, fournis);
    if d.tronque {
        return Err(Erreur::Profil(format!("{MSG_TROP_PROFOND} : {texte}")));
    }
    match d.erreur_volume {
        Some(e) => Err(Erreur::Volume(e)),
        None => Ok(d.texte),
    }
}

fn developper_chemin(chemin: &Path, ctx: &Contexte, v: Option<&[InfoVolume]>) -> Result<PathBuf> {
    developper_verifie_interne(&chemin.to_string_lossy(), ctx, v).map(PathBuf::from)
}

fn developper_liste(
    liste: &[String],
    ctx: &Contexte,
    v: Option<&[InfoVolume]>,
) -> Result<Vec<String>> {
    liste
        .iter()
        .map(|t| developper_verifie_interne(t, ctx, v))
        .collect()
}

fn developper_programme(
    p: &Programme,
    ctx: &Contexte,
    v: Option<&[InfoVolume]>,
) -> Result<Programme> {
    Ok(Programme {
        commande: developper_verifie_interne(&p.commande, ctx, v)?,
        arguments: developper_liste(&p.arguments, ctx, v)?,
        ..p.clone()
    })
}

/// Copie du profil avec les variables développées dans `gauche`, `droite`,
/// `dossier_etat`, `compression.nom_archive`, `distant.*.cle_privee`, les filtres (inclusions,
/// exclusions, exclusions de versions) et les programmes. Échoue si une limite de développement est atteinte : le
/// moteur et le serveur MCP n'utilisent que cette version.
pub fn developper_profil_verifie(profil: &Profil, ctx: &Contexte) -> Result<Profil> {
    developper_profil_interne(profil, ctx, None)
}

/// Comme [`developper_profil_verifie`], avec une liste de volumes imposée au
/// lieu de l'énumération du système (tests, outils).
pub fn developper_profil_verifie_avec_volumes(
    profil: &Profil,
    ctx: &Contexte,
    volumes: &[InfoVolume],
) -> Result<Profil> {
    developper_profil_interne(profil, ctx, Some(volumes))
}

fn developper_profil_interne(
    profil: &Profil,
    ctx: &Contexte,
    v: Option<&[InfoVolume]>,
) -> Result<Profil> {
    let mut p = profil.clone();
    p.gauche = developper_chemin(&profil.gauche, ctx, v)?;
    p.droite = developper_chemin(&profil.droite, ctx, v)?;
    if let Some(d) = &profil.dossier_etat {
        p.dossier_etat = Some(developper_chemin(d, ctx, v)?);
    }
    p.inclusions = developper_liste(&profil.inclusions, ctx, v)?;
    p.exclusions = developper_liste(&profil.exclusions, ctx, v)?;
    p.versions.exclusions = developper_liste(&profil.versions.exclusions, ctx, v)?;
    p.compression.nom_archive =
        developper_verifie_interne(&profil.compression.nom_archive, ctx, v)?;
    // v0.4 : clés privées SFTP des sections distantes.
    for section in [&mut p.distant.gauche, &mut p.distant.droite]
        .into_iter()
        .flatten()
    {
        if let Some(c) = &section.cle_privee {
            section.cle_privee = Some(developper_chemin(c, ctx, v)?);
        }
    }
    p.programme_avant = profil
        .programme_avant
        .as_ref()
        .map(|x| developper_programme(x, ctx, v))
        .transpose()?;
    p.programme_apres = profil
        .programme_apres
        .as_ref()
        .map(|x| developper_programme(x, ctx, v))
        .transpose()?;
    Ok(p)
}

/// Variante tolérante de [`developper_profil_verifie`] pour l'affichage : un
/// texte trop profond est simplement vidé. Ne pas l'utiliser pour agir sur le disque.
pub fn developper_profil(profil: &Profil, ctx: &Contexte) -> Profil {
    let mut p = profil.clone();
    p.gauche = PathBuf::from(developper(&profil.gauche.to_string_lossy(), ctx));
    p.droite = PathBuf::from(developper(&profil.droite.to_string_lossy(), ctx));
    if let Some(d) = &profil.dossier_etat {
        p.dossier_etat = Some(PathBuf::from(developper(&d.to_string_lossy(), ctx)));
    }
    let liste = |l: &[String]| l.iter().map(|t| developper(t, ctx)).collect::<Vec<_>>();
    p.inclusions = liste(&profil.inclusions);
    p.exclusions = liste(&profil.exclusions);
    p.versions.exclusions = liste(&profil.versions.exclusions);
    p.compression.nom_archive = developper(&profil.compression.nom_archive, ctx);
    let prog = |x: &Programme| Programme {
        commande: developper(&x.commande, ctx),
        arguments: liste(&x.arguments),
        ..x.clone()
    };
    p.programme_avant = profil.programme_avant.as_ref().map(prog);
    p.programme_apres = profil.programme_apres.as_ref().map(prog);
    p
}

/// Fichier de persistance du compteur : `<nom_fichier>.autoinc` dans
/// `dossier_etat` (développé, voir ci-dessous), sinon à côté du fichier de
/// profil ; `None` sinon.
///
/// `dossier_etat` est développé SANS `%AUTOINC%` (le compteur ne peut pas
/// dépendre de sa propre valeur) : lecture initiale et écriture finale visent
/// donc toujours le même fichier, que le profil soit brut ou déjà développé, et
/// ce fichier se trouve dans le même dossier que l'état de base.
pub fn chemin_autoinc(profil: &Profil) -> Option<PathBuf> {
    let dossier: PathBuf = match (&profil.dossier_etat, &profil.chemin_fichier) {
        (Some(d), _) => {
            let ctx = Contexte {
                profil_nom: profil.nom.clone(),
                variables: profil.variables.clone(),
                autoinc: None,
                maintenant: Local::now(),
                supplementaires: BTreeMap::new(),
                sans_environnement: false,
            };
            PathBuf::from(developper(&d.to_string_lossy(), &ctx))
        }
        (None, Some(f)) => f.parent().map(Path::to_path_buf).unwrap_or_default(),
        (None, None) => return None,
    };
    Some(dossier.join(format!("{}.autoinc", profil.nom_fichier())))
}

/// Valeur courante du compteur ; `None` s'il est inactif. La valeur initiale
/// (ou une valeur illisible ou hors bornes) est `min`.
pub fn autoinc_courant(profil: &Profil) -> Option<u32> {
    let a = &profil.autoinc;
    if !a.actif {
        return None;
    }
    let lue = chemin_autoinc(profil)
        .and_then(|c| fs::read_to_string(c).ok())
        .and_then(|t| t.trim().parse::<u32>().ok());
    Some(match lue {
        Some(v) if v >= a.min && v <= a.max => v,
        _ => a.min,
    })
}

/// Incrémente le compteur en fin d'exécution (retour à `min` au-delà de `max`).
/// Sans effet si le compteur est inactif, en simulation (sauf
/// `incrementer_en_simulation`) ou après un abandon (sauf `incrementer_si_abandon`).
pub fn autoinc_incrementer(profil: &Profil, simulation: bool, abandon: bool) -> Result<()> {
    let a = &profil.autoinc;
    if !a.actif
        || (simulation && !a.incrementer_en_simulation)
        || (abandon && !a.incrementer_si_abandon)
    {
        return Ok(());
    }
    let (Some(courant), Some(chemin)) = (autoinc_courant(profil), chemin_autoinc(profil)) else {
        return Ok(());
    };
    let suivant = match courant.checked_add(1) {
        Some(n) if n <= a.max => n,
        _ => a.min,
    };
    if let Some(parent) = chemin.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| Erreur::io(parent, e))?;
        }
    }
    fs::write(&chemin, suivant.to_string()).map_err(|e| Erreur::io(&chemin, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;
    use chrono::TimeZone;

    fn ctx_a(a: i32, m: u32, j: u32, h: u32, mi: u32, s: u32) -> Contexte {
        Contexte {
            profil_nom: "Mon profil".into(),
            variables: BTreeMap::new(),
            autoinc: None,
            maintenant: Local.with_ymd_and_hms(a, m, j, h, mi, s).unwrap(),
            supplementaires: BTreeMap::new(),
            sans_environnement: false,
        }
    }

    fn dev(t: &str, c: &Contexte) -> String {
        developper(t, c)
    }

    #[test]
    fn valeurs_calendaires_exactes() {
        let c = ctx_a(2026, 3, 7, 4, 5, 9);
        assert_eq!(dev("%DAY%/%MONTH%/%YEAR%/%YEAR2%", &c), "07/03/2026/26");
        assert_eq!(dev("%HOUR%:%MINUTE%:%SECOND%", &c), "04:05:09");
        // 7 mars 2026 : samedi, 66e jour, semaine ISO 10.
        assert_eq!(dev("%DAYOFWEEK% %DAYOFWEEKNAME%", &c), "6 Sat");
        assert_eq!(dev("%MONTHNAME% %DAYOFYEAR% %WEEKOF%", &c), "Mar 66 10");
        assert_eq!(dev("%DAY_P% %DAY_N%", &c), "06 08");
        assert_eq!(dev("%MONTH_P% %MONTH_N%", &c), "02 04");
        assert_eq!(dev("%YEAR_P% %YEAR_N%", &c), "2025 2027");
        assert_eq!(dev("%PROFILENAME%", &c), "Mon profil");
    }

    #[test]
    fn precedent_et_suivant_au_premier_janvier() {
        let c = ctx_a(2026, 1, 1, 0, 0, 0);
        assert_eq!(dev("%DAY_P%/%MONTH_P%/%YEAR_P%", &c), "31/12/2025");
        assert_eq!(dev("%DAY_N%/%MONTH_N%/%YEAR_N%", &c), "02/02/2027");
        assert_eq!(dev("%DAYOFWEEK% %DAYOFWEEKNAME%", &c), "4 Thu");
        assert_eq!(dev("%DAYOFYEAR% %WEEKOF%", &c), "1 1");
    }

    #[test]
    fn precedent_et_suivant_au_31_decembre() {
        let c = ctx_a(2026, 12, 31, 23, 59, 59);
        assert_eq!(dev("%DAY_P%/%MONTH_P%/%YEAR_P%", &c), "30/11/2025");
        assert_eq!(dev("%DAY_N%/%MONTH_N%/%YEAR_N%", &c), "01/01/2027");
        assert_eq!(dev("%DAYOFYEAR% %MONTHNAME%", &c), "365 Dec");
    }

    #[test]
    fn semaine_iso() {
        assert_eq!(dev("%WEEKOF%", &ctx_a(2026, 1, 1, 0, 0, 0)), "1");
        assert_eq!(dev("%WEEKOF%", &ctx_a(2027, 1, 1, 0, 0, 0)), "53");
        assert_eq!(dev("%WEEKOF%", &ctx_a(2024, 12, 30, 0, 0, 0)), "1");
    }

    #[test]
    fn bissextile_et_fin_de_mois() {
        let c = ctx_a(2024, 3, 1, 0, 0, 0);
        assert_eq!(dev("%DAY_P%/%MONTH%", &c), "29/03");
        assert_eq!(dev("%DAYOFYEAR%", &ctx_a(2024, 12, 31, 0, 0, 0)), "366");
    }

    #[test]
    fn inconnue_et_double_pour_cent_laisses() {
        let c = ctx_a(2026, 3, 7, 0, 0, 0);
        assert_eq!(dev("a%INCONNUE_XYZ%b", &c), "a%INCONNUE_XYZ%b");
        assert_eq!(dev("100%% sur %DAY%", &c), "100%% sur 07");
        assert_eq!(dev("50% de %DAY%", &c), "50% de 07");
        assert_eq!(dev("fin %", &c), "fin %");
        assert_eq!(dev("%AUTOINC%", &c), "%AUTOINC%");
    }

    #[test]
    fn nom_insensible_a_la_casse() {
        let mut c = ctx_a(2026, 3, 7, 0, 0, 0);
        c.variables.insert("MaVar".into(), "x".into());
        assert_eq!(dev("%day% %mavar% %MAVAR%", &c), "07 x x");
    }

    #[test]
    fn variables_du_profil_imbriquees() {
        let mut c = ctx_a(2026, 3, 7, 0, 0, 0);
        c.variables.insert("RACINE".into(), "/sauv/%YEAR%".into());
        c.variables
            .insert("CIBLE".into(), "%RACINE%/%MONTH%".into());
        assert_eq!(dev("%CIBLE%/x", &c), "/sauv/2026/03/x");
        // Boucle : s'arrête à la profondeur maximale, sans panique ; la
        // référence restante est supprimée (jamais laissée développable).
        c.variables.insert("A".into(), "%A%".into());
        assert_eq!(dev("%A%", &c), "");
        assert!(developper_verifie("%A%", &c).is_err());
    }

    #[test]
    fn ordre_environnement_profil_supplementaires_internes() {
        let mut c = ctx_a(2026, 3, 7, 0, 0, 0);
        std::env::set_var("SYNCRUST_TEST_VAR_ENV", "env");
        c.variables
            .insert("SYNCRUST_TEST_VAR_ENV".into(), "profil".into());
        assert_eq!(dev("%syncrust_test_var_env%", &c), "env");
        // Le profil l'emporte sur les supplémentaires, qui l'emportent sur les internes.
        c.variables.insert("RUNRESULT".into(), "profil".into());
        c.supplementaires.insert("RUNRESULT".into(), "sup".into());
        assert_eq!(dev("%RUNRESULT%", &c), "profil");
        c.variables.clear();
        assert_eq!(dev("%RUNRESULT%", &c), "sup");
        c.supplementaires.insert("DAY".into(), "sup".into());
        assert_eq!(dev("%DAY%", &c), "sup");
        let c2 = c.clone().avec_supplementaire("PROFILEFAILED", "1");
        assert_eq!(dev("%PROFILEFAILED%", &c2), "1");
    }

    #[test]
    fn autoinc_dans_le_contexte() {
        let mut c = ctx_a(2026, 3, 7, 0, 0, 0);
        c.autoinc = Some(42);
        assert_eq!(dev("sauv_%AUTOINC%", &c), "sauv_42");
    }

    #[test]
    fn chemin_de_l_executable() {
        let c = ctx_a(2026, 3, 7, 0, 0, 0);
        let p = dev("%THISPATH%", &c);
        assert!(p.ends_with(std::path::MAIN_SEPARATOR));
        assert!(!dev("%THISDRIVE%", &c).contains('%'));
    }

    #[test]
    fn developper_profil_complet() {
        let mut p = Profil::nouveau("p", "/g/%MAVAR%", "/d/%YEAR%", Mode::Sauvegarde);
        p.variables.insert("MAVAR".into(), "base".into());
        p.inclusions = vec!["*%MAVAR%*".into()];
        p.exclusions = vec!["%MAVAR%.tmp".into()];
        p.versions.exclusions = vec!["%MAVAR%.bak".into()];
        p.programme_avant = Some(Programme {
            commande: "%MAVAR%.sh".into(),
            arguments: vec!["--an=%YEAR%".into()],
            ..Programme::default()
        });
        let c = Contexte {
            variables: p.variables.clone(),
            ..ctx_a(2026, 3, 7, 0, 0, 0)
        };
        let d = developper_profil(&p, &c);
        assert_eq!(d.gauche, PathBuf::from("/g/base"));
        assert_eq!(d.droite, PathBuf::from("/d/2026"));
        assert_eq!(d.inclusions, vec!["*base*"]);
        assert_eq!(d.exclusions, vec!["base.tmp"]);
        assert_eq!(d.versions.exclusions, vec!["base.bak"]);
        let av = d.programme_avant.unwrap();
        assert_eq!(av.commande, "base.sh");
        assert_eq!(av.arguments, vec!["--an=2026"]);
        // Le profil d'origine est inchangé.
        assert_eq!(p.gauche, PathBuf::from("/g/%MAVAR%"));
    }

    fn profil_autoinc(dir: &Path, min: u32, max: u32) -> Profil {
        let mut p = Profil::nouveau("cpt", "g", "d", Mode::Sauvegarde);
        p.dossier_etat = Some(dir.to_path_buf());
        p.autoinc.actif = true;
        p.autoinc.min = min;
        p.autoinc.max = max;
        p
    }

    #[test]
    fn autoinc_rotation_min_max_min() {
        let d = tempfile::tempdir().unwrap();
        let p = profil_autoinc(d.path(), 3, 5);
        assert_eq!(autoinc_courant(&p), Some(3));
        let mut vus = Vec::new();
        for _ in 0..5 {
            autoinc_incrementer(&p, false, false).unwrap();
            vus.push(autoinc_courant(&p).unwrap());
        }
        assert_eq!(vus, vec![4, 5, 3, 4, 5]);
        assert_eq!(
            fs::read_to_string(d.path().join("cpt.autoinc")).unwrap(),
            "5"
        );
    }

    #[test]
    fn autoinc_inactif_et_hors_bornes() {
        let d = tempfile::tempdir().unwrap();
        let mut p = profil_autoinc(d.path(), 10, 20);
        fs::write(d.path().join("cpt.autoinc"), "99").unwrap();
        assert_eq!(autoinc_courant(&p), Some(10));
        fs::write(d.path().join("cpt.autoinc"), "n'importe quoi").unwrap();
        assert_eq!(autoinc_courant(&p), Some(10));
        fs::write(d.path().join("cpt.autoinc"), " 15\n").unwrap();
        assert_eq!(autoinc_courant(&p), Some(15));
        p.autoinc.actif = false;
        assert_eq!(autoinc_courant(&p), None);
        autoinc_incrementer(&p, false, false).unwrap();
        assert_eq!(
            fs::read_to_string(d.path().join("cpt.autoinc")).unwrap(),
            " 15\n"
        );
    }

    #[test]
    fn autoinc_simulation_et_abandon() {
        let d = tempfile::tempdir().unwrap();
        let mut p = profil_autoinc(d.path(), 1, 100);
        autoinc_incrementer(&p, true, false).unwrap();
        assert!(!d.path().join("cpt.autoinc").exists());
        autoinc_incrementer(&p, false, true).unwrap();
        assert!(!d.path().join("cpt.autoinc").exists());
        p.autoinc.incrementer_en_simulation = true;
        autoinc_incrementer(&p, true, false).unwrap();
        assert_eq!(autoinc_courant(&p), Some(2));
        p.autoinc.incrementer_si_abandon = true;
        autoinc_incrementer(&p, false, true).unwrap();
        assert_eq!(autoinc_courant(&p), Some(3));
    }

    #[test]
    fn autoinc_a_cote_du_profil_ou_sans_persistance() {
        let d = tempfile::tempdir().unwrap();
        let mut p = Profil::nouveau("cpt", "g", "d", Mode::Sauvegarde);
        p.autoinc.actif = true;
        assert_eq!(autoinc_courant(&p), Some(1));
        autoinc_incrementer(&p, false, false).unwrap();
        assert_eq!(autoinc_courant(&p), Some(1));
        p.chemin_fichier = Some(d.path().join("cpt.toml"));
        autoinc_incrementer(&p, false, false).unwrap();
        assert_eq!(autoinc_courant(&p), Some(2));
        assert!(d.path().join("cpt.autoinc").exists());
    }

    #[test]
    fn variable_qui_se_contient_vingt_fois_ne_bloque_pas() {
        let mut c = ctx_a(2026, 3, 7, 4, 5, 9);
        c.variables.insert("V".into(), "x%V%".repeat(20));
        let debut = std::time::Instant::now();
        let r = dev("a-%V%-b", &c);
        assert!(debut.elapsed().as_secs() < 5, "développement trop long");
        // Borné, et le texte non développé reste tel quel.
        assert!(
            r.len() <= 4 * TAILLE_MAX_DEVELOPPEE,
            "{} caractères",
            r.len()
        );
        assert!(r.starts_with("a-x"), "{}", &r[..20.min(r.len())]);
        assert!(r.ends_with("-b"));
    }

    #[test]
    fn un_texte_ordinaire_est_developpe_normalement_apres_la_borne() {
        let mut c = ctx_a(2026, 3, 7, 4, 5, 9);
        c.variables.insert("A".into(), "1".repeat(100));
        assert_eq!(dev("%A%/%A%", &c), format!("{0}/{0}", "1".repeat(100)));
    }

    #[test]
    fn sans_environnement_ne_developpe_ni_environnement_ni_chemins_de_l_exe() {
        std::env::set_var("SYNCRUST_TEST_SECRET_I3", "valeur-secrete");
        let c = ctx_a(2026, 3, 7, 4, 5, 9);
        assert_eq!(dev("%SYNCRUST_TEST_SECRET_I3%", &c), "valeur-secrete");
        let c = c.sans_environnement();
        assert_eq!(
            dev("%SYNCRUST_TEST_SECRET_I3%", &c),
            "%SYNCRUST_TEST_SECRET_I3%"
        );
        assert_eq!(dev("%THISPATH%|%THISDRIVE%", &c), "%THISPATH%|%THISDRIVE%");
        // Le reste fonctionne.
        assert_eq!(dev("%YEAR%-%PROFILENAME%", &c), "2026-Mon profil");
    }

    #[test]
    fn limite_de_profondeur_ne_laisse_aucune_reference_developpable() {
        let mut c = ctx_a(2026, 1, 1, 0, 0, 0);
        c.variables.insert("X".into(), "../dehors".into());
        for i in 0..10 {
            c.variables.insert(format!("V{i}"), format!("%V{}%", i + 1));
        }
        c.variables.insert("V10".into(), "%X%".into());
        let t = developper("racine/%V0%", &c);
        assert!(!t.contains('%') && !t.contains("dehors"), "{t}");
        let e = developper_verifie("racine/%V0%", &c)
            .unwrap_err()
            .to_string();
        assert!(e.contains("trop profond ou trop long"), "{e}");
        // Sous la limite : accepté.
        assert_eq!(developper_verifie("%V9%", &c).unwrap(), "../dehors");
    }

    #[test]
    fn budget_epuise_signale_et_supprime_le_reste() {
        let mut c = ctx_a(2026, 1, 1, 0, 0, 0);
        c.variables.insert("A".into(), "%A%%A%".into());
        let e = developper_verifie("x%A%y%PROFILENAME%", &c);
        assert!(e.is_err());
        let t = developper("x%A%y%PROFILENAME%", &c);
        assert!(!t.contains('%'), "{t}");
    }
}
