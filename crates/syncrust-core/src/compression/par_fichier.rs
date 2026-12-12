//! Destination « un `.zip` par fichier » : `x.ext` devient `x.ext.zip`, avec UNE
//! entrée nommée `x.ext`. Les dossiers restent des dossiers.
//!
//! Chaque archive est écrite dans `<nom>.zip.syncrust.tmp`, relue et vérifiée,
//! puis substituée atomiquement à l'ancienne (qui, avec `versions.droite`, est
//! d'abord rangée dans `$SRV$` sous le nom `x.ext [date].zip`). Le scan voit les
//! fichiers `.zip` portant le marqueur SyncRust comme des fichiers ordinaires
//! (nom sans `.zip`, taille et date d'ORIGINE lues dans l'entrée). Les fichiers
//! étrangers de la destination (non `.zip`, ou `.zip` sans marqueur) sont
//! ignorés avec avertissement et ne sont JAMAIS remplacés ni supprimés.

use super::{
    ecrire_entree, lire_infos, relire_entree, EchecEntree, Reglages, MARQUEUR_PAR_FICHIER,
    PREFIXE_PAR_FICHIER,
};
use crate::emplacement::{
    Ecriture, Emplacement, ErreurEmplacement, MetaSource, OptionsEcriture, Source,
};
use crate::erreur::{Erreur, Result};
use crate::executer::verifier_chemin_sans_lien;
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::profil::{Attributs, Profil, Versions};
use crate::scan::{cle, ignorer_selon_attributs, joindre, Entree, ResultatScan};
use crate::versions;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use zip::{ZipArchive, ZipWriter};

/// Suffixe des archives de ce mode.
const SUFFIXE: &str = ".zip";
/// Suffixe des temporaires (ignorés par le scan).
const SUFFIXE_TEMPORAIRE: &str = ".syncrust.tmp";

/// Chemin relatif de l'archive d'un fichier : `sous/x.ext` donne `sous/x.ext.zip`.
pub fn chemin_archive(chemin: &str) -> String {
    format!("{chemin}{SUFFIXE}")
}

/// Destination « un `.zip` par fichier ».
pub(crate) struct ParFichier {
    racine: PathBuf,
    reglages: Reglages,
    versions: Versions,
    attributs: Attributs,
    /// Nature des éléments vus par le dernier `lister` (clé en minuscules).
    connus: BTreeMap<String, bool>,
}

impl ParFichier {
    pub(crate) fn nouveau(p: &Profil, reglages: Reglages) -> Self {
        ParFichier {
            racine: p.droite.clone(),
            reglages,
            versions: p.versions.clone(),
            attributs: p.attributs.clone(),
            connus: BTreeMap::new(),
        }
    }

    fn versionne(&self) -> bool {
        self.versions.droite
    }
}

/// Résumé d'une archive de ce mode : `Ok(Some((taille, mtime)))` si c'est une
/// archive SyncRust d'une seule entrée, `Ok(None)` si elle est étrangère (non
/// ZIP, sans marqueur, ou d'une autre forme).
fn lire_archive_marquee(chemin: &Path) -> io::Result<Option<(u64, i64)>> {
    let f = fs::File::open(chemin)?;
    let Ok(mut archive) = ZipArchive::new(BufReader::new(f)) else {
        return Ok(None);
    };
    if !archive
        .comment()
        .starts_with(PREFIXE_PAR_FICHIER.as_bytes())
        || archive.len() != 1
    {
        return Ok(None);
    }
    let Ok(infos) = lire_infos(&mut archive) else {
        return Ok(None);
    };
    let i = &infos[0];
    if i.est_dossier {
        return Ok(None);
    }
    Ok(Some((i.taille, i.mtime.unwrap_or(0))))
}

/// Attributs Windows bruts (0 ailleurs).
#[cfg(windows)]
fn attributs_bruts(m: &fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes()
}

#[cfg(not(windows))]
fn attributs_bruts(_m: &fs::Metadata) -> u32 {
    0
}

fn mtime_secondes(m: &fs::Metadata) -> i64 {
    m.modified()
        .map(|t| super::horodatage::systemtime_vers_unix(t).0)
        .unwrap_or(0)
}

struct Parcours<'a> {
    filtre: &'a Filtre,
    attributs: &'a Attributs,
    versionne: bool,
    resultat: ResultatScan,
}

impl Parcours<'_> {
    /// Renvoie vrai si au moins un élément DIRECT du dossier a été écarté.
    fn parcourir(&mut self, dossier: &Path, prefixe: &str) -> Result<bool> {
        let mut ecarte = false;
        let lecture = fs::read_dir(dossier).map_err(|e| Erreur::io(dossier, e))?;
        for element in lecture {
            let element = element.map_err(|e| Erreur::io(dossier, e))?;
            let nom = element.file_name().to_string_lossy().into_owned();
            let chemin = element.path();
            let meta = element.metadata().map_err(|e| Erreur::io(&chemin, e))?;
            let relatif = if prefixe.is_empty() {
                nom.clone()
            } else {
                format!("{prefixe}/{nom}")
            };
            // Liens : jamais suivis, jamais écrits ; ils ne sont pas des archives.
            if meta.file_type().is_symlink() {
                self.resultat
                    .avertissements
                    .push(format!("lien ignoré à destination : {relatif}"));
                ecarte = true;
                continue;
            }
            if meta.is_dir() {
                if versions::est_dossier_versions(&nom) {
                    if !self.versionne {
                        self.resultat.reserves.push(relatif);
                    }
                    ecarte = true;
                    continue;
                }
                if !self.filtre.retenir(&relatif, true) {
                    ecarte = true;
                    continue;
                }
                let bruts = attributs_bruts(&meta);
                if ignorer_selon_attributs(bruts, true, self.attributs) {
                    self.resultat.ecartes_attributs.push(cle(&relatif));
                    ecarte = true;
                    continue;
                }
                let k = cle(&relatif);
                self.resultat.entrees.insert(
                    k.clone(),
                    Entree {
                        chemin_relatif: relatif.clone(),
                        est_dossier: true,
                        mtime: mtime_secondes(&meta),
                        attributs: bruts,
                        ..Entree::default()
                    },
                );
                if self.parcourir(&chemin, &relatif)? {
                    if let Some(e) = self.resultat.entrees.get_mut(&k) {
                        e.contient_ecartes = true;
                    }
                }
                continue;
            }
            let minuscule = nom.to_lowercase();
            if minuscule.ends_with(SUFFIXE_TEMPORAIRE) {
                self.resultat.reserves.push(relatif);
                ecarte = true;
                continue;
            }
            let logique = match minuscule.strip_suffix(SUFFIXE) {
                Some(_) => relatif[..relatif.len() - SUFFIXE.len()].to_string(),
                None => {
                    self.resultat.avertissements.push(format!(
                        "fichier étranger à destination ignoré (jamais remplacé ni supprimé) : {relatif}"
                    ));
                    ecarte = true;
                    continue;
                }
            };
            let bruts = attributs_bruts(&meta);
            let resume = match lire_archive_marquee(&chemin) {
                Ok(Some(r)) => r,
                Ok(None) | Err(_) => {
                    self.resultat.avertissements.push(format!(
                        "archive étrangère à destination ignorée (sans marqueur SyncRust, jamais remplacée ni supprimée) : {relatif}"
                    ));
                    ecarte = true;
                    continue;
                }
            };
            if !self.filtre.retenir(&logique, false) {
                ecarte = true;
                continue;
            }
            if ignorer_selon_attributs(bruts, false, self.attributs) {
                self.resultat.ecartes_attributs.push(cle(&logique));
                ecarte = true;
                continue;
            }
            self.resultat.entrees.insert(
                cle(&logique),
                Entree {
                    chemin_relatif: logique,
                    est_dossier: false,
                    taille: resume.0,
                    mtime: resume.1,
                    attributs: bruts,
                    lecture_seule: meta.permissions().readonly(),
                    ..Entree::default()
                },
            );
        }
        Ok(ecarte)
    }
}

/// Supprime un fichier, en retirant la lecture seule si elle bloque.
fn supprimer_fichier(chemin: &Path) -> io::Result<()> {
    match fs::remove_file(chemin) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            rendre_modifiable(chemin)?;
            fs::remove_file(chemin)
        }
        autre => autre,
    }
}

#[allow(clippy::permissions_set_readonly_false)]
fn rendre_modifiable(chemin: &Path) -> io::Result<()> {
    let mut p = fs::metadata(chemin)?.permissions();
    if p.readonly() {
        p.set_readonly(false);
        fs::set_permissions(chemin, p)?;
    }
    Ok(())
}

/// Un dossier ne contenant que des dossiers de versions (directement ou non) ?
fn ne_contient_que_versions(dossier: &Path) -> bool {
    let Ok(lecture) = fs::read_dir(dossier) else {
        return false;
    };
    let mut trouve = false;
    for e in lecture {
        let Ok(e) = e else { return false };
        let est_dossier = e.file_type().is_ok_and(|t| t.is_dir());
        let versions = versions::est_dossier_versions(&e.file_name().to_string_lossy());
        if est_dossier && (versions || ne_contient_que_versions(&e.path())) {
            trouve = true;
        } else {
            return false;
        }
    }
    trouve
}

impl Emplacement for ParFichier {
    fn description(&self) -> String {
        format!(
            "archives ZIP, une par fichier ({}) dans {}",
            self.reglages.description(),
            self.racine.display()
        )
    }

    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan> {
        self.connus.clear();
        let mut p = Parcours {
            filtre,
            attributs: &self.attributs,
            versionne: self.versionne(),
            resultat: ResultatScan::default(),
        };
        if self.racine.is_dir() {
            p.parcourir(&self.racine, "")?;
        }
        let resultat = p.resultat;
        for (k, e) in &resultat.entrees {
            self.connus.insert(k.clone(), e.est_dossier);
        }
        Ok(resultat)
    }

    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        // Corps v0.3 inchangé (messages en `String`), converti à la sortie.
        let resultat: std::result::Result<(), String> = (|| {
            if !super::nom_valide(chemin) {
                return Err(format!("nom de dossier invalide : {chemin}"));
            }
            let dossier = joindre(&self.racine, chemin);
            verifier_chemin_sans_lien(&self.racine, &dossier)?;
            fs::create_dir_all(&dossier).map_err(|e| e.to_string())
        })();
        resultat.map_err(ErreurEmplacement::from)
    }

    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        _options: &OptionsEcriture,
    ) -> std::result::Result<Ecriture, ErreurEmplacement> {
        // Corps v0.3 inchangé (messages en `String`), converti à la sortie.
        let resultat: std::result::Result<Ecriture, String> = (|| {
            if !super::nom_valide(chemin) || chemin.ends_with('/') {
                return Err(format!("nom de fichier invalide : {chemin}"));
            }
            let base = chemin.rsplit('/').next().unwrap_or(chemin);
            let relatif_zip = chemin_archive(chemin);
            let dst = joindre(&self.racine, &relatif_zip);
            verifier_chemin_sans_lien(&self.racine, &dst)?;
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            // Une archive existante n'est remplacée que si elle porte le marqueur.
            let existe = match fs::symlink_metadata(&dst) {
                Ok(m) if m.is_file() => {
                    match lire_archive_marquee(&dst) {
                        Ok(Some(_)) => {}
                        _ => {
                            return Err(format!(
                                "{relatif_zip} existe et n'est pas une archive SyncRust : elle n'est jamais remplacée"
                            ))
                        }
                    }
                    true
                }
                Ok(_) => {
                    return Err(format!(
                        "{relatif_zip} existe et n'est pas un fichier ordinaire : rien n'est écrit"
                    ))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.to_string()),
            };

            let mut nom_tmp = dst.file_name().unwrap_or_default().to_os_string();
            nom_tmp.push(SUFFIXE_TEMPORAIRE);
            let tmp = dst.with_file_name(nom_tmp);
            let resultat = self.ecrire_et_remplacer(&tmp, &dst, chemin, base, existe, source, meta);
            if resultat.is_err() {
                let _ = rendre_modifiable(&tmp);
                let _ = fs::remove_file(&tmp);
            }
            resultat
        })();
        resultat.map_err(ErreurEmplacement::from)
    }

    fn supprimer(
        &mut self,
        chemin: &str,
        est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        // Corps v0.3 inchangé (messages en `String`), converti à la sortie.
        let resultat: std::result::Result<Option<PathBuf>, String> = (|| {
            if !super::nom_valide(chemin) {
                return Err(format!("nom invalide : {chemin}"));
            }
            let cible = joindre(&self.racine, chemin);
            let est_dossier = est_dossier
                || fs::symlink_metadata(&cible)
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
            if est_dossier {
                verifier_chemin_sans_lien(&self.racine, &cible)?;
                if ne_contient_que_versions(&cible) {
                    return Ok(None);
                }
                return match fs::remove_dir(&cible) {
                    Ok(()) => Ok(None),
                    // Contenu écarté ou étranger : le dossier est conservé, sans erreur.
                    Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(None),
                    Err(e) => Err(e.to_string()),
                };
            }
            let relatif_zip = chemin_archive(chemin);
            let zip = joindre(&self.racine, &relatif_zip);
            let versionne =
                versions::doit_versionner(&self.versions, self.versionne(), false, chemin);
            verifier_chemin_sans_lien(&self.racine, &zip)?;
            match lire_archive_marquee(&zip) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(format!(
                        "{relatif_zip} n'est pas une archive SyncRust : elle n'est jamais supprimée"
                    ))
                }
                Err(e) => return Err(e.to_string()),
            }
            if versionne {
                let (v, _) = versions::creer_version_avec_detail(
                    &self.racine,
                    &relatif_zip,
                    &self.versions,
                    versions::maintenant_local(),
                )
                .map_err(|e| e.to_string())?;
                return Ok(Some(v));
            }
            supprimer_fichier(&zip).map_err(|e| e.to_string())?;
            Ok(None)
        })();
        resultat.map_err(ErreurEmplacement::from)
    }

    fn finaliser(&mut self, _journal: &mut Journal) -> std::result::Result<(), String> {
        // Chaque archive est déjà en place : rien à terminer.
        Ok(())
    }

    fn abandonner(&mut self) {
        // Les archives déjà remplacées le sont complètement ; les temporaires
        // sont supprimés par `ecrire_fichier` en cas d'échec.
    }

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        self.connus.get(&cle(chemin)).copied()
    }
}

impl ParFichier {
    /// Écrit le temporaire, le vérifie, range l'ancienne archive dans `$SRV$` si
    /// demandé, puis le substitue à `dst` par renommage. Le temporaire est
    /// supprimé par l'appelant en cas d'échec ; l'ancienne archive est alors
    /// restée (ou remise) à sa place.
    #[allow(clippy::too_many_arguments)]
    fn ecrire_et_remplacer(
        &self,
        tmp: &Path,
        dst: &Path,
        chemin: &str,
        base: &str,
        existe: bool,
        source: &mut dyn io::Read,
        meta: &MetaSource,
    ) -> std::result::Result<Ecriture, String> {
        // Un reste d'une exécution interrompue est supprimé sans être suivi.
        match fs::symlink_metadata(tmp) {
            Ok(m) if m.is_dir() => {
                return Err(format!("le temporaire {} est un dossier", tmp.display()))
            }
            Ok(_) => {
                let _ = rendre_modifiable(tmp);
                fs::remove_file(tmp).map_err(|e| {
                    format!("temporaire {} impossible à supprimer : {e}", tmp.display())
                })?;
            }
            Err(_) => {}
        }
        let fichier = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)
            .map_err(|e| format!("création de {} impossible : {e}", tmp.display()))?;
        let mut zw = ZipWriter::new(BufWriter::with_capacity(256 * 1024, fichier));
        let ecrit = match ecrire_entree(&mut zw, &self.reglages, base, source, meta) {
            Ok(e) => e,
            Err(EchecEntree::Entree(m)) | Err(EchecEntree::Fatal(m)) => return Err(m),
        };
        zw.set_comment(MARQUEUR_PAR_FICHIER)
            .map_err(|e| e.to_string())?;
        let mut sortie = zw.finish().map_err(|e| e.to_string())?;
        sortie.flush().map_err(|e| e.to_string())?;
        let fichier = sortie.into_inner().map_err(|e| e.to_string())?;
        fichier.sync_all().map_err(|e| e.to_string())?;
        drop(fichier);

        // Relecture : une seule entrée, bonne taille ; avec `copie.verifier`,
        // contenu relu, déchiffré et comparé.
        self.verifier(tmp, base, &ecrit)?;

        let version = if existe
            && versions::doit_versionner(&self.versions, self.versionne(), true, chemin)
        {
            let (v, _) = versions::creer_version_avec_detail(
                &self.racine,
                &chemin_archive(chemin),
                &self.versions,
                versions::maintenant_local(),
            )
            .map_err(|e| format!("mise en version impossible : {e}"))?;
            Some(v)
        } else {
            None
        };
        if existe && version.is_none() {
            // Windows : une destination en lecture seule ne peut pas être remplacée.
            let _ = rendre_modifiable(dst);
        }
        if let Err(e) = fs::rename(tmp, dst) {
            if let Some(v) = &version {
                if let Err(e2) = fs::rename(v, dst) {
                    return Err(format!(
                        "{e} ; remise en place impossible, l'ancien contenu reste dans {} ({e2})",
                        v.display()
                    ));
                }
            }
            return Err(e.to_string());
        }
        Ok(Ecriture {
            octets: ecrit.octets,
            version,
            // La date de la source est celle de l'entrée de l'archive.
            date_posee: true,
            ..Ecriture::default()
        })
    }

    fn verifier(
        &self,
        tmp: &Path,
        base: &str,
        ecrit: &super::EntreeEcrite,
    ) -> std::result::Result<(), String> {
        let f = fs::File::open(tmp).map_err(|e| format!("relecture impossible : {e}"))?;
        let mut a = ZipArchive::new(BufReader::new(f))
            .map_err(|e| format!("archive écrite illisible : {e}"))?;
        let infos = lire_infos(&mut a).map_err(|e| format!("archive écrite illisible : {e}"))?;
        let ok = infos.len() == 1
            && infos[0].nom_raw == base.as_bytes()
            && infos[0].taille == ecrit.octets;
        if !ok {
            return Err("vérification de l'archive écrite échouée (contenu inattendu)".into());
        }
        if self.reglages.verifier {
            let (n, h) = relire_entree(&mut a, 0, self.reglages.mdp.as_ref().map(|m| m.as_str()))
                .map_err(|e| format!("vérification de l'archive écrite échouée : {e}"))?;
            if n != ecrit.octets || Some(h) != ecrit.empreinte {
                return Err(
                    "vérification de l'archive écrite échouée : contenu relu différent".into(),
                );
            }
        }
        Ok(())
    }
}
