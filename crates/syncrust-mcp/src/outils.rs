//! Outils exposés par le serveur MCP.

use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use syncrust_core::reseau::racine_unc;
use syncrust_core::{
    calculer_plan, code_retour, developper, developper_verifie, lancer_avec_options, scanner_avec,
    Action, Attributs, Contexte, Etat, Filtre, Liens, Mode, ModeVss, NatureLien, OptionsLancement,
    OptionsScan, Profil, TraitementLien, TypeFiltre,
};

use crate::{
    outils_distant, outils_exclusion, outils_journal, outils_notifications, outils_ntfs,
    outils_planificateur, outils_secrets, outils_serveurs_test, outils_veille, outils_verrous,
    outils_zip,
};
use std::sync::{Arc, Mutex};
use syncrust_core::{analyser_url, PrefixeDistant};

/// Réglages du serveur (options de la ligne de commande).
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// `--autoriser-programmes` : accepte les profils qui définissent
    /// `programme_avant` ou `programme_apres` (exécution de commandes sur la
    /// machine). Refusé par défaut.
    pub autoriser_programmes: bool,
    /// `--autoriser-vss` : accepte les profils qui demandent des instantanés VSS
    /// (`verrous.vss` autre que `non`). Refusé par défaut ; exige en plus un
    /// serveur lancé en administrateur.
    pub autoriser_vss: bool,
    /// `--racine-reseau \\hote\partage` (répétable) : préfixes UNC autorisés
    /// pour `gauche`, `droite` et les sections `reseau`. Vide par défaut :
    /// tout chemin réseau est refusé.
    pub racines_reseau: Vec<String>,
    /// `--serveurs-test` : outils des serveurs de test activés (lot E).
    pub serveurs_test: bool,
    /// `--hote-distant <préfixe d'URL>` (répétable) : emplacements distants
    /// autorisés. Vide par défaut : toute URL distante est refusée.
    pub hotes_distants: Vec<PrefixeDistant>,
    /// `--autoriser-planificateur` (v0.5, coupée par défaut) : outils du
    /// Planificateur de tâches qui touchent Windows, limités au dossier
    /// `\SyncRust\Tests` (lot C). Sans elle, ils répondent « Planificateur
    /// non autorisé (option --autoriser-planificateur) ».
    pub autoriser_planificateur: bool,
    /// `--recepteurs-test` (mode `--executer` seulement) : ports, sur
    /// 127.0.0.1, des récepteurs de test du serveur qui a enregistré la tâche.
    /// Seules destinations réseau des notifications de cette exécution.
    pub recepteurs_test: Option<outils_serveurs_test::RecepteursActifs>,
    /// URL exactes des serveurs de test démarrés (rempli par le lot E) :
    /// seules URL locales autorisées, jamais un autre port de 127.0.0.1.
    pub serveurs_actifs: Arc<Mutex<Vec<PrefixeDistant>>>,
}

impl Config {
    /// Préfixes d'URL distantes autorisés : `--hote-distant` et serveurs de
    /// test démarrés.
    pub fn hotes_autorises(&self) -> Vec<PrefixeDistant> {
        let mut v = self.hotes_distants.clone();
        v.extend(
            self.serveurs_actifs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned(),
        );
        v
    }
}

/// Message de refus d'une URL distante non autorisée (l'URL n'est pas citée :
/// elle peut venir d'une variable).
const REFUS_URL: &str = "est une URL distante non autorisée (option --hote-distant, ou \
     serveurs de test démarrés avec --serveurs-test)";

/// Contrôle d'un champ `gauche`/`droite` (variables développées) qui serait
/// une URL : `Ok(None)` si ce n'est pas une URL, `Ok(Some(texte))` si l'URL est
/// autorisée, `Err` sinon (protocole inconnu, identifiants, non autorisée).
fn controler_url(champ: &str, valeur: &str, cfg: &Config) -> Result<Option<PathBuf>, String> {
    match analyser_url(valeur) {
        Ok(None) => Ok(None),
        Err(e) => Err(format!("« {champ} » du profil : {e}")),
        Ok(Some(cible)) => {
            if syncrust_core::distant::cible_autorisee(&cible, &cfg.hotes_autorises()) {
                Ok(Some(PathBuf::from(valeur)))
            } else {
                Err(format!("« {champ} » du profil {REFUS_URL}"))
            }
        }
    }
}

/// Message de refus d'un profil qui demande des instantanés VSS.
const REFUS_VSS: &str = "Profil refusé : verrous.vss demande des instantanés VSS. Relancez le \
     serveur avec l'option --autoriser-vss (et en administrateur) pour l'accepter.";

/// Message de refus d'un profil qui lance des programmes.
const REFUS_PROGRAMMES: &str = "Profil refusé : il définit programme_avant ou programme_apres, \
     ce qui exécuterait des commandes sur la machine. Relancez le serveur avec l'option \
     --autoriser-programmes pour l'accepter (à n'activer qu'en connaissance de cause).";

/// Résout `p` (relatif à la racine ou absolu) et refuse tout ce qui sort de la racine.
pub fn resoudre(racine: &Path, p: &str) -> Result<PathBuf, String> {
    let brut = Path::new(p);
    let base = if brut.is_absolute() {
        brut.to_path_buf()
    } else {
        racine.join(brut)
    };
    let mut norm = PathBuf::new();
    for c in base.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            autre => norm.push(autre.as_os_str()),
        }
    }
    // Résout les liens sur le plus long préfixe existant.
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
    let mut final_ = existant.canonicalize().map_err(|e| e.to_string())?;
    for n in reste.iter().rev() {
        final_.push(n);
    }
    if final_.starts_with(racine) {
        Ok(final_)
    } else {
        Err(format!("Chemin hors du dossier racine de test : {p}"))
    }
}

/// Chemin `p` relatif à la racine, avec `/` (comme `syncrust_lister`) : un
/// rapport ne contient jamais le chemin absolu de la racine (il révélerait le
/// nom de l'utilisateur). La racine elle-même s'écrit `.` ; un chemin hors de
/// la racine (cas exclu par `resoudre`) ne renvoie que son dernier composant.
pub fn relatif(racine: &Path, p: &Path) -> String {
    match p.strip_prefix(racine) {
        Ok(r) if r.as_os_str().is_empty() => ".".to_string(),
        Ok(r) => r
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => p
            .file_name()
            .map_or_else(|| ".".to_string(), |n| n.to_string_lossy().into_owned()),
    }
}

pub fn texte<'a>(a: &'a Value, cle: &str) -> Result<&'a str, String> {
    a.get(cle)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("paramètre « {cle} » manquant"))
}

/// Comme [`resoudre`], mais le DERNIER composant n'est pas suivi : le parent est
/// résolu (liens compris) et confiné, le dernier nom est ajouté tel quel. Un
/// lien se désigne donc lui-même, jamais sa cible. Refuse la racine.
pub fn resoudre_sans_suivre(racine: &Path, p: &str) -> Result<PathBuf, String> {
    let brut = Path::new(p);
    let base = if brut.is_absolute() {
        brut.to_path_buf()
    } else {
        racine.join(brut)
    };
    let mut norm = PathBuf::new();
    for c in base.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            autre => norm.push(autre.as_os_str()),
        }
    }
    let nom = norm
        .file_name()
        .ok_or_else(|| format!("Chemin invalide : {p}"))?
        .to_os_string();
    let parent = norm
        .parent()
        .ok_or_else(|| format!("Chemin invalide : {p}"))?;
    // Le message cite le chemin tel que fourni, jamais le parent résolu (qui
    // serait un chemin absolu hors de la racine).
    let parent = resoudre(racine, &s(parent))
        .map_err(|_| format!("Chemin hors du dossier racine de test : {p}"))?;
    let final_ = parent.join(nom);
    if final_ == racine {
        return Err("Refus de supprimer la racine de test".into());
    }
    Ok(final_)
}

/// Taille maximale d'un fichier écrit par `syncrust_ecrire_fichier` avec `repeter`.
const TAILLE_REPETEE_MAX: u64 = 64 * 1024 * 1024;

/// Valeur de `repeter` (1 par défaut) ; refuse un total de plus de 64 Mio.
fn repetitions(a: &Value, contenu: &str) -> Result<u64, String> {
    let n = match a.get("repeter") {
        None | Some(Value::Null) => return Ok(1),
        Some(v) => v
            .as_u64()
            .filter(|n| *n >= 1)
            .ok_or("« repeter » doit être un entier supérieur ou égal à 1")?,
    };
    match (contenu.len() as u64).checked_mul(n) {
        Some(t) if t <= TAILLE_REPETEE_MAX => Ok(n),
        _ => Err("« repeter » : taille totale limitée à 64 Mio".into()),
    }
}

/// Écrit `contenu` répété `n` fois, par blocs d'environ 1 Mio (jamais la
/// chaîne entière en mémoire).
fn ecrire_repete(chemin: &Path, contenu: &str, n: u64) -> std::io::Result<()> {
    use std::io::Write;
    if n == 1 || contenu.is_empty() {
        return std::fs::write(chemin, contenu);
    }
    let par_bloc = (1024 * 1024 / contenu.len().max(1)).max(1) as u64;
    let bloc = contenu.repeat(par_bloc.min(n) as usize);
    let mut f = std::io::BufWriter::new(std::fs::File::create(chemin)?);
    let mut reste = n;
    while reste > 0 {
        let k = reste.min(par_bloc);
        if k == par_bloc.min(n) {
            f.write_all(bloc.as_bytes())?;
        } else {
            f.write_all(contenu.repeat(k as usize).as_bytes())?;
        }
        reste -= k;
    }
    f.flush()
}

fn mode_depuis(s: &str) -> Result<Mode, String> {
    match s {
        "sauvegarde" => Ok(Mode::Sauvegarde),
        "miroir" => Ok(Mode::Miroir),
        "synchro" => Ok(Mode::Synchro),
        _ => Err("mode attendu : sauvegarde, miroir ou synchro".into()),
    }
}

fn s(r: &Path) -> String {
    r.to_string_lossy().into_owned()
}

pub fn liste() -> Value {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    let mut outils = json!([
        o("syncrust_version", "Version du moteur ; `racine` vaut toujours « . » (tous les chemins des réponses sont relatifs à la racine de test).", json!({}), json!([])),
        o("syncrust_ecrire_fichier",
          "Crée ou remplace un fichier de test (avec dossiers parents), date de modification optionnelle (secondes Unix). \
           `repeter` : le contenu est écrit N fois de suite (gros fichiers sans envoyer la chaîne entière ; taille totale bornée à 64 Mio).",
          json!({"chemin":{"type":"string"},"contenu":{"type":"string"},"mtime":{"type":"integer"},
                 "repeter":{"type":"integer","minimum":1,"description":"Nombre de répétitions du contenu (défaut 1) ; contenu × repeter ≤ 64 Mio."}}),
          json!(["chemin","contenu"])),
        o("syncrust_supprimer", "Supprime un fichier ou dossier (récursif) dans la racine de test. Un lien (symbolique ou jonction) est supprimé seul : sa cible n'est jamais touchée.",
          json!({"chemin":{"type":"string"}}), json!(["chemin"])),
        o("syncrust_lister", "Liste récursivement un dossier (chemin, type, taille, mtime, lien {nature, cible} ou null, attributs). Les liens sont listés sans être suivis. `avec_temporaires` : ajoute les fichiers de travail du moteur (*.syncrust.tmp, *.ancien.syncrust.tmp), marqués temporaire = true. `avec_reserves` : diagnostic, ajoute en plus les noms réservés que le scan masque, dont le dossier de versions `$SRV$` (marqué reserve = true ; son contenu se lit en listant `<dossier>/$SRV$`) ; implique `avec_temporaires`.",
          json!({"dossier":{"type":"string"},"avec_temporaires":{"type":"boolean"},"avec_reserves":{"type":"boolean"}}), json!(["dossier"])),
        o("syncrust_creer_profil", "Crée un profil TOML.",
          json!({"profil":{"type":"string"},"gauche":{"type":"string"},"droite":{"type":"string"},
                 "mode":{"type":"string","enum":["sauvegarde","miroir","synchro"]},
                 "exclusions":{"type":"array","items":{"type":"string"}},
                 "garde_suppression_pct":{"type":"integer"},
                 "tolerance_s":{"type":"integer"},"tolerance_heure":{"type":"boolean"},
                 "planification":{"type":"object","description":"Section [planification] (ex. {\"type\":\"hebdomadaire\",\"debut\":\"2027-01-04T21:30\",\"jours\":[\"lun\",\"jeu\"]})."},
                 "declencheurs":{"type":"array","items":{"type":"object"},"description":"Tables [[declencheurs]] de la veille (ex. [{\"type\":\"raccourci\",\"touches\":\"Ctrl+Alt+F11\"}])."},
                 "notifications":{"type":"object","description":"Section [notifications] : quand, pas_manuel, toast, webhook (tableau), email."},
                 "journal":{"type":"object","description":"Section [journal] : html, texte, garder_nombre, garder_jours, dossier."},
                 "options":{"type":"object","description":"Autres champs du profil TOML (ex. {\"decisions\":{\"deux_cotes\":\"plus_grand\"},\"versions\":{\"droite\":true}}), fusionnés récursivement. Emplacements distants : `gauche`/`droite` peuvent être une URL ftp://, ftpes://, ftps:// ou sftp://hote[:port]/chemin (sans identifiant, hôte autorisé par --hote-distant ou serveur de test démarré) ; leurs réglages vont dans `distant.gauche` / `distant.droite` (ex. {\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_hote\":\"SHA256:…\",\"cle_privee\":\"serveurs_test/cles/client_ed25519\",\"phrase_cle\":\"test-sftp-phrase\",\"empreinte_certificat\":\"<sha256 hex>\",\"mode_ftp\":\"actif\",\"essais\":0,\"pause_s\":1}}}) ; `identifiant` et `phrase_cle` sont des NOMS d'entrées du coffre, jamais des secrets."}}),
          json!(["profil","gauche","droite","mode"])),
        o("syncrust_plan", "Calcule le plan d'actions sans rien modifier.",
          json!({"profil":{"type":"string"}}), json!(["profil"])),
        o("syncrust_executer", "Exécute un profil (simulation par défaut). Renvoie rapport, code de retour et journal. `duree_max_s` : durée maximale en secondes (arrêt entre deux actions, code 3 « durée maximale dépassée »). `declencheur` : origine simulée (manuel, planificateur, periodique, fichiers=gauche, peripherique=E, raccourci=Ctrl+Alt+S, programme=demarrage:nom.exe, ouverture_session, mcp ; défaut mcp).",
          json!({"profil":{"type":"string"},"simulation":{"type":"boolean"},"verbeux":{"type":"boolean"},
                 "duree_max_s":{"type":"integer","minimum":1,"maximum":86400},
                 "declencheur":{"type":"string"}}),
          json!(["profil"])),
        o("syncrust_tester_filtre",
          "Teste un filtre (inclusions, exclusions) sur une liste de chemins relatifs, sans toucher au disque. Renvoie {chemin, retenu} pour chacun.",
          json!({"type_filtre":{"type":"string","enum":["dos","regex"]},
                 "inclusions":{"type":"array","items":{"type":"string"}},
                 "exclusions":{"type":"array","items":{"type":"string"}},
                 "chemins":{"type":"array","items":{"type":"object","properties":{"chemin":{"type":"string","description":"Chemin relatif avec / (ex. Sous/f.txt)"},"dossier":{"type":"boolean"}},"required":["chemin"]}}}),
          json!(["chemins"])),
        o("syncrust_developper",
          "Développe les variables %NOM% d'un texte (variables du profil si `profil` est fourni, puis internes : date, heure, AUTOINC...). Les variables d'environnement du serveur, THISPATH et THISDRIVE ne sont pas développées.",
          json!({"texte":{"type":"string"},"profil":{"type":"string"}}), json!(["texte"])),
        o("syncrust_etat", "Affiche l'état de base (synchro) d'un profil.",
          json!({"profil":{"type":"string"}}), json!(["profil"])),
        o("syncrust_lire_journal", "Lit un journal : un `.jsonl` est rendu en texte (format v0.4) par défaut ; `format` = texte, json (tableau d'événements), html ou resume. Tout autre fichier (dont un `.log`) est rendu brut ; un dossier liste ses `.jsonl` et `.log`.",
          json!({"chemin":{"type":"string"},"format":{"type":"string","enum":["texte","json","html","resume"]}}), json!(["chemin"]))
    ]);
    if let Some(liste) = outils.as_array_mut() {
        for ajout in [
            outils_ntfs::liste(),
            outils_verrous::liste(),
            outils_secrets::liste(),
            outils_zip::liste(),
            outils_serveurs_test::liste(),
            outils_distant::liste(),
            outils_journal::liste(),
            outils_exclusion::liste(),
            outils_planificateur::liste(),
            outils_veille::liste(),
            outils_notifications::liste(),
        ] {
            liste.extend(ajout);
        }
    }
    outils
}

fn entrees(
    dossier: &Path,
    avec_temporaires: bool,
    avec_reserves: bool,
) -> Result<Vec<Value>, String> {
    // Aucun filtre ni règle d'attributs : tout ce qui est présent est listé. Les
    // liens sont listés comme éléments non parcourus (jamais suivis).
    let regles = Attributs {
        ignorer_temporaires: false,
        ..Attributs::default()
    };
    let liens = Liens {
        fichiers: TraitementLien::CopierLien,
        dossiers: TraitementLien::CopierLien,
        ..Liens::default()
    };
    let filtre = Filtre::aucun();
    let m = scanner_avec(
        dossier,
        &OptionsScan {
            filtre: &filtre,
            attributs: &regles,
            liens: &liens,
            securite: None,
            versionne: false,
            confinement: None,
            cote_destination: false,
        },
    )
    .map_err(|e| e.to_string())?;
    let reserves = m.reserves;
    let m = m.entrees;
    let mut sortie: Vec<Value> = m
        .values()
        .map(|e| {
            let lien = e.lien.as_ref().map(|l| {
                let nature = match l.nature {
                    NatureLien::SymboliqueFichier => "symbolique_fichier",
                    NatureLien::SymboliqueDossier => "symbolique_dossier",
                    NatureLien::Jonction => "jonction",
                };
                json!({"nature":nature,"cible":l.cible})
            });
            json!({"chemin":e.chemin_relatif,"dossier":e.est_dossier,"taille":e.taille,"mtime":e.mtime,
                   "lien":lien,"attributs":e.attributs,
                   "attributs_noms":crate::outils_ntfs::noms_attributs(e.attributs | u32::from(e.lecture_seule))})
        })
        .collect();
    // Noms réservés écartés du scan : fichiers de travail du moteur
    // (`*.syncrust.tmp`, `*.ancien.syncrust.tmp`), listés sur demande
    // (`avec_temporaires`), et dossier de versions `$SRV$`, listé seulement pour
    // le diagnostic (`avec_reserves`).
    if avec_temporaires || avec_reserves {
        for r in reserves {
            let dossier_versions = r
                .rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case("$SRV$"));
            if dossier_versions && !avec_reserves {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(dossier.join(&r)) else {
                continue;
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let marque = if dossier_versions {
                "reserve"
            } else {
                "temporaire"
            };
            sortie.push(
                json!({"chemin":r,"dossier":meta.is_dir(),"taille":meta.len(),"mtime":mtime,
                               "lien":null,"attributs":0,"attributs_noms":[],marque:true}),
            );
        }
        sortie.sort_by(|a, b| a["chemin"].as_str().cmp(&b["chemin"].as_str()));
    }
    Ok(sortie)
}

/// Message de refus d'un profil qui dépend de l'environnement du serveur.
const REFUS_ENVIRONNEMENT: &str = "variables d'environnement interdites dans un profil MCP";

/// Résout un dossier d'un profil (variables déjà développées) et refuse tout
/// ce qui sort de la racine ou contient encore un `%` (le chemin est ensuite
/// figé : le moteur ne doit rien pouvoir développer de plus). Le message ne
/// reprend pas la valeur développée, qui pourrait révéler une variable
/// d'environnement du serveur.
fn resoudre_champ(racine: &Path, champ: &str, valeur_developpee: &Path) -> Result<PathBuf, String> {
    let r = resoudre(racine, &s(valeur_developpee))
        .map_err(|_| format!("« {champ} » du profil sort du dossier racine de test"))?;
    if s(&r).contains('%') {
        return Err(format!(
            "« {champ} » du profil contient une variable non développée (%)"
        ));
    }
    Ok(r)
}

/// Développe `texte` (développement vérifié : profondeur et taille bornées) et
/// refuse un texte qui se développe différemment avec et sans l'environnement
/// de la machine (variables d'environnement, THISPATH, THISDRIVE).
fn developper_sans_fuite(texte: &str, avec: &Contexte, sans: &Contexte) -> Result<String, String> {
    // Sans environnement d'abord : son erreur ne dépend pas de l'environnement.
    // Toute erreur avec environnement devient un refus générique, sinon le seuil
    // « trop long » révélerait la longueur d'une variable du serveur.
    let b = developper_verifie(texte, sans).map_err(|e| e.to_string())?;
    let a = developper_verifie(texte, avec).map_err(|_| REFUS_ENVIRONNEMENT.to_string())?;
    if a != b {
        return Err(REFUS_ENVIRONNEMENT.to_string());
    }
    Ok(a)
}

/// Confine un profil à la racine : refuse les programmes (sans
/// `--autoriser-programmes`), refuse toute dépendance à l'environnement du
/// serveur (chemins, programmes, inclusions, exclusions et exclusions de
/// versions), et remplace `gauche`, `droite` et `dossier_etat` par leur chemin
/// développé, absolu et résolu, qui doit rester dans la racine. Ces chemins sont
/// FIGÉS (aucun `%` restant) : le moteur ne peut plus les développer autrement.
/// Les filtres sont figés eux aussi (valeurs développées, sans environnement).
/// Les dossiers de versions (sous gauche et droite) et le dossier des journaux
/// (à côté du profil) en dépendent : ils restent donc dans la racine.
fn confiner(racine: &Path, p: &mut Profil, cfg: &Config) -> Result<(), String> {
    if !cfg.autoriser_programmes && (p.programme_avant.is_some() || p.programme_apres.is_some()) {
        return Err(REFUS_PROGRAMMES.to_string());
    }
    if !cfg.autoriser_vss && p.verrous.vss != ModeVss::Non {
        return Err(REFUS_VSS.to_string());
    }
    // `%PROFILENAME%` vaut le nom : un `%` dans le nom reconstruirait des références.
    if p.nom.contains('%') {
        return Err("le nom du profil ne doit pas contenir « % »".to_string());
    }
    // Le dossier d'état est confiné AVANT toute lecture du compteur : un
    // `dossier_etat` hostile ne doit pas être lu avant d'être vérifié.
    let mut sans_compteur = p.clone();
    sans_compteur.autoinc.actif = false;
    let ctx0 = Contexte::depuis_profil(&sans_compteur);
    let ctx0_sans = ctx0.clone().sans_environnement();
    if let Some(d) = &p.dossier_etat {
        let developpe = developper_sans_fuite(&s(d), &ctx0, &ctx0_sans)?;
        p.dossier_etat = Some(resoudre_champ(
            racine,
            "dossier_etat",
            Path::new(&developpe),
        )?);
    }
    // Même instant pour les deux contextes : seule l'environnement diffère.
    let ctx = Contexte::depuis_profil(p);
    let ctx_sans = ctx.clone().sans_environnement();
    let gauche = developper_sans_fuite(&s(&p.gauche), &ctx, &ctx_sans)?;
    let droite = developper_sans_fuite(&s(&p.droite), &ctx, &ctx_sans)?;
    for prog in [&p.programme_avant, &p.programme_apres]
        .into_iter()
        .flatten()
    {
        developper_sans_fuite(&prog.commande, &ctx, &ctx_sans)?;
        for arg in &prog.arguments {
            developper_sans_fuite(arg, &ctx, &ctx_sans)?;
        }
    }
    // Filtres : développés ici (même vérification) puis figés, comme les chemins.
    // Le moteur les développerait sinon avec l'environnement complet, et un
    // motif invalide en citerait la valeur.
    let figer = |liste: &[String]| -> Result<Vec<String>, String> {
        liste
            .iter()
            .map(|t| {
                let v = developper_sans_fuite(t, &ctx, &ctx_sans)?;
                // Figé : aucun `%` restant, sinon le moteur le redévelopperait
                // avec l'environnement complet (ex. `%P%NOM%P%` avec P = "%").
                if v.contains('%') {
                    return Err(
                        "un filtre du profil contient une variable non développée (%)".to_string(),
                    );
                }
                Ok(v)
            })
            .collect()
    };
    let inclusions = figer(&p.inclusions)?;
    let exclusions = figer(&p.exclusions)?;
    let exclusions_versions = figer(&p.versions.exclusions)?;
    // `compression.nom_archive` : développé puis figé comme les filtres, et
    // réduit à un nom de fichier simple (jamais un chemin, jamais « .. »).
    let nom_archive = developper_sans_fuite(&p.compression.nom_archive, &ctx, &ctx_sans)?;
    if nom_archive.contains('%') {
        return Err("compression.nom_archive contient une variable non développée (%)".to_string());
    }
    if nom_archive == "." || nom_archive == ".." || nom_archive.contains(['\\', '/', ':']) {
        return Err("compression.nom_archive doit être un nom de fichier simple".to_string());
    }
    p.compression.nom_archive = nom_archive;
    p.gauche = resoudre_champ_ou_reseau(racine, "gauche", &gauche, cfg)?;
    p.droite = resoudre_champ_ou_reseau(racine, "droite", &droite, cfg)?;
    // Un côté local sous `serveurs_test/` recouvrirait la racine d'un serveur
    // de test, ce que le contrôle « dossiers distincts » ne voit pas à travers
    // le réseau.
    if cfg.serveurs_test {
        let interdit = racine.join("serveurs_test");
        for (champ, chemin) in [("gauche", &p.gauche), ("droite", &p.droite)] {
            if chemin.starts_with(&interdit) {
                return Err(format!(
                    "« {champ} » du profil est sous serveurs_test/ (racines des serveurs de test)"
                ));
            }
        }
    }
    // Clés privées SFTP : développées sans fuite, figées et confinées à la racine.
    for (champ, section) in [
        ("distant.gauche.cle_privee", &mut p.distant.gauche),
        ("distant.droite.cle_privee", &mut p.distant.droite),
    ] {
        if let Some(c) = section.as_mut().and_then(|x| x.cle_privee.as_mut()) {
            let developpe = developper_sans_fuite(&s(c), &ctx, &ctx_sans)?;
            *c = resoudre_champ(racine, champ, Path::new(&developpe))?;
        }
    }
    // Sections `reseau` : seulement sur un côté dont le chemin est un partage autorisé.
    for (champ, section, chemin) in [
        ("gauche", &p.reseau.gauche, &p.gauche),
        ("droite", &p.reseau.droite, &p.droite),
    ] {
        if section.is_some() && racine_unc(&s(chemin)).is_none() {
            return Err(format!(
                "reseau.{champ} refusé : « {champ} » n'est pas un partage réseau autorisé \
                 (option --racine-reseau)"
            ));
        }
    }
    p.inclusions = inclusions;
    p.exclusions = exclusions;
    p.versions.exclusions = exclusions_versions;
    Ok(())
}

/// Normalise un chemin UNC pour la comparaison : séparateurs `\`, forme
/// `\\?\UNC\` ramenée à `\\`, minuscules, composants non vides.
fn composants_unc(texte: &str) -> Vec<String> {
    let t = texte.replace('/', "\\");
    let t = match t.get(..8) {
        Some(tete) if tete.eq_ignore_ascii_case("\\\\?\\UNC\\") => format!("\\\\{}", &t[8..]),
        _ => t,
    };
    t.split('\\')
        .filter(|c| !c.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Un chemin UNC est-il sous l'un des préfixes déclarés par `--racine-reseau` ?
/// Contrôle purement lexical, sans casse ; `.` et `..` sont refusés.
fn unc_autorise(valeur: &str, cfg: &Config) -> bool {
    let comp = composants_unc(valeur);
    if comp.iter().any(|c| c == "." || c == "..") {
        return false;
    }
    cfg.racines_reseau.iter().any(|r| {
        let prefixe = composants_unc(r);
        !prefixe.is_empty() && comp.len() >= prefixe.len() && comp[..prefixe.len()] == prefixe[..]
    })
}

/// Comme [`resoudre_champ`], mais accepte un chemin UNC situé sous un préfixe
/// déclaré par `--racine-reseau`. Tout autre chemin réseau est refusé ; le
/// message ne cite pas le chemin (il peut venir d'une variable).
fn resoudre_champ_ou_reseau(
    racine: &Path,
    champ: &str,
    valeur_developpee: &str,
    cfg: &Config,
) -> Result<PathBuf, String> {
    if let Some(url) = controler_url(champ, valeur_developpee, cfg)? {
        return Ok(url);
    }
    if racine_unc(valeur_developpee).is_some() {
        if unc_autorise(valeur_developpee, cfg) {
            return Ok(PathBuf::from(valeur_developpee));
        }
        return Err(format!(
            "« {champ} » du profil est un chemin réseau non autorisé \
             (option --racine-reseau)"
        ));
    }
    resoudre_champ(racine, champ, Path::new(valeur_developpee))
}

/// Comme [`resoudre`], mais accepte un chemin UNC sous un préfixe déclaré par
/// `--racine-reseau` (paramètres `gauche` et `droite` de `syncrust_creer_profil`).
fn resoudre_ou_reseau(
    racine: &Path,
    champ: &str,
    p: &str,
    cfg: &Config,
) -> Result<PathBuf, String> {
    if let Some(url) = controler_url(champ, p, cfg)? {
        return Ok(url);
    }
    if racine_unc(p).is_some() {
        return if unc_autorise(p, cfg) {
            Ok(PathBuf::from(p))
        } else {
            Err("chemin réseau non autorisé (option --racine-reseau)".to_string())
        };
    }
    resoudre(racine, p)
}

/// Options de lancement du serveur : jamais interactif, tout lien reste dans la
/// racine, coffre confiné (lot C), VSS et réseau selon `cfg`.
pub(crate) fn options_lancement(
    racine: &Path,
    cfg: &Config,
    verbeux: bool,
) -> Result<OptionsLancement, String> {
    let coffre = outils_secrets::coffre_mcp(racine)?;
    // Illisible : valeurs par défaut et avertissement au rapport (comme la CLI).
    let (config, avertissement) =
        syncrust_core::ConfigGlobale::charger_ou_defaut(&racine.join("data"));
    let config = Arc::new(config);
    Ok(OptionsLancement {
        verbeux,
        interactif: false,
        coffre: Some(coffre.clone()),
        confinement: Some(racine.to_path_buf()),
        racines_reseau: cfg.racines_reseau.clone(),
        autoriser_vss: cfg.autoriser_vss,
        distant: Some(Arc::new(syncrust_distant::Fabrique)),
        dossier_donnees: Some(racine.join("data")),
        hotes_autorises: Some(cfg.hotes_autorises()),
        // v0.5 : déclencheur `mcp` (paramètre `declencheur` de
        // syncrust_executer pour le changer) ; configuration globale de la
        // racine (`data/syncrust.toml`, facultative).
        declencheur: syncrust_core::Declenchement::Mcp,
        config: Some(config.clone()),
        avertissements: avertissement.into_iter().collect(),
        // Notifications (lot D) : destinations limitées aux récepteurs de
        // test démarrés par ce processus.
        notificateur: Some(Arc::new(outils_notifications::notificateur(
            racine, cfg, config, coffre,
        ))),
        ..OptionsLancement::default()
    })
}

pub(crate) fn charger(racine: &Path, a: &Value, cfg: &Config) -> Result<(Profil, PathBuf), String> {
    let chemin = resoudre(racine, texte(a, "profil")?)?;
    let mut p = Profil::charger(&chemin).map_err(|e| e.to_string())?;
    confiner(racine, &mut p, cfg)?;
    Ok((p, chemin))
}

/// Formes sous lesquelles la racine peut apparaître dans un message du cœur :
/// chemin canonique, forme sans préfixe `\\?\` (ou `\\?\UNC\`), et les
/// mêmes avec des `/`. Les plus longues d'abord.
pub(crate) fn formes_racine(racine: &Path) -> Vec<String> {
    let brut = s(racine);
    let mut formes = vec![brut.clone()];
    if let Some(reste) = brut.strip_prefix("\\\\?\\UNC\\") {
        formes.push(format!("\\\\{reste}"));
    } else if let Some(reste) = brut.strip_prefix("\\\\?\\") {
        formes.push(reste.to_string());
    }
    let avec_slash: Vec<String> = formes.iter().map(|f| f.replace('\\', "/")).collect();
    formes.extend(avec_slash);
    formes.retain(|f| f.len() > 1);
    formes.sort_by_key(|f| std::cmp::Reverse(f.len()));
    formes.dedup();
    formes
}

/// Remplace dans `texte` chaque chemin sous la racine par son chemin relatif
/// (séparateur `/`, `.` pour la racine). La partie qui suit la racine est
/// convertie jusqu'au prochain délimiteur (espace, guillemet, ponctuation).
/// Sert aux messages du cœur (rapport, journal, erreurs) qui citent des
/// chemins absolus ; les fichiers sur disque ne sont pas modifiés.
pub fn assainir_texte(formes: &[String], texte: &str) -> String {
    let minuscule = texte.to_ascii_lowercase();
    let mut sortie = String::with_capacity(texte.len());
    let minuscules: Vec<String> = formes.iter().map(|f| f.to_ascii_lowercase()).collect();
    let mut i = 0;
    'boucle: while i < texte.len() {
        for fm in &minuscules {
            if minuscule[i..].starts_with(fm.as_str()) {
                let fin = i + fm.len();
                let suite = &texte[fin..];
                let delim = |c: char| c.is_whitespace() || "\"'«»<>|*?,;()[]{}".contains(c);
                // La racine doit finir ici ou être suivie d'un séparateur ou
                // d'un délimiteur (sinon c'est le préfixe d'un autre nom).
                let sep = suite.starts_with(['\\', '/']);
                if !(suite.is_empty()
                    || sep
                    || suite.starts_with(delim)
                    || suite.starts_with(['.', ':']))
                {
                    continue;
                }
                let longueur = if sep {
                    suite[1..].find(delim).map_or(suite.len(), |n| n + 1)
                } else {
                    0
                };
                let reste = suite[..longueur].replace('\\', "/");
                let reste = reste.trim_start_matches('/');
                sortie.push_str(if reste.is_empty() { "." } else { reste });
                i = fin + longueur;
                continue 'boucle;
            }
        }
        let c = texte[i..].chars().next().unwrap_or(' ');
        sortie.push(c);
        i += c.len_utf8();
    }
    sortie
}

/// Applique [`assainir_texte`] à toutes les chaînes d'une valeur JSON.
fn assainir_valeur(formes: &[String], v: &mut Value) {
    match v {
        Value::String(t) => *t = assainir_texte(formes, t),
        Value::Array(a) => a.iter_mut().for_each(|x| assainir_valeur(formes, x)),
        Value::Object(o) => o.values_mut().for_each(|x| assainir_valeur(formes, x)),
        _ => {}
    }
}

/// Point d'entrée des outils : la réponse (succès ou erreur) ne contient
/// jamais le chemin absolu de la racine de test.
pub fn appeler(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let formes = formes_racine(racine);
    match appeler_brut(nom, a, racine, cfg) {
        Ok(mut v) => {
            assainir_valeur(&formes, &mut v);
            Ok(v)
        }
        Err(e) => Err(assainir_texte(&formes, &e)),
    }
}

fn appeler_brut(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    match nom {
        // `racine` : indicateur neutre `.` (le chemin réel révélerait le nom de
        // l'utilisateur) ; tous les chemins des réponses sont relatifs à elle.
        "syncrust_version" => Ok(json!({"version":env!("CARGO_PKG_VERSION"),"racine":"."})),
        "syncrust_ecrire_fichier" => {
            let c = resoudre(racine, texte(a, "chemin")?)?;
            let contenu = texte(a, "contenu")?;
            let repeter = repetitions(a, contenu)?;
            // Un profil écrit directement ne peut pas citer une URL distante
            // non autorisée (même contrôle que syncrust_creer_profil).
            if repeter == 1 {
                if let Ok(p) = Profil::depuis_texte(contenu) {
                    controler_url("gauche", &s(&p.gauche), cfg)?;
                    controler_url("droite", &s(&p.droite), cfg)?;
                }
            }
            if let Some(d) = c.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            ecrire_repete(&c, contenu, repeter).map_err(|e| e.to_string())?;
            if let Some(t) = a.get("mtime").and_then(Value::as_i64) {
                let moment = if t >= 0 {
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64)
                } else {
                    std::time::UNIX_EPOCH - std::time::Duration::from_secs(t.unsigned_abs())
                };
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&c)
                    .and_then(|f| f.set_modified(moment))
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!({"ecrit":relatif(racine, &c)}))
        }
        "syncrust_supprimer" => {
            // Le dernier composant n'est pas suivi : un lien est supprimé seul,
            // jamais sa cible (et jamais `remove_dir_all` à travers un lien).
            let c = resoudre_sans_suivre(racine, texte(a, "chemin")?)?;
            let meta = std::fs::symlink_metadata(&c).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                syncrust_core::liens::supprimer_lien(&c)
            } else if meta.is_dir() {
                std::fs::remove_dir_all(&c)
            } else {
                std::fs::remove_file(&c)
            }
            .map_err(|e| e.to_string())?;
            Ok(json!({"supprime":relatif(racine, &c)}))
        }
        "syncrust_lister" => {
            let d = resoudre(racine, texte(a, "dossier")?)?;
            let avec = a
                .get("avec_temporaires")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reserves = a
                .get("avec_reserves")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!(entrees(&d, avec, reserves)?))
        }
        "syncrust_creer_profil" => {
            let c = resoudre(racine, texte(a, "profil")?)?;
            let g = resoudre_ou_reseau(racine, "gauche", texte(a, "gauche")?, cfg)?;
            let d = resoudre_ou_reseau(racine, "droite", texte(a, "droite")?, cfg)?;
            let nom = c.file_stem().and_then(|x| x.to_str()).unwrap_or("profil");
            let mut p = Profil::nouveau(nom, g, d, mode_depuis(texte(a, "mode")?)?);
            if let Some(x) = a.get("exclusions").and_then(Value::as_array) {
                p.exclusions = x
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
            }
            if let Some(x) = a.get("garde_suppression_pct").and_then(Value::as_u64) {
                p.garde_suppression_pct = x as u32;
            }
            if let Some(x) = a.get("tolerance_s").and_then(Value::as_i64) {
                p.tolerance_s = x;
            }
            if let Some(x) = a.get("tolerance_heure").and_then(Value::as_bool) {
                p.tolerance_heure = x;
            }
            let mut avertissements: Vec<String> = Vec::new();
            // Sections v0.5 données à part : mêmes contrôles que `options`.
            let mut opts = a
                .get("options")
                .filter(|o| o.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            for section in ["planification", "declencheurs", "notifications", "journal"] {
                if let Some(v) = a.get(section).filter(|v| !v.is_null()) {
                    fusionner(&mut opts, &json!({ section: v }));
                }
            }
            if opts.as_object().is_some_and(|o| !o.is_empty()) {
                let opts = &opts;
                // Une clé mal nommée dans `options` serait perdue sans bruit :
                // elle est renvoyée tout de suite.
                avertissements.extend(
                    syncrust_core::champs_inconnus(opts)
                        .iter()
                        .map(|c| syncrust_core::message_champ_inconnu(c)),
                );
                let mut v = serde_json::to_value(&p).map_err(|e| e.to_string())?;
                fusionner(&mut v, opts);
                let chemin_fichier = p.chemin_fichier.take();
                p = serde_json::from_value(v).map_err(|e| format!("options invalides : {e}"))?;
                p.chemin_fichier = chemin_fichier;
            }
            // Les options ne doivent ni lancer de programmes ni sortir de la racine
            // (`gauche`, `droite` et `dossier_etat` peuvent y être redéfinis).
            // Seule la vérification compte ici : le profil garde ses variables.
            let mut verifie = p.clone();
            confiner(racine, &mut verifie, cfg)?;
            verifie.verifier_coherence().map_err(|e| e.to_string())?;
            if let Some(dir) = c.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            p.sauver(&c).map_err(|e| e.to_string())?;
            Ok(json!({"profil":relatif(racine, &c),"avertissements":avertissements}))
        }
        "syncrust_plan" => {
            let (p, _) = charger(racine, a, cfg)?;
            let options = options_lancement(racine, cfg, false)?;
            let (plan, avert_scan) = calculer_plan(&p, &options).map_err(|e| e.to_string())?;
            // Chemins déjà figés par `confiner` : l'état se lit tel quel.
            let base_presente = Etat::charger(&p).map_err(|e| e.to_string())?.is_some();
            let actions: Vec<Value> = plan
                .actions
                .iter()
                .map(|x| match x {
                    Action::CopierGaucheVersDroite(c) => {
                        json!({"action":"copier_g_vers_d","chemin":c})
                    }
                    Action::CopierDroiteVersGauche(c) => {
                        json!({"action":"copier_d_vers_g","chemin":c})
                    }
                    Action::SupprimerGauche(c) => json!({"action":"supprimer_g","chemin":c}),
                    Action::SupprimerDroite(c) => json!({"action":"supprimer_d","chemin":c}),
                    Action::CreerDossierGauche(c) => json!({"action":"creer_dossier_g","chemin":c}),
                    Action::CreerDossierDroite(c) => json!({"action":"creer_dossier_d","chemin":c}),
                    Action::Conflit(c, r) => json!({"action":"conflit","chemin":c,"raison":r}),
                    Action::CopierLienGaucheVersDroite(c) => {
                        json!({"action":"copier_lien_g_vers_d","chemin":c})
                    }
                    Action::CopierLienDroiteVersGauche(c) => {
                        json!({"action":"copier_lien_d_vers_g","chemin":c})
                    }
                    Action::CopierSecuriteGaucheVersDroite(c) => {
                        json!({"action":"copier_securite_g_vers_d","chemin":c})
                    }
                    Action::CopierSecuriteDroiteVersGauche(c) => {
                        json!({"action":"copier_securite_d_vers_g","chemin":c})
                    }
                })
                .collect();
            let avertissements: Vec<&String> =
                avert_scan.iter().chain(&plan.avertissements).collect();
            Ok(
                json!({"mode":p.mode.nom(),"base_presente":base_presente,"actions":actions,"avertissements":avertissements,
                       "liens_physiques":plan.groupes_liens_physiques}),
            )
        }
        "syncrust_executer" => {
            let (p, chemin) = charger(racine, a, cfg)?;
            let sim = a.get("simulation").and_then(Value::as_bool).unwrap_or(true);
            let verbeux = a.get("verbeux").and_then(Value::as_bool).unwrap_or(false);
            let dossier = chemin.parent().unwrap_or(racine).join("journaux");
            std::fs::create_dir_all(&dossier).map_err(|e| e.to_string())?;
            let mut options = options_lancement(racine, cfg, verbeux)?;
            // v0.5 : origine simulée et durée maximale (lot B).
            if let Some(d) = a.get("declencheur").and_then(Value::as_str) {
                options.declencheur = syncrust_core::Declenchement::depuis_argument(d)?;
            }
            // Durée maximale : `duree_max_s`, sinon `[planification]
            // duree_max_min` (comme la CLI).
            let secondes = match a.get("duree_max_s") {
                Some(v) => v
                    .as_u64()
                    .filter(|n| (1..=86_400).contains(n))
                    .ok_or("« duree_max_s » doit être un entier de 1 à 86400")?,
                None => p
                    .planification
                    .as_ref()
                    .map_or(0, |pl| u64::from(pl.duree_max_min) * 60),
            };
            if secondes > 0 {
                options.echeance =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(secondes));
            }
            let r = lancer_avec_options(&p, sim, &dossier, &options).map_err(|e| e.to_string())?;
            // Lancement explicite : comme `syncrust run`, il lève le blocage de la
            // veille sur un autre disque.
            use syncrust_core::Declenchement;
            if !sim
                && r.abandon.is_none()
                && matches!(
                    options.declencheur,
                    Declenchement::Mcp | Declenchement::Manuel
                )
            {
                let _ = syncrust_planif::veille::volumes::confirmer_execution(
                    &racine.join("data"),
                    &p,
                    &chemin,
                );
            }
            // v0.5 : `journal` reste le TEXTE (rendu v0.4 du JSONL) ; les
            // fichiers produits sont dans `journaux` (chemins relatifs).
            let journal = r
                .journal
                .as_ref()
                .and_then(|j| syncrust_core::journal::lire_texte(j).ok());
            let rel = |c: &Option<PathBuf>| c.as_ref().map(|c| relatif(racine, c));
            let journaux = json!({"jsonl":rel(&r.journal),"html":rel(&r.journal_html),"texte":rel(&r.journal_texte)});
            Ok(
                json!({"code_retour":code_retour(&r),"rapport":r,"journal":journal,"journaux":journaux}),
            )
        }
        "syncrust_tester_filtre" => {
            let type_filtre = match a.get("type_filtre").and_then(Value::as_str) {
                None | Some("dos") => TypeFiltre::Dos,
                Some("regex") => TypeFiltre::Regex,
                Some(_) => return Err("type_filtre attendu : dos ou regex".into()),
            };
            let liste = |cle: &str| -> Vec<String> {
                a.get(cle)
                    .and_then(Value::as_array)
                    .map(|v| {
                        v.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let filtre = Filtre::nouveau(type_filtre, &liste("inclusions"), &liste("exclusions"))
                .map_err(|e| e.to_string())?;
            let chemins = a
                .get("chemins")
                .and_then(Value::as_array)
                .ok_or("paramètre « chemins » manquant")?;
            let mut resultat = Vec::new();
            for c in chemins {
                let chemin = c
                    .get("chemin")
                    .and_then(Value::as_str)
                    .ok_or("chaque élément de « chemins » doit avoir un « chemin »")?;
                let dossier = c.get("dossier").and_then(Value::as_bool).unwrap_or(false);
                resultat.push(
                    json!({"chemin":chemin,"dossier":dossier,"retenu":filtre.retenir(chemin, dossier)}),
                );
            }
            Ok(json!(resultat))
        }
        "syncrust_developper" => {
            let t = texte(a, "texte")?;
            // Le texte est développé sans l'environnement du serveur ni les
            // chemins de l'exécutable (THISPATH, THISDRIVE) : rien n'est révélé.
            let ctx = match a.get("profil").and_then(Value::as_str) {
                Some(_) => {
                    let (p, _) = charger(racine, a, cfg)?;
                    Contexte::depuis_profil(&p)
                }
                None => Contexte::depuis_profil(&Profil::nouveau(
                    "",
                    PathBuf::new(),
                    PathBuf::new(),
                    Mode::Sauvegarde,
                )),
            }
            .sans_environnement();
            Ok(json!({"texte":developper(t, &ctx)}))
        }
        "syncrust_etat" => {
            let (p, _) = charger(racine, a, cfg)?;
            let e = Etat::charger(&p).map_err(|e| e.to_string())?;
            Ok(json!(e))
        }
        "syncrust_lire_journal" => {
            let c = resoudre(racine, texte(a, "chemin")?)?;
            outils_journal::lire(&c, a)
        }
        autre => outils_ntfs::appeler(autre, a, racine, cfg)
            .or_else(|| outils_verrous::appeler(autre, a, racine, cfg))
            .or_else(|| outils_secrets::appeler(autre, a, racine, cfg))
            .or_else(|| outils_zip::appeler(autre, a, racine, cfg))
            .or_else(|| outils_serveurs_test::appeler(autre, a, racine, cfg))
            .or_else(|| outils_distant::appeler(autre, a, racine, cfg))
            .or_else(|| outils_journal::appeler(autre, a, racine, cfg))
            .or_else(|| outils_exclusion::appeler(autre, a, racine, cfg))
            .or_else(|| outils_planificateur::appeler(autre, a, racine, cfg))
            .or_else(|| outils_veille::appeler(autre, a, racine, cfg))
            .or_else(|| outils_notifications::appeler(autre, a, racine, cfg))
            .unwrap_or_else(|| Err(format!("outil inconnu : {autre}"))),
    }
}

/// Fusion récursive de deux objets JSON (`ajout` l'emporte).
fn fusionner(base: &mut Value, ajout: &Value) {
    match (base, ajout) {
        (Value::Object(b), Value::Object(a)) => {
            for (k, v) in a {
                fusionner(b.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (b, a) => *b = a.clone(),
    }
}

#[cfg(test)]
mod tests_relatif {
    use super::relatif;
    use std::path::Path;

    #[test]
    fn chemin_relatif_a_la_racine() {
        let r = Path::new("/home/x/racine");
        assert_eq!(relatif(r, &r.join("d").join("f.txt")), "d/f.txt");
        assert_eq!(relatif(r, r), ".");
        // Hors racine (ne doit pas arriver) : seul le dernier composant sort.
        assert_eq!(relatif(r, Path::new("/ailleurs/secret/f.txt")), "f.txt");
    }
}

#[cfg(test)]
mod tests_assainir {
    use super::{assainir_texte, formes_racine};
    use std::path::Path;

    #[test]
    fn remplace_la_racine_par_un_chemin_relatif() {
        let f = formes_racine(Path::new("/home/x/racine"));
        assert_eq!(
            assainir_texte(&f, "Erreur : /home/x/racine/d/f.txt introuvable"),
            "Erreur : d/f.txt introuvable"
        );
        assert_eq!(assainir_texte(&f, "dans « /home/x/racine »"), "dans « . »");
        assert_eq!(assainir_texte(&f, "/home/x/racine"), ".");
        // Autre dossier au même préfixe : intact.
        assert_eq!(assainir_texte(&f, "/home/x/racine2/f"), "/home/x/racine2/f");
        assert_eq!(assainir_texte(&f, "rien à changer"), "rien à changer");
    }

    #[test]
    fn formes_windows_avec_prefixe_verbatim_et_casse() {
        let f = formes_racine(Path::new("\\\\?\\C:\\Users\\Yoyo\\racine"));
        assert_eq!(
            assainir_texte(
                &f,
                "ouverture de C:\\users\\yoyo\\Racine\\g\\a b.txt: refus"
            ),
            "ouverture de g/a b.txt: refus"
        );
        assert_eq!(
            assainir_texte(&f, "\\\\?\\C:\\Users\\Yoyo\\racine\\g\\a.txt"),
            "g/a.txt"
        );
        assert_eq!(
            assainir_texte(&f, "C:/Users/Yoyo/racine/g/a.txt"),
            "g/a.txt"
        );
    }
}
