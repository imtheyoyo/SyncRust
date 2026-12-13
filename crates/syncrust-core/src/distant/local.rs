//! Côté local vu comme un emplacement (lot B, `docs/PLAN_v0.4.md` §5.2), quand
//! l'autre côté du profil est distant.
//!
//! Mêmes garanties qu'`executer.rs` (chemin disque → disque v0.3, qui ne passe
//! pas par ici) :
//!
//! - écriture dans un temporaire voisin `<nom>.syncrust.tmp`, date posée sur le
//!   temporaire, puis renommage ; le fichier final n'est jamais tronqué ;
//! - version (`OptionsEcriture::version`) déplacée **après** le temporaire
//!   complet et avant le renommage, remise en place si le renommage échoue ;
//! - refus d'écrire, de renommer ou de supprimer à travers un lien
//!   (`verifier_chemin_sans_lien`) ;
//! - destination en lecture seule : lecture seule retirée pour le renommage,
//!   rétablie s'il échoue ; suppression retentée après l'avoir retirée ;
//! - noms invalides sous Windows refusés par fichier, sans aucune création
//!   ([`nom_invalide_windows`]) ;
//! - lecture des sources par [`LecteurSource`] (verrous, instantanés VSS) si
//!   l'emplacement en a un ([`EmplacementLocal::avec_lecteur`]) ; la date
//!   renvoyée par [`Emplacement::lister_dossier`] est celle du fichier lu
//!   (instantané compris), et une lecture de secours dans un instantané plus
//!   ancien que le fichier listé est refusée (jamais une date plus récente que
//!   le contenu copié) ;
//! - reprise d'un temporaire d'une exécution précédente si elle est autorisée
//!   et que la fin du temporaire correspond à la source (contrôle de
//!   recouvrement sur au plus 1 Mio) ; un transfert coupé par la source garde
//!   son temporaire (l'exécuteur le supprime si aucune reprise n'est prévue).
//!
//! [`Emplacement::lister`] reprend le scan disque v0.3 (`scan::scanner_avec`)
//! sur la racine de lecture, et y ajoute les mises de côté
//! `X.ancien.syncrust.tmp` d'une exécution interrompue (vues comme `X` si `X`
//! est absent, à restaurer par [`Emplacement::restaurer_mises_de_cote`]).

use crate::distant::memoire::{SUFFIXE_MISE_DE_COTE, SUFFIXE_TEMPORAIRE};
use crate::distant::CoteProfil;
use crate::emplacement::{
    Capacites, Ecriture, ElementDistant, Emplacement, ErreurEmplacement, MetaSource, NatureElement,
    OptionsEcriture, Source,
};
use crate::erreur::Result;
use crate::executer::verifier_chemin_sans_lien;
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::profil::{Attributs, Liens, Profil, Verrous};
use crate::scan::{cle, joindre, scanner_avec, Entree, OptionsScan, ResultatScan};
use crate::verrous::{LecteurSource, Niveau, OrigineLecture};
use crate::versions;
use crate::vss::Instantanes;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Taille maximale comparée lors du contrôle de recouvrement d'une reprise.
const RECOUVREMENT_MAX: u64 = 1024 * 1024;

/// Options du scan d'un côté local (copie des réglages du profil).
#[derive(Debug, Clone, Default)]
pub struct ConfigScanLocal {
    pub attributs: Attributs,
    pub liens: Liens,
    /// Le côté est versionné (un `$SRV$` y est un dossier de SyncRust).
    pub versionne: bool,
    /// Le côté reçoit les écritures : un lien n'y est jamais suivi (comme le
    /// scan v0.3 de la droite).
    pub destination: bool,
    /// Confinement des liens suivis (serveur MCP).
    pub confinement: Option<PathBuf>,
}

impl ConfigScanLocal {
    /// Réglages du côté `cote` du profil, comme le scan v0.3 du moteur.
    pub fn depuis_profil(p: &Profil, cote: CoteProfil, confinement: Option<&Path>) -> Self {
        ConfigScanLocal {
            attributs: p.attributs.clone(),
            liens: p.liens.clone(),
            versionne: match cote {
                CoteProfil::Gauche => p.versions.gauche,
                CoteProfil::Droite => p.versions.droite,
            },
            destination: cote == CoteProfil::Droite,
            confinement: confinement.map(Path::to_path_buf),
        }
    }
}

/// Dossier local d'un profil dont l'autre côté est distant.
pub struct EmplacementLocal<'a> {
    /// Racine vivante (écritures, suppressions, structure).
    pub racine: PathBuf,
    /// Racine de lecture (racine vivante, ou celle d'un instantané VSS).
    pub racine_lecture: PathBuf,
    scan: ConfigScanLocal,
    lecteur: Option<LecteurSource<'a>>,
}

impl std::fmt::Debug for EmplacementLocal<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmplacementLocal")
            .field("racine", &self.racine)
            .field("racine_lecture", &self.racine_lecture)
            .field("scan", &self.scan)
            .field("lecteur", &self.lecteur.is_some())
            .finish()
    }
}

impl EmplacementLocal<'static> {
    /// Emplacement sans lecteur de sources (lecture directe) et avec les
    /// réglages de scan par défaut.
    pub fn nouveau(racine: PathBuf, racine_lecture: PathBuf) -> EmplacementLocal<'static> {
        EmplacementLocal {
            racine,
            racine_lecture,
            scan: ConfigScanLocal::default(),
            lecteur: None,
        }
    }
}

impl<'a> EmplacementLocal<'a> {
    /// Réglages du scan ([`ConfigScanLocal::depuis_profil`]).
    pub fn avec_scan(mut self, scan: ConfigScanLocal) -> Self {
        self.scan = scan;
        self
    }

    /// Lit les sources par un [`LecteurSource`] (verrous, instantanés VSS,
    /// privilège de sauvegarde), comme l'exécuteur v0.3.
    pub fn avec_lecteur<'b>(
        self,
        verrous: &'b Verrous,
        instantanes: &'b Instantanes,
    ) -> EmplacementLocal<'b> {
        EmplacementLocal {
            racine: self.racine,
            racine_lecture: self.racine_lecture,
            scan: self.scan,
            lecteur: Some(LecteurSource::nouveau(verrous, instantanes)),
        }
    }

    fn chemin(&self, relatif: &str) -> PathBuf {
        joindre(&self.racine, relatif)
    }

    fn chemin_lecture(&self, relatif: &str) -> PathBuf {
        joindre(&self.racine_lecture, relatif)
    }

    fn sans_lien(&self, cible: &Path) -> std::result::Result<(), ErreurEmplacement> {
        verifier_chemin_sans_lien(&self.racine, cible).map_err(ErreurEmplacement::simple)
    }

    /// Métadonnées « listées » d'un élément : celles de la racine de lecture
    /// (instantané) si l'élément y existe avec la même nature, sinon celles de
    /// la racine vivante.
    fn meta_listee(&self, relatif: &str, vivante: &fs::Metadata) -> fs::Metadata {
        if self.racine_lecture != self.racine {
            if let Ok(m) = fs::symlink_metadata(self.chemin_lecture(relatif)) {
                if m.file_type() == vivante.file_type() {
                    return m;
                }
            }
        }
        vivante.clone()
    }

    /// Ajoute au scan les mises de côté `X.ancien.syncrust.tmp` (exécution
    /// interrompue) : `X` absent, la mise de côté le représente.
    fn chercher_mises_de_cote(&self, filtre: &Filtre, r: &mut ResultatScan) {
        let mut dossiers: Vec<String> = vec![String::new()];
        dossiers.extend(
            r.entrees
                .values()
                .filter(|e| e.est_dossier && e.lien.is_none())
                .map(|e| e.chemin_relatif.clone()),
        );
        for d in dossiers {
            let Ok(lecture) = fs::read_dir(self.chemin_lecture(&d)) else {
                continue;
            };
            for element in lecture.flatten() {
                let nom = element.file_name().to_string_lossy().into_owned();
                let Some(x) = retirer_suffixe(&nom, SUFFIXE_MISE_DE_COTE) else {
                    continue;
                };
                let Ok(m) = element.metadata() else { continue };
                if !m.is_file() {
                    continue;
                }
                let relatif = joindre_relatif(&d, &nom);
                let relatif_x = joindre_relatif(&d, x);
                r.mises_de_cote.push(relatif.clone());
                let k = cle(&relatif_x);
                if r.entrees.contains_key(&k) || !filtre.retenir(&relatif_x, false) {
                    continue;
                }
                r.entrees.insert(
                    k,
                    Entree {
                        chemin_relatif: relatif_x,
                        est_dossier: false,
                        taille: m.len(),
                        mtime: secondes_meta(&m),
                        lecture_seule: m.permissions().readonly(),
                        ..Default::default()
                    },
                );
                r.avertissements.push(format!(
                    "mise de côté d'une exécution interrompue : {relatif} (restaurée à la prochaine \
                     exécution réelle)"
                ));
            }
        }
    }

    /// Copie `source` dans le temporaire `tmp` à partir de `depart`. Renvoie
    /// la taille finale. Une erreur de lecture de la source après au moins un
    /// octet reçu garde le temporaire (`garder = true`).
    fn remplir_temporaire(
        tmp: &Path,
        source: &mut dyn Source,
        depart: u64,
    ) -> std::result::Result<u64, (String, bool)> {
        let mut sortie = if depart > 0 {
            fs::OpenOptions::new()
                .append(true)
                .open(tmp)
                .map_err(|e| (format!("temporaire {} : {e}", tmp.display()), false))?
        } else {
            fs::File::create(tmp)
                .map_err(|e| (format!("temporaire {} : {e}", tmp.display()), false))?
        };
        source
            .repositionner(depart)
            .map_err(|e| (format!("lecture de la source : {e}"), depart > 0))?;
        let mut total = depart;
        let mut tampon = vec![0u8; 64 * 1024];
        loop {
            let n = match source.read(&mut tampon) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err((format!("lecture de la source : {e}"), total > 0)),
            };
            sortie
                .write_all(&tampon[..n])
                .map_err(|e| (format!("écriture de {} : {e}", tmp.display()), false))?;
            total += n as u64;
        }
        sortie
            .flush()
            .map_err(|e| (format!("écriture de {} : {e}", tmp.display()), false))?;
        Ok(total)
    }

    /// Position de reprise d'un temporaire existant (0 : recommencer).
    fn position_reprise(tmp: &Path, source: &mut dyn Source, meta: &MetaSource) -> u64 {
        let Ok(m) = fs::symlink_metadata(tmp) else {
            return 0;
        };
        let n = m.len();
        if !m.is_file() || n == 0 || n >= meta.taille {
            return 0;
        }
        let k = n.min(RECOUVREMENT_MAX);
        let mut attendu = vec![0u8; k as usize];
        let mut present = vec![0u8; k as usize];
        let lu_source = source
            .repositionner(n - k)
            .and_then(|_| source.read_exact(&mut attendu));
        let lu_tmp = fs::File::open(tmp).and_then(|mut f| {
            f.seek(SeekFrom::Start(n - k))?;
            f.read_exact(&mut present)
        });
        if lu_source.is_ok() && lu_tmp.is_ok() && attendu == present {
            n
        } else {
            0
        }
    }

    fn vider_messages(&self, j: &mut Journal) {
        if let Some(l) = &self.lecteur {
            for m in l.vider_messages() {
                match m.niveau {
                    Niveau::Info => j.info(&m.texte),
                    Niveau::Avertissement => j.avertissement(&m.texte),
                }
            }
        }
    }
}

/// Raison pour laquelle un nom (un composant de chemin) est invalide sous
/// Windows : nom réservé (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`,
/// `LPT1`-`LPT9`, avec ou sans extension), caractère `<>:"|?*` ou de contrôle,
/// point ou espace final. `None` : nom valide.
pub fn nom_invalide_windows(nom: &str) -> Option<String> {
    if nom.is_empty() || nom == "." || nom == ".." {
        return Some("nom vide ou relatif".into());
    }
    if let Some(c) = nom.chars().find(|c| {
        matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/') || c.is_control()
    }) {
        return Some(format!("caractère interdit {c:?}"));
    }
    if nom.ends_with('.') || nom.ends_with(' ') {
        return Some("point ou espace final".into());
    }
    let base = nom
        .split('.')
        .next()
        .unwrap_or(nom)
        .trim_end()
        .to_ascii_uppercase();
    let reserve = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && matches!(base.as_bytes()[3], b'1'..=b'9'));
    if reserve {
        return Some(format!("nom réservé {base}"));
    }
    None
}

/// Refuse un chemin relatif dont un composant est invalide sous Windows.
fn verifier_noms(chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
    for composant in chemin.split('/').filter(|c| !c.is_empty()) {
        if let Some(raison) = nom_invalide_windows(composant) {
            return Err(ErreurEmplacement::simple(format!(
                "nom invalide sous Windows ({raison}) : {chemin}"
            )));
        }
    }
    Ok(())
}

fn retirer_suffixe<'n>(nom: &'n str, suffixe: &str) -> Option<&'n str> {
    let n = nom.len().checked_sub(suffixe.len())?;
    (n > 0 && nom.is_char_boundary(n) && nom[n..].eq_ignore_ascii_case(suffixe)).then(|| &nom[..n])
}

fn joindre_relatif(dossier: &str, nom: &str) -> String {
    if dossier.is_empty() {
        nom.to_string()
    } else {
        format!("{dossier}/{nom}")
    }
}

fn parent_relatif(chemin: &str) -> &str {
    chemin.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Date de modification en secondes Unix (même règle que le scan v0.3).
fn secondes_meta(m: &fs::Metadata) -> i64 {
    m.modified().map(secondes).unwrap_or(0)
}

fn secondes(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// Retire la lecture seule d'un élément ; renvoie ses anciennes permissions
/// s'il a été modifié (même règle qu'`executer.rs`).
fn rendre_modifiable(chemin: &Path) -> io::Result<Option<fs::Permissions>> {
    let ancien = fs::metadata(chemin)?.permissions();
    let mut nouveau = ancien.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if ancien.mode() & 0o200 != 0 {
            return Ok(None);
        }
        nouveau.set_mode(ancien.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        if !ancien.readonly() {
            return Ok(None);
        }
        #[allow(clippy::permissions_set_readonly_false)]
        nouveau.set_readonly(false);
    }
    fs::set_permissions(chemin, nouveau)?;
    Ok(Some(ancien))
}

/// Supprime un fichier ; un refus sur un fichier en lecture seule est retenté
/// après avoir retiré la lecture seule.
fn supprimer_fichier(cible: &Path) -> io::Result<()> {
    match fs::remove_file(cible) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => match rendre_modifiable(cible) {
            Ok(Some(ancien)) => fs::remove_file(cible).inspect_err(|_| {
                let _ = fs::set_permissions(cible, ancien);
            }),
            _ => Err(e),
        },
        autre => autre,
    }
}

/// Supprime un temporaire (lecture seule retirée au besoin).
fn supprimer_temporaire(tmp: &Path) {
    let _ = rendre_modifiable(tmp);
    let _ = fs::remove_file(tmp);
}

/// Cache (attribut Windows) chaque dossier `$SRV$` du chemin relatif `dossier`.
fn masquer_versions(racine: &Path, dossier: &str) {
    let mut courant = racine.to_path_buf();
    for c in dossier.split('/').filter(|c| !c.is_empty()) {
        courant.push(c);
        if versions::est_dossier_versions(c) {
            let _ = versions::masquer_dossier(&courant);
        }
    }
}

impl Emplacement for EmplacementLocal<'_> {
    fn description(&self) -> String {
        self.racine.display().to_string()
    }

    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan> {
        let options = OptionsScan {
            filtre,
            attributs: &self.scan.attributs,
            liens: &self.scan.liens,
            securite: None,
            versionne: self.scan.versionne,
            confinement: self.scan.confinement.as_deref(),
            cote_destination: self.scan.destination,
        };
        let mut r = scanner_avec(&self.racine_lecture, &options)?;
        if self.racine_lecture.is_dir() {
            self.chercher_mises_de_cote(filtre, &mut r);
        }
        Ok(r)
    }

    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        verifier_noms(chemin)?;
        let cible = self.chemin(chemin);
        self.sans_lien(&cible)?;
        fs::create_dir_all(&cible)
            .map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", cible.display())))?;
        masquer_versions(&self.racine, chemin);
        Ok(())
    }

    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        let erreur = |m: String| ErreurEmplacement::simple(m);
        if chemin.is_empty() {
            return Err(erreur("chemin vide".into()));
        }
        verifier_noms(chemin)?;
        let dst = self.chemin(chemin);
        self.sans_lien(&dst)?;
        let version = options.version.as_deref().map(|v| (v, self.chemin(v)));
        if let Some((_, v)) = &version {
            self.sans_lien(v)?;
        }
        if let Ok(m) = fs::symlink_metadata(&dst) {
            if !m.is_file() {
                return Err(erreur(format!(
                    "{} existe et n'est pas un fichier",
                    dst.display()
                )));
            }
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| erreur(format!("{} : {e}", parent.display())))?;
        }
        let tmp = joindre(&self.racine, &format!("{chemin}{SUFFIXE_TEMPORAIRE}"));
        // Un temporaire qui serait un lien n'est jamais suivi : il est supprimé ;
        // un dossier à cet emplacement bloque l'écriture.
        if let Ok(m) = fs::symlink_metadata(&tmp) {
            if m.file_type().is_symlink() {
                fs::remove_file(&tmp)
                    .or_else(|_| fs::remove_dir(&tmp))
                    .map_err(|e| {
                        erreur(format!(
                            "temporaire {} est un lien impossible à supprimer : {e}",
                            tmp.display()
                        ))
                    })?;
            } else if m.is_dir() {
                return Err(erreur(format!(
                    "temporaire {} est un dossier",
                    tmp.display()
                )));
            } else {
                // Un reste en lecture seule empêcherait de l'écrire.
                let _ = rendre_modifiable(&tmp);
            }
        }
        // 1. Temporaire, repris d'une exécution précédente si c'est autorisé.
        let depart = if options.reprise_autorisee {
            Self::position_reprise(&tmp, source, meta)
        } else {
            0
        };
        let octets = match Self::remplir_temporaire(&tmp, source, depart) {
            Ok(n) => n,
            Err((message, garder)) => {
                if !garder {
                    supprimer_temporaire(&tmp);
                }
                return Err(erreur(message));
            }
        };
        let resultat = (|| {
            // 2. Date du contenu lu, posée sur le temporaire.
            fs::OpenOptions::new()
                .write(true)
                .open(&tmp)
                .and_then(|f| f.set_modified(meta.mtime))
                .map_err(|e| erreur(format!("date de {} : {e}", tmp.display())))?;
            // 3. Version de l'ancien contenu, après le temporaire complet.
            let mut version_creee = None;
            if let Some((relatif, v)) = &version {
                if fs::symlink_metadata(&dst).is_ok_and(|m| m.is_file()) {
                    if fs::symlink_metadata(v).is_ok() {
                        return Err(erreur(format!(
                            "version {} déjà présente (jamais d'écrasement)",
                            v.display()
                        )));
                    }
                    if let Some(parent) = v.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| erreur(format!("{} : {e}", parent.display())))?;
                    }
                    masquer_versions(&self.racine, parent_relatif(relatif));
                    fs::rename(&dst, v)
                        .map_err(|e| erreur(format!("mise en version impossible : {e}")))?;
                    version_creee = Some(v.clone());
                }
            }
            // 4. Renommage final ; une destination en lecture seule ne peut pas
            // être remplacée sous Windows : la lecture seule est retirée.
            let permissions = match fs::symlink_metadata(&dst) {
                Ok(m) if m.is_file() => rendre_modifiable(&dst).ok().flatten(),
                _ => None,
            };
            if let Err(e) = fs::rename(&tmp, &dst) {
                if let Some(p) = permissions {
                    let _ = fs::set_permissions(&dst, p);
                }
                if let Some(v) = &version_creee {
                    if let Err(e2) = fs::rename(v, &dst) {
                        return Err(erreur(format!(
                            "{e} ; remise en place impossible, l'ancien contenu reste dans {} \
                             ({e2})",
                            v.display()
                        )));
                    }
                }
                return Err(erreur(format!("{} : {e}", dst.display())));
            }
            Ok(version_creee)
        })();
        match resultat {
            Ok(version) => Ok(Ecriture {
                octets,
                version,
                repris_depuis: depart,
                reconnexions: 0,
                date_posee: true,
            }),
            Err(e) => {
                supprimer_temporaire(&tmp);
                Err(e)
            }
        }
    }

    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        let cible = self.chemin(chemin);
        let meta = fs::symlink_metadata(&cible)
            .map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", cible.display())))?;
        // Un lien se supprime seul (jamais sa cible) : seuls ses parents sont
        // contrôlés.
        if meta.file_type().is_symlink() {
            self.sans_lien(&self.chemin(parent_relatif(chemin)))?;
            return crate::liens::supprimer_lien(&cible)
                .map(|_| None)
                .map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", cible.display())));
        }
        self.sans_lien(&cible)?;
        let res = if meta.is_dir() {
            fs::remove_dir(&cible)
        } else if est_dossier {
            return Err(ErreurEmplacement::simple(format!(
                "{} n'est pas un dossier",
                cible.display()
            )));
        } else {
            supprimer_fichier(&cible)
        };
        res.map(|_| None)
            .map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", cible.display())))
    }

    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String> {
        self.vider_messages(journal);
        Ok(())
    }

    fn abandonner(&mut self) {}

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        match fs::symlink_metadata(self.chemin(chemin)) {
            Ok(m) if m.is_dir() => Some(true),
            Ok(m) if m.is_file() => Some(false),
            _ => None,
        }
    }

    fn capacites(&self) -> Capacites {
        Capacites {
            lecture: true,
            dates_exactes: true,
            renommage_ecrasant: true,
            reprise: true,
            versions_internes: false,
        }
    }

    fn lister_dossier(
        &mut self,
        chemin: &str,
    ) -> std::result::Result<Vec<ElementDistant>, ErreurEmplacement> {
        let dossier = self.chemin(chemin);
        let lecture = match fs::read_dir(&dossier) {
            Ok(l) => l,
            Err(e) if chemin.is_empty() && e.kind() == io::ErrorKind::NotFound => {
                return Ok(Vec::new())
            }
            Err(e) => {
                return Err(ErreurEmplacement::simple(format!(
                    "{} : {e}",
                    dossier.display()
                )))
            }
        };
        let mut elements = Vec::new();
        for element in lecture {
            let element = element
                .map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", dossier.display())))?;
            let nom = element.file_name().to_string_lossy().into_owned();
            let Ok(vivante) = fs::symlink_metadata(element.path()) else {
                continue;
            };
            let ft = vivante.file_type();
            let nature = if ft.is_symlink() {
                NatureElement::Lien
            } else if ft.is_dir() {
                NatureElement::Dossier
            } else if ft.is_file() {
                NatureElement::Fichier
            } else {
                NatureElement::Autre
            };
            let m = self.meta_listee(&joindre_relatif(chemin, &nom), &vivante);
            elements.push(ElementDistant {
                nom,
                nature,
                taille: if nature == NatureElement::Fichier {
                    m.len()
                } else {
                    0
                },
                mtime: (nature != NatureElement::Lien).then(|| secondes_meta(&m)),
                date_approx: false,
                date_au_jour: false,
            });
        }
        Ok(elements)
    }

    fn ouvrir_lecture(
        &mut self,
        chemin: &str,
        position: u64,
    ) -> std::result::Result<Box<dyn Source + '_>, ErreurEmplacement> {
        let src = self.chemin_lecture(chemin);
        let erreur = |e: io::Error| ErreurEmplacement::simple(format!("{} : {e}", src.display()));
        let mut fichier = match &self.lecteur {
            Some(l) => {
                let lecture = l.ouvrir(&src).map_err(erreur)?;
                if lecture.origine == OrigineLecture::Instantane {
                    // Lu dans un instantané : son contenu ne doit pas être plus
                    // ancien que le fichier listé (sa date serait posée sur un
                    // contenu plus ancien, et la modification jamais recopiée).
                    let listee = fs::metadata(&src).map(|m| secondes_meta(&m)).unwrap_or(0);
                    if secondes(lecture.mtime) < listee {
                        return Err(ErreurEmplacement::simple(format!(
                            "{} : fichier modifié depuis l'instantané (lecture refusée)",
                            src.display()
                        )));
                    }
                }
                lecture.fichier
            }
            None => fs::File::open(&src).map_err(erreur)?,
        };
        if position > 0 {
            fichier.seek(SeekFrom::Start(position)).map_err(erreur)?;
        }
        Ok(Box::new(fichier))
    }

    fn renommer(&mut self, de: &str, vers: &str) -> std::result::Result<(), ErreurEmplacement> {
        verifier_noms(vers)?;
        let (a, b) = (self.chemin(de), self.chemin(vers));
        self.sans_lien(&a)?;
        self.sans_lien(&b)?;
        if fs::symlink_metadata(&b).is_ok() {
            return Err(ErreurEmplacement::simple(format!(
                "{} existe déjà : renommage refusé (jamais d'écrasement)",
                b.display()
            )));
        }
        fs::rename(&a, &b).map_err(|e| ErreurEmplacement::simple(format!("{} : {e}", a.display())))
    }

    fn poser_date(
        &mut self,
        chemin: &str,
        mtime: SystemTime,
    ) -> std::result::Result<bool, ErreurEmplacement> {
        let cible = self.chemin(chemin);
        self.sans_lien(&cible)?;
        let erreur = |e: io::Error| ErreurEmplacement::simple(format!("{} : {e}", cible.display()));
        let ancien = rendre_modifiable(&cible).map_err(erreur)?;
        let res = fs::OpenOptions::new()
            .write(true)
            .open(&cible)
            .and_then(|f| f.set_modified(mtime));
        if let Some(p) = ancien {
            let _ = fs::set_permissions(&cible, p);
        }
        res.map(|_| true).map_err(erreur)
    }

    fn taille(&mut self, chemin: &str) -> std::result::Result<Option<u64>, ErreurEmplacement> {
        let cible = self.chemin(chemin);
        match fs::symlink_metadata(&cible) {
            Ok(m) if m.is_file() => Ok(Some(m.len())),
            Ok(_) => Err(ErreurEmplacement::simple(format!(
                "{} n'est pas un fichier",
                cible.display()
            ))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ErreurEmplacement::simple(format!(
                "{} : {e}",
                cible.display()
            ))),
        }
    }

    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        let mut messages = Vec::new();
        for m in chemins {
            let Some(x) = retirer_suffixe(m, SUFFIXE_MISE_DE_COTE) else {
                continue;
            };
            let (pm, px) = (self.chemin(m), self.chemin(x));
            let message = if let Err(e) = self.sans_lien(&pm).and_then(|_| self.sans_lien(&px)) {
                format!("restauration de {x} impossible : {e}")
            } else if fs::symlink_metadata(&px).is_ok() {
                match supprimer_fichier(&pm) {
                    Ok(()) => format!("reste d'une exécution interrompue supprimé : {m}"),
                    Err(e) => format!("reste d'une exécution interrompue non supprimé : {m} ({e})"),
                }
            } else {
                match fs::rename(&pm, &px) {
                    Ok(()) => format!("ancien contenu de {x} restauré (exécution interrompue)"),
                    Err(e) => format!("restauration de {x} impossible : {e}"),
                }
            };
            j.avertissement(&message);
            messages.push(message);
        }
        messages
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
        e: &mut EmplacementLocal,
        chemin: &str,
        contenu: &[u8],
        options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        e.ecrire_fichier(
            chemin,
            &mut Cursor::new(contenu.to_vec()),
            &meta(contenu.len()),
            options,
        )
    }

    #[test]
    fn noms_invalides_sous_windows() {
        for nom in [
            "CON", "con.txt", "Lpt9.log", "COM1", "aux", "a:b", "a?", "a*", "x.", "x ", "a|b",
            "a\"b", "<a>",
        ] {
            assert!(nom_invalide_windows(nom).is_some(), "{nom}");
        }
        for nom in [
            "CONSOLE", "COM10", "LPT0", "a.txt", "été", ".cache", "COM", "NULL",
        ] {
            assert!(nom_invalide_windows(nom).is_none(), "{nom}");
        }
    }

    #[test]
    fn ecriture_date_version_et_refus() {
        let dir = tempfile::tempdir().unwrap();
        let racine = dir.path().join("r");
        let mut e = EmplacementLocal::nouveau(racine.clone(), racine.clone());
        let w = ecrire(&mut e, "d/a.txt", b"un", &OptionsEcriture::default()).unwrap();
        assert_eq!(w.octets, 2);
        assert!(w.date_posee);
        assert_eq!(fs::read(racine.join("d/a.txt")).unwrap(), b"un");
        let m = fs::metadata(racine.join("d/a.txt")).unwrap();
        assert_eq!(secondes_meta(&m), T);
        assert!(!racine.join("d/a.txt.syncrust.tmp").exists());
        // Remplacement avec version.
        let opts = OptionsEcriture {
            version: Some("d/$SRV$/a [v].txt".into()),
            ..Default::default()
        };
        let w = ecrire(&mut e, "d/a.txt", b"deux", &opts).unwrap();
        assert!(w.version.is_some());
        assert_eq!(fs::read(racine.join("d/a.txt")).unwrap(), b"deux");
        assert_eq!(fs::read(racine.join("d/$SRV$/a [v].txt")).unwrap(), b"un");
        // Version déjà présente : refus, ancien contenu en place.
        let err = ecrire(&mut e, "d/a.txt", b"trois", &opts).unwrap_err();
        assert!(err.message.contains("déjà présente"), "{err}");
        assert_eq!(fs::read(racine.join("d/a.txt")).unwrap(), b"deux");
        assert!(!racine.join("d/a.txt.syncrust.tmp").exists());
        // Nom invalide : aucune création.
        let err = ecrire(&mut e, "nouveau/CON.txt", b"x", &OptionsEcriture::default()).unwrap_err();
        assert!(err.message.contains("nom invalide"), "{err}");
        assert!(!racine.join("nouveau").exists());
        // Renommer n'écrase jamais.
        fs::write(racine.join("b.txt"), "b").unwrap();
        assert!(e.renommer("d/a.txt", "b.txt").is_err());
        assert_eq!(fs::read(racine.join("b.txt")).unwrap(), b"b");
        e.renommer("b.txt", "c.txt").unwrap();
        assert!(racine.join("c.txt").exists());
        assert_eq!(e.taille("c.txt").unwrap(), Some(1));
        assert_eq!(e.taille("absent").unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn jamais_a_travers_un_lien() {
        let dir = tempfile::tempdir().unwrap();
        let racine = dir.path().join("r");
        let ailleurs = dir.path().join("ailleurs");
        fs::create_dir_all(&racine).unwrap();
        fs::create_dir_all(&ailleurs).unwrap();
        std::os::unix::fs::symlink(&ailleurs, racine.join("lien")).unwrap();
        let mut e = EmplacementLocal::nouveau(racine.clone(), racine.clone());
        assert!(ecrire(&mut e, "lien/a.txt", b"x", &OptionsEcriture::default()).is_err());
        assert!(e.creer_dossier("lien/sous").is_err());
        fs::write(ailleurs.join("f"), "f").unwrap();
        assert!(e.supprimer("lien/f", false).is_err());
        assert!(e.renommer("lien/f", "g").is_err());
        assert_eq!(fs::read_dir(&ailleurs).unwrap().count(), 1);
        // Le lien lui-même est listé comme lien et se supprime seul.
        let l = e.lister_dossier("").unwrap();
        assert_eq!(l[0].nature, NatureElement::Lien);
        e.supprimer("lien", true).unwrap();
        assert!(ailleurs.join("f").exists());
    }

    #[test]
    fn reprise_avec_recouvrement() {
        let dir = tempfile::tempdir().unwrap();
        let racine = dir.path().to_path_buf();
        let mut e = EmplacementLocal::nouveau(racine.clone(), racine.clone());
        let contenu: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let reprise = OptionsEcriture {
            reprise_autorisee: true,
            ..Default::default()
        };
        // Temporaire correct : repris.
        fs::write(racine.join("a.bin.syncrust.tmp"), &contenu[..70_000]).unwrap();
        let w = ecrire(&mut e, "a.bin", &contenu, &reprise).unwrap();
        assert_eq!(w.repris_depuis, 70_000);
        assert_eq!(fs::read(racine.join("a.bin")).unwrap(), contenu);
        // Temporaire faux : recommencé.
        let mut faux = contenu[..70_000].to_vec();
        faux[69_999] ^= 0xff;
        fs::write(racine.join("b.bin.syncrust.tmp"), &faux).unwrap();
        let w = ecrire(&mut e, "b.bin", &contenu, &reprise).unwrap();
        assert_eq!(w.repris_depuis, 0);
        assert_eq!(fs::read(racine.join("b.bin")).unwrap(), contenu);
        // Reprise non autorisée : recommencé.
        fs::write(racine.join("c.bin.syncrust.tmp"), &contenu[..70_000]).unwrap();
        let w = ecrire(&mut e, "c.bin", &contenu, &OptionsEcriture::default()).unwrap();
        assert_eq!(w.repris_depuis, 0);
        assert_eq!(fs::read(racine.join("c.bin")).unwrap(), contenu);
    }

    /// Source coupée : le fichier final est intact, le temporaire gardé.
    #[test]
    fn source_coupee_final_intact() {
        struct Coupee(Cursor<Vec<u8>>, usize);
        impl Read for Coupee {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.position() as usize >= self.1 {
                    return Err(io::Error::new(io::ErrorKind::ConnectionReset, "coupé"));
                }
                let n = buf.len().min(self.1 - self.0.position() as usize);
                self.0.read(&mut buf[..n])
            }
        }
        impl Source for Coupee {
            fn repositionner(&mut self, p: u64) -> io::Result<()> {
                self.0.set_position(p);
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let racine = dir.path().to_path_buf();
        fs::write(racine.join("a.bin"), "ancien").unwrap();
        let mut e = EmplacementLocal::nouveau(racine.clone(), racine.clone());
        let mut src = Coupee(Cursor::new(vec![7u8; 1000]), 300);
        let err = e
            .ecrire_fichier("a.bin", &mut src, &meta(1000), &OptionsEcriture::default())
            .unwrap_err();
        assert!(err.message.contains("lecture de la source"), "{err}");
        assert_eq!(fs::read(racine.join("a.bin")).unwrap(), b"ancien");
        assert_eq!(
            fs::metadata(racine.join("a.bin.syncrust.tmp"))
                .unwrap()
                .len(),
            300
        );
    }

    #[test]
    fn mises_de_cote_listees_et_restaurees() {
        let dir = tempfile::tempdir().unwrap();
        let racine = dir.path().to_path_buf();
        fs::create_dir_all(racine.join("d")).unwrap();
        fs::write(racine.join("d/x.txt.ancien.syncrust.tmp"), "ancien x").unwrap();
        fs::write(racine.join("y.txt"), "y").unwrap();
        fs::write(racine.join("y.txt.ancien.syncrust.tmp"), "reste").unwrap();
        let mut e = EmplacementLocal::nouveau(racine.clone(), racine.clone());
        let filtre = Filtre::nouveau(crate::profil::TypeFiltre::Dos, &[], &[]).unwrap();
        let r = e.lister(&filtre).unwrap();
        let mut mises = r.mises_de_cote.clone();
        mises.sort();
        assert_eq!(
            mises,
            vec!["d/x.txt.ancien.syncrust.tmp", "y.txt.ancien.syncrust.tmp"]
        );
        assert_eq!(r.entrees["d/x.txt"].taille, 8);
        let mut j = Journal::new();
        let m = e.restaurer_mises_de_cote(&mises, &mut j);
        assert_eq!(m.len(), 2);
        assert_eq!(fs::read(racine.join("d/x.txt")).unwrap(), b"ancien x");
        assert_eq!(fs::read(racine.join("y.txt")).unwrap(), b"y");
        assert!(!racine.join("y.txt.ancien.syncrust.tmp").exists());
    }
}
