//! Parcours d'un dossier : fichiers et sous-dossiers avec taille et date.

use crate::erreur::{Erreur, Result};
use crate::filtre::{filtrer_tailles, Filtre};
use crate::profil::{Attributs, Liens, Profil, TraitementLien};
use crate::securite::Composants;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Attribut Windows : fichier ou dossier caché.
pub const ATTRIBUT_CACHE: u32 = 0x2;
/// Attribut Windows : fichier ou dossier système.
pub const ATTRIBUT_SYSTEME: u32 = 0x4;
/// Attribut Windows : fichier temporaire.
pub const ATTRIBUT_TEMPORAIRE: u32 = 0x100;

/// Dossier de versions, toujours ignoré par le scan (insensible à la casse).
const DOSSIER_VERSIONS: &str = "$SRV$";
/// Suffixe des fichiers de copie en cours, toujours ignorés par le scan.
const SUFFIXE_TEMPORAIRE: &str = ".syncrust.tmp";

/// Un élément (fichier ou dossier) trouvé lors du scan.
///
/// `Default` permet d'écrire `Entree { chemin_relatif, .., ..Default::default() }` :
/// les champs ajoutés par la v0.3 ont tous une valeur par défaut neutre.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entree {
    /// Chemin relatif avec séparateur `/`, casse d'origine.
    pub chemin_relatif: String,
    pub est_dossier: bool,
    /// Taille en octets (0 pour un dossier).
    pub taille: u64,
    /// Date de modification en secondes depuis l'époque Unix.
    pub mtime: i64,
    /// Attributs Windows bruts (0 sur les autres systèmes).
    pub attributs: u32,
    /// Vrai si l'élément est en lecture seule.
    pub lecture_seule: bool,
    /// `copier_lien` : l'élément EST un lien (non parcouru). `None` pour un
    /// élément ordinaire. Rempli par le scan du lot A.
    pub lien: Option<Lien>,
    /// Empreinte de la sécurité NTFS normalisée (`securite.comparer`).
    /// Rempli par le scan du lot A.
    pub securite: Option<u64>,
    /// Dossier dont une partie du contenu a été écartée au scan (filtre,
    /// attributs, bornes de taille, nom réservé, lien ignoré) : il n'est
    /// jamais « vidable », donc jamais supprimé comme dossier orphelin.
    pub contient_ecartes: bool,
    /// Identité du fichier quand il a plusieurs liens physiques
    /// (`liens.liens_physiques`, si le nombre de liens est supérieur à 1).
    /// Rempli par le scan du lot A.
    pub identite: Option<IdentiteFichier>,
}

/// Lien symbolique ou jonction vu au scan (`copier_lien`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lien {
    pub nature: NatureLien,
    /// Cible telle qu'elle est stockée dans le lien (relative ou absolue).
    pub cible: String,
}

/// Nature d'un lien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatureLien {
    SymboliqueFichier,
    SymboliqueDossier,
    Jonction,
}

/// Identité d'un fichier sur son volume (liens physiques).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdentiteFichier {
    pub volume: u64,
    pub index: u64,
}

/// Éléments d'un scan, indexés par chemin relatif en minuscules.
pub type CarteEntrees = BTreeMap<String, Entree>;

/// Clé de correspondance (insensible à la casse) d'un chemin relatif.
pub fn cle(chemin_relatif: &str) -> String {
    chemin_relatif.to_lowercase()
}

/// Décision pure : vrai si les règles `Attributs` écartent un élément portant
/// ces attributs Windows. Les dossiers écartés ne sont pas parcourus.
pub fn ignorer_selon_attributs(attributs: u32, est_dossier: bool, regles: &Attributs) -> bool {
    if est_dossier {
        (regles.ignorer_dossiers_caches && attributs & ATTRIBUT_CACHE != 0)
            || (regles.ignorer_dossiers_systeme && attributs & ATTRIBUT_SYSTEME != 0)
    } else {
        (regles.ignorer_temporaires && attributs & ATTRIBUT_TEMPORAIRE != 0)
            || (regles.ignorer_systeme && attributs & ATTRIBUT_SYSTEME != 0)
    }
}

/// Attributs Windows bruts d'un élément (0 hors Windows).
#[cfg(windows)]
fn attributs_bruts(meta: &fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn attributs_bruts(_meta: &fs::Metadata) -> u32 {
    0
}

/// Résultat détaillé du scan d'un côté.
#[derive(Debug, Default)]
pub struct ResultatScan {
    /// Éléments retenus, indexés par chemin relatif en minuscules.
    pub entrees: CarteEntrees,
    /// Chemins relatifs des éléments ignorés à cause d'un nom réservé.
    pub reserves: Vec<String>,
    /// Clés (chemins relatifs en minuscules) des éléments écartés par les
    /// règles d'attributs. Un dossier écarté n'est pas parcouru : son contenu
    /// n'y figure pas, mais [`retirer_ecartes_par_attributs`] l'écarte aussi.
    pub ecartes_attributs: Vec<String>,
    /// Avertissements du scan (liens ignorés ou refusés, sécurité illisible…),
    /// déjà formulés pour le journal. Repris par [`combiner_scans`].
    pub avertissements: Vec<String>,
}

/// Options d'un scan (voir [`scanner_avec`]).
#[derive(Debug, Clone, Copy)]
pub struct OptionsScan<'a> {
    pub filtre: &'a Filtre,
    pub attributs: &'a Attributs,
    /// Traitement des liens (lot A ; en v0.2 et par défaut : ignorés).
    pub liens: &'a Liens,
    /// Composants de sécurité dont l'empreinte est calculée (`securite.comparer`).
    pub securite: Option<Composants>,
    /// Le côté scanné est versionné (un `$SRV$` y est un dossier de SyncRust).
    pub versionne: bool,
    /// Si présent, un lien dont la cible canonique sort de ce dossier n'est
    /// pas suivi (serveur MCP).
    pub confinement: Option<&'a Path>,
}

impl<'a> OptionsScan<'a> {
    /// Options d'un côté du profil (variables déjà développées).
    pub fn depuis_profil(
        profil: &'a Profil,
        filtre: &'a Filtre,
        versionne: bool,
        confinement: Option<&'a Path>,
    ) -> Self {
        let s = &profil.securite;
        OptionsScan {
            filtre,
            attributs: &profil.attributs,
            liens: &profil.liens,
            securite: (s.copier && s.comparer).then_some(Composants {
                proprietaire: s.proprietaire,
                groupe: s.groupe,
                dacl: s.dacl,
                sacl: s.sacl,
            }),
            versionne,
            confinement,
        }
    }
}

/// Scanne `racine` et renvoie les éléments indexés par chemin relatif en minuscules.
/// Le filtre et les règles d'attributs s'appliquent pendant le parcours : un
/// dossier écarté n'est pas parcouru. Les dossiers `$SRV$` et les fichiers
/// `*.syncrust.tmp` sont toujours ignorés. Une racine inexistante donne un
/// résultat vide. Les liens symboliques sont ignorés.
pub fn scanner(
    racine: &Path,
    filtre: &Filtre,
    attributs: &Attributs,
) -> Result<BTreeMap<String, Entree>> {
    Ok(scanner_detaille(racine, filtre, attributs, true)?.entrees)
}

/// Comme [`scanner`], et renvoie aussi les chemins relatifs des éléments
/// ignorés à cause d'un nom réservé : fichier utilisateur `*.syncrust.tmp`, ou
/// dossier `$SRV$` quand le côté n'est pas versionné (`versionne` faux). Un
/// dossier `$SRV$` d'un côté versionné est un dossier de SyncRust : il est
/// ignoré sans être signalé.
pub fn scanner_avec_reserves(
    racine: &Path,
    filtre: &Filtre,
    attributs: &Attributs,
    versionne: bool,
) -> Result<(BTreeMap<String, Entree>, Vec<String>)> {
    let r = scanner_detaille(racine, filtre, attributs, versionne)?;
    Ok((r.entrees, r.reserves))
}

/// Comme [`scanner_avec_reserves`], et remonte aussi les éléments écartés par
/// les règles d'attributs (voir [`ResultatScan`]).
pub fn scanner_detaille(
    racine: &Path,
    filtre: &Filtre,
    attributs: &Attributs,
    versionne: bool,
) -> Result<ResultatScan> {
    let liens = Liens::default();
    scanner_avec(
        racine,
        &OptionsScan {
            filtre,
            attributs,
            liens: &liens,
            securite: None,
            versionne,
            confinement: None,
        },
    )
}

/// Scan complet d'un côté, avec toutes les options (v0.3). Le filtre et les
/// règles d'attributs s'appliquent pendant le parcours. Chaque dossier dont un
/// élément a été écarté (filtre, attributs, nom réservé, lien ignoré) porte
/// `contient_ecartes`. Une racine inexistante donne un résultat vide.
///
/// Lot 0 : seul le traitement `ignorer` des liens est réalisé ; un autre
/// traitement demandé par le profil laisse les liens ignorés et ajoute un
/// avertissement (le lot A remplace cette accroche dans [`parcourir`]).
pub fn scanner_avec(racine: &Path, o: &OptionsScan) -> Result<ResultatScan> {
    let mut resultat = ResultatScan::default();
    if racine.is_dir() {
        let mut ctx = Parcours {
            options: *o,
            resultat: &mut resultat,
            lien_non_gere_signale: false,
        };
        parcourir(racine, "", &mut ctx)?;
    }
    Ok(resultat)
}

/// Retire des deux cartes les éléments écartés par les attributs d'UN côté
/// (`ecartes_gauche`, `ecartes_droite` : clés en minuscules). Sans cela, un
/// fichier qui prend un attribut ignoré d'un seul côté serait vu comme supprimé
/// de ce côté, et sa copie de l'autre côté serait supprimée en synchro. Un
/// dossier écarté entraîne tout son contenu.
pub fn retirer_ecartes_par_attributs(
    gauche: &mut CarteEntrees,
    droite: &mut CarteEntrees,
    ecartes_gauche: &[String],
    ecartes_droite: &[String],
) {
    if ecartes_gauche.is_empty() && ecartes_droite.is_empty() {
        return;
    }
    let ecartes: BTreeSet<&str> = ecartes_gauche
        .iter()
        .chain(ecartes_droite)
        .map(String::as_str)
        .collect();
    // Vrai si la clé, ou l'un de ses dossiers parents, est écartée.
    let est_ecarte = |cle: &str| -> bool {
        if ecartes.contains(cle) {
            return true;
        }
        cle.match_indices('/')
            .any(|(i, _)| ecartes.contains(&cle[..i]))
    };
    gauche.retain(|k, _| !est_ecarte(k));
    droite.retain(|k, _| !est_ecarte(k));
}

/// Scanne les deux côtés d'un profil (variables déjà développées) avec son
/// filtre et ses règles d'attributs, puis applique les bornes de taille.
pub fn scanner_profil(
    profil: &Profil,
) -> Result<(BTreeMap<String, Entree>, BTreeMap<String, Entree>)> {
    let (gauche, droite, _) = scanner_profil_avec_avertissements(profil)?;
    Ok((gauche, droite))
}

/// Les exclusions de versions suivent les mêmes règles que les exclusions :
/// un motif invalide ou qui exclurait tout est une erreur (vérifié aussi par
/// `plan`, qui passe par le scan du profil).
pub fn valider_exclusions_versions(profil: &Profil) -> Result<()> {
    Filtre::nouveau(
        crate::profil::TypeFiltre::Dos,
        &[],
        &profil.versions.exclusions,
    )
    .map(|_| ())
    .map_err(|e| match e {
        crate::erreur::Erreur::Motif(m) => {
            crate::erreur::Erreur::Motif(format!("exclusion de versions : {m}"))
        }
        autre => autre,
    })
}

/// Comme [`scanner_profil`], et renvoie aussi les avertissements « élément au
/// nom réservé ignoré » (voir [`scanner_avec_reserves`]) et ceux du scan.
pub fn scanner_profil_avec_avertissements(
    profil: &Profil,
) -> Result<(CarteEntrees, CarteEntrees, Vec<String>)> {
    let filtre = Filtre::depuis_profil(profil)?;
    valider_exclusions_versions(profil)?;
    let sg = scanner_avec(
        &profil.gauche,
        &OptionsScan::depuis_profil(profil, &filtre, profil.versions.gauche, None),
    )?;
    let sd = scanner_avec(
        &profil.droite,
        &OptionsScan::depuis_profil(profil, &filtre, profil.versions.droite, None),
    )?;
    Ok(combiner_scans(profil, sg, sd))
}

/// Combine les deux scans d'un profil : retire des deux cartes les éléments
/// écartés par les attributs d'un seul côté, applique les bornes de taille,
/// marque `contient_ecartes` sur le dossier parent de tout élément ainsi
/// retiré, et formule les avertissements (noms réservés, avertissements des
/// scans). La droite peut venir d'un disque ou d'un
/// [`Emplacement`](crate::emplacement::Emplacement) (archive).
pub fn combiner_scans(
    profil: &Profil,
    g: ResultatScan,
    d: ResultatScan,
) -> (CarteEntrees, CarteEntrees, Vec<String>) {
    let (mut gauche, mut droite) = (g.entrees, d.entrees);
    let avant_g: BTreeSet<String> = gauche.keys().cloned().collect();
    let avant_d: BTreeSet<String> = droite.keys().cloned().collect();
    // Les attributs jugés d'un seul côté feraient passer l'élément pour supprimé.
    retirer_ecartes_par_attributs(
        &mut gauche,
        &mut droite,
        &g.ecartes_attributs,
        &d.ecartes_attributs,
    );
    filtrer_tailles(profil, &mut gauche, &mut droite);
    // Le parent d'un élément retiré par l'une de ces deux étapes garde un
    // contenu invisible : il ne doit jamais être supprimé comme « vide ».
    for (carte, avant) in [(&mut gauche, &avant_g), (&mut droite, &avant_d)] {
        let retires: Vec<String> = avant
            .iter()
            .filter(|k| !carte.contains_key(*k))
            .cloned()
            .collect();
        for k in retires {
            if let Some((parent, _)) = k.rsplit_once('/') {
                if let Some(e) = carte.get_mut(parent) {
                    e.contient_ecartes = true;
                }
            }
        }
    }
    let mut avertissements: Vec<String> = g
        .reserves
        .iter()
        .map(|r| (r, "gauche"))
        .chain(d.reserves.iter().map(|r| (r, "droite")))
        .map(|(r, cote)| format!("élément au nom réservé ignoré : {r} (côté {cote})"))
        .collect();
    avertissements.extend(g.avertissements);
    avertissements.extend(d.avertissements);
    (gauche, droite, avertissements)
}

/// État partagé d'un parcours.
struct Parcours<'a> {
    options: OptionsScan<'a>,
    resultat: &'a mut ResultatScan,
    /// L'avertissement « traitement de lien non géré » n'est donné qu'une fois.
    lien_non_gere_signale: bool,
}

impl Parcours<'_> {
    /// Accroche « liens » (lot A). Appelée pour tout lien symbolique ou
    /// jonction rencontré ; renvoie vrai si l'élément a été écarté (compté
    /// dans `contient_ecartes` du dossier parent). Lot 0 : les liens sont
    /// ignorés ; si le profil demande un autre traitement, un seul
    /// avertissement le signale.
    fn traiter_lien(&mut self, chemin: &Path, relatif: &str) -> bool {
        let liens = self.options.liens;
        if liens.fichiers == TraitementLien::Ignorer && liens.dossiers == TraitementLien::Ignorer {
            return true;
        }
        // Le type de lien se lit sur la cible, sans jamais la parcourir ici.
        let vise_un_dossier = fs::metadata(chemin).is_ok_and(|m| m.is_dir());
        let traitement = if vise_un_dossier {
            liens.dossiers
        } else {
            liens.fichiers
        };
        if traitement != TraitementLien::Ignorer && !self.lien_non_gere_signale {
            self.lien_non_gere_signale = true;
            self.resultat.avertissements.push(format!(
                "liens : le traitement demandé n'est pas encore pris en charge, \
                 les liens sont ignorés (premier lien : {relatif})"
            ));
        }
        true
    }
}

/// Parcourt `dossier` ; renvoie vrai si au moins un élément DIRECTEMENT dans
/// ce dossier a été écarté (le dossier doit alors porter `contient_ecartes`).
fn parcourir(dossier: &Path, prefixe: &str, ctx: &mut Parcours) -> Result<bool> {
    let mut ecarte = false;
    let lecture = fs::read_dir(dossier).map_err(|e| Erreur::io(dossier, e))?;
    for element in lecture {
        let element = element.map_err(|e| Erreur::io(dossier, e))?;
        let nom = element.file_name().to_string_lossy().into_owned();
        let meta = element
            .metadata()
            .map_err(|e| Erreur::io(&element.path(), e))?;
        let relatif = if prefixe.is_empty() {
            nom.clone()
        } else {
            format!("{prefixe}/{nom}")
        };
        if meta.file_type().is_symlink() {
            ecarte |= ctx.traiter_lien(&element.path(), &relatif);
            continue;
        }
        let est_dossier = meta.is_dir();
        if est_dossier && nom.eq_ignore_ascii_case(DOSSIER_VERSIONS) {
            if !ctx.options.versionne {
                ctx.resultat.reserves.push(relatif);
            }
            // Dossier de SyncRust (versionné) ou nom réservé : dans les deux
            // cas, son parent a un contenu qui n'est pas dans le scan.
            ecarte = true;
            continue;
        }
        if !est_dossier && nom.to_lowercase().ends_with(SUFFIXE_TEMPORAIRE) {
            ctx.resultat.reserves.push(relatif);
            ecarte = true;
            continue;
        }
        if !ctx.options.filtre.retenir(&relatif, est_dossier) {
            ecarte = true;
            continue;
        }
        let bruts = attributs_bruts(&meta);
        if ignorer_selon_attributs(bruts, est_dossier, ctx.options.attributs) {
            ctx.resultat.ecartes_attributs.push(cle(&relatif));
            ecarte = true;
            continue;
        }
        let cle_relatif = cle(&relatif);
        ctx.resultat.entrees.insert(
            cle_relatif.clone(),
            Entree {
                chemin_relatif: relatif.clone(),
                est_dossier,
                taille: if est_dossier { 0 } else { meta.len() },
                mtime: mtime_secondes(&meta),
                attributs: bruts,
                lecture_seule: meta.permissions().readonly(),
                ..Entree::default()
            },
        );
        if est_dossier && parcourir(&element.path(), &relatif, ctx)? {
            if let Some(e) = ctx.resultat.entrees.get_mut(&cle_relatif) {
                e.contient_ecartes = true;
            }
        }
    }
    Ok(ecarte)
}

/// Reconstitue le chemin disque d'un chemin relatif normalisé.
pub fn joindre(racine: &Path, relatif: &str) -> std::path::PathBuf {
    let mut p = racine.to_path_buf();
    for morceau in relatif.split('/').filter(|m| !m.is_empty()) {
        p.push(morceau);
    }
    p
}

/// Date de modification en secondes Unix (négative avant 1970).
fn mtime_secondes(meta: &std::fs::Metadata) -> i64 {
    use std::time::UNIX_EPOCH;
    match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::TypeFiltre;

    fn filtre(exclusions: &[&str]) -> Filtre {
        let v: Vec<String> = exclusions.iter().map(|s| s.to_string()).collect();
        Filtre::nouveau(TypeFiltre::Dos, &[], &v).unwrap()
    }

    fn scan(racine: &Path, f: &Filtre) -> BTreeMap<String, Entree> {
        scanner(racine, f, &Attributs::default()).unwrap()
    }

    #[test]
    fn scan_fichiers_dossiers_et_exclusions() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Sous/Plus")).unwrap();
        fs::write(d.path().join("Sous/Plus/Fichier.TXT"), b"abc").unwrap();
        fs::write(d.path().join("base.db-wal"), b"x").unwrap();
        fs::write(d.path().join("a.TMP"), b"x").unwrap();
        let r = scan(d.path(), &filtre(&["*.db-shm", "*.db-wal", "*.tmp"]));
        let cles: Vec<_> = r.keys().cloned().collect();
        assert_eq!(cles, vec!["sous", "sous/plus", "sous/plus/fichier.txt"]);
        let f = &r["sous/plus/fichier.txt"];
        assert_eq!(f.chemin_relatif, "Sous/Plus/Fichier.TXT");
        assert_eq!(f.taille, 3);
        assert!(!f.est_dossier);
        assert!(r["sous"].est_dossier);
    }

    #[test]
    fn racine_inexistante_donne_vide() {
        let d = tempfile::tempdir().unwrap();
        assert!(scan(&d.path().join("absent"), &Filtre::aucun()).is_empty());
    }

    #[test]
    fn dossier_exclu_non_parcouru() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("tmp")).unwrap();
        fs::write(d.path().join("tmp/x.txt"), b"x").unwrap();
        let r = scan(d.path(), &filtre(&["\\tmp\\"]));
        assert!(r.is_empty());
    }

    #[test]
    fn versions_et_copies_temporaires_jamais_scannes() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("$SRV$")).unwrap();
        fs::create_dir_all(d.path().join("a/$srv$")).unwrap();
        fs::write(d.path().join("$SRV$/v.txt"), b"x").unwrap();
        fs::write(d.path().join("a/$srv$/w.txt"), b"x").unwrap();
        fs::write(d.path().join("a/b.txt.syncrust.tmp"), b"x").unwrap();
        fs::write(d.path().join("a/C.SYNCRUST.TMP"), b"x").unwrap();
        fs::write(d.path().join("a/ok.txt"), b"x").unwrap();
        let r = scan(d.path(), &Filtre::aucun());
        let cles: Vec<_> = r.keys().cloned().collect();
        assert_eq!(cles, vec!["a", "a/ok.txt"]);
    }

    #[test]
    fn entree_porte_lecture_seule_et_attributs() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.txt"), b"x").unwrap();
        let r = scan(d.path(), &Filtre::aucun());
        let e = &r["a.txt"];
        assert!(!e.lecture_seule);
        #[cfg(not(windows))]
        assert_eq!(e.attributs, 0);
    }

    #[test]
    fn scanner_profil_applique_les_tailles() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("g")).unwrap();
        fs::write(d.path().join("g/petit.txt"), b"x").unwrap();
        fs::write(d.path().join("g/grand.txt"), b"xxxxxxxx").unwrap();
        let mut p = Profil::nouveau(
            "t",
            d.path().join("g"),
            d.path().join("d"),
            crate::profil::Mode::Sauvegarde,
        );
        p.taille_min = 4;
        let (g, dr) = scanner_profil(&p).unwrap();
        assert_eq!(g.keys().cloned().collect::<Vec<_>>(), vec!["grand.txt"]);
        assert!(dr.is_empty());
    }

    #[test]
    fn dossier_dont_un_element_est_ecarte_porte_contient_ecartes() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("a/b")).unwrap();
        fs::create_dir_all(d.path().join("propre")).unwrap();
        fs::write(d.path().join("a/b/x.tmp"), b"x").unwrap();
        fs::write(d.path().join("a/ok.txt"), b"x").unwrap();
        fs::write(d.path().join("propre/ok.txt"), b"x").unwrap();
        fs::create_dir_all(d.path().join("v/$SRV$")).unwrap();
        let r = scan(d.path(), &filtre(&["*.tmp"]));
        assert!(r["a/b"].contient_ecartes);
        assert!(!r["a"].contient_ecartes, "seul le parent direct est marqué");
        assert!(!r["propre"].contient_ecartes);
        assert!(r["v"].contient_ecartes, "$SRV$ n'est pas un contenu scanné");
    }

    #[test]
    fn contient_ecartes_pour_filtre_et_nom_reserve() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("f")).unwrap();
        fs::create_dir_all(d.path().join("n")).unwrap();
        fs::write(d.path().join("f/x.db-wal"), b"x").unwrap();
        fs::write(d.path().join("n/y.txt.syncrust.tmp"), b"x").unwrap();
        let r = scan(d.path(), &filtre(&["*.db-wal"]));
        assert!(r["f"].contient_ecartes && r["n"].contient_ecartes);
    }

    #[test]
    fn combiner_marque_le_parent_d_un_fichier_retire_par_les_tailles() {
        let mut p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Miroir);
        p.taille_min = 4;
        let entree = |rel: &str, dossier: bool, taille: u64| Entree {
            chemin_relatif: rel.to_string(),
            est_dossier: dossier,
            taille,
            ..Entree::default()
        };
        let mut g = ResultatScan::default();
        let mut dr = ResultatScan::default();
        dr.entrees.insert("rep".into(), entree("rep", true, 0));
        dr.entrees
            .insert("rep/petit.txt".into(), entree("rep/petit.txt", false, 1));
        g.entrees.insert("autre".into(), entree("autre", true, 0));
        let (gauche, droite, avert) = combiner_scans(&p, g, dr);
        assert!(avert.is_empty());
        assert!(droite["rep"].contient_ecartes);
        assert!(!droite.contains_key("rep/petit.txt"));
        assert!(!gauche["autre"].contient_ecartes);
    }

    #[test]
    fn combiner_marque_le_parent_d_un_element_ecarte_par_attributs_de_l_autre_cote() {
        let p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Miroir);
        let entree = |rel: &str, dossier: bool| Entree {
            chemin_relatif: rel.to_string(),
            est_dossier: dossier,
            ..Entree::default()
        };
        let mut g = ResultatScan::default();
        g.entrees.insert("rep".into(), entree("rep", true));
        g.ecartes_attributs.push("rep/cache.dat".into());
        let mut d = ResultatScan::default();
        d.entrees.insert("rep".into(), entree("rep", true));
        d.entrees
            .insert("rep/cache.dat".into(), entree("rep/cache.dat", false));
        let (gauche, droite, _) = combiner_scans(&p, g, d);
        assert!(!droite.contains_key("rep/cache.dat"));
        assert!(droite["rep"].contient_ecartes);
        assert!(
            !gauche["rep"].contient_ecartes,
            "rien n'a été retiré de la gauche"
        );
    }

    #[test]
    fn combiner_reprend_reserves_et_avertissements() {
        let p = Profil::nouveau("t", "g", "d", crate::profil::Mode::Miroir);
        let mut g = ResultatScan::default();
        g.reserves.push("x.syncrust.tmp".into());
        g.avertissements.push("avert gauche".into());
        let mut d = ResultatScan::default();
        d.avertissements.push("avert droite".into());
        let (_, _, avert) = combiner_scans(&p, g, d);
        assert_eq!(
            avert,
            vec![
                "élément au nom réservé ignoré : x.syncrust.tmp (côté gauche)".to_string(),
                "avert gauche".to_string(),
                "avert droite".to_string(),
            ]
        );
    }

    #[test]
    fn decision_attributs_fichiers() {
        let mut r = Attributs {
            ignorer_temporaires: false,
            ..Attributs::default()
        };
        assert!(!ignorer_selon_attributs(ATTRIBUT_TEMPORAIRE, false, &r));
        r.ignorer_temporaires = true;
        assert!(ignorer_selon_attributs(ATTRIBUT_TEMPORAIRE, false, &r));
        assert!(!ignorer_selon_attributs(0, false, &r));
        // Système : seulement si la règle est active.
        assert!(!ignorer_selon_attributs(ATTRIBUT_SYSTEME, false, &r));
        r.ignorer_systeme = true;
        assert!(ignorer_selon_attributs(ATTRIBUT_SYSTEME, false, &r));
        // Un fichier caché reste retenu (la règle des cachés ne vise que les dossiers).
        assert!(!ignorer_selon_attributs(ATTRIBUT_CACHE, false, &r));
    }

    #[test]
    fn decision_attributs_dossiers() {
        let mut r = Attributs::default();
        assert!(!ignorer_selon_attributs(ATTRIBUT_CACHE, true, &r));
        assert!(!ignorer_selon_attributs(ATTRIBUT_SYSTEME, true, &r));
        r.ignorer_dossiers_caches = true;
        assert!(ignorer_selon_attributs(ATTRIBUT_CACHE, true, &r));
        assert!(!ignorer_selon_attributs(ATTRIBUT_SYSTEME, true, &r));
        r.ignorer_dossiers_systeme = true;
        assert!(ignorer_selon_attributs(ATTRIBUT_SYSTEME, true, &r));
        // Les règles de fichiers ne s'appliquent pas aux dossiers.
        let t = Attributs::default();
        assert!(!ignorer_selon_attributs(ATTRIBUT_TEMPORAIRE, true, &t));
    }
}
