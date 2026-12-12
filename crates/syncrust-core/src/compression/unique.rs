//! Destination « archive unique » : un seul `.zip` dans `droite`.
//!
//! Une archive existante n'est JAMAIS modifiée sur place. Les entrées nouvelles
//! ou remplacées sont écrites au fil de l'exécution dans
//! `<nom>.zip.syncrust.tmp` ; à la finalisation, les entrées inchangées de
//! l'ancienne archive y sont recopiées BRUTES (sans décompresser ni déchiffrer :
//! elles gardent leur mot de passe d'origine), le marqueur est posé, le tout est
//! relu et vérifié (répertoire central, tailles, CRC ; avec `copie.verifier`,
//! chaque entrée nouvelle est déchiffrée et comparée à la source), puis le
//! temporaire remplace l'ancienne archive par un renommage atomique.
//!
//! - Erreur ou abandon : le temporaire est supprimé, l'ancienne archive reste intacte.
//! - Une entrée dont la nouvelle version n'a pas pu être écrite (source illisible)
//!   ou relue garde son ANCIENNE version ; l'archive est alors tout de même
//!   remplacée et l'erreur est signalée.
//! - Plan sans effet sur l'archive : aucune réécriture (date inchangée).
//! - Archive existante sans marqueur SyncRust (ou illisible) : erreur, jamais
//!   remplacée ni supprimée.
//! - Les entrées que le plan ne touche pas (filtrées, noms invalides) sont
//!   conservées telles quelles.

use super::{
    cle_nom, ecrire_dossier, ecrire_entree, lire_infos, nom_valide, relire_entree, EchecEntree,
    InfoEntree, Reglages, MARQUEUR_UNIQUE, PREFIXE_UNIQUE,
};
use crate::emplacement::{
    Ecriture, Emplacement, ErreurEmplacement, MetaSource, OptionsEcriture, Source,
};
use crate::erreur::{Erreur, Result};
use crate::filtre::Filtre;
use crate::journal::Journal;
use crate::profil::Profil;
use crate::scan::{Entree, ResultatScan};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use zip::{ZipArchive, ZipWriter};

type Lecteur = ZipArchive<BufReader<fs::File>>;
type Ecrivain = ZipWriter<BufWriter<fs::File>>;

/// Entrée attendue dans l'archive reconstruite (pour la vérification).
enum Attendue {
    /// Entrée inchangée, recopiée brute : mêmes métadonnées qu'à la source.
    Ancienne {
        nom_raw: Vec<u8>,
        taille: u64,
        taille_comp: u64,
        crc32: u32,
    },
    /// Entrée de dossier.
    Dossier { nom_raw: Vec<u8> },
    /// Entrée nouvelle ou remplacée.
    Nouvelle {
        nom_raw: Vec<u8>,
        octets: u64,
        empreinte: Option<[u8; 32]>,
    },
}

impl Attendue {
    fn nom_raw(&self) -> &[u8] {
        match self {
            Attendue::Ancienne { nom_raw, .. }
            | Attendue::Dossier { nom_raw }
            | Attendue::Nouvelle { nom_raw, .. } => nom_raw,
        }
    }
}

/// Destination « archive unique ».
pub(crate) struct Unique {
    chemin: PathBuf,
    tmp: PathBuf,
    reglages: Reglages,
    /// Taille et date de l'archive au scan : un changement avant la finalisation
    /// interrompt l'exécution (rien n'est remplacé).
    signature: Option<(u64, Option<SystemTime>)>,
    /// Nature des éléments vus au dernier `lister` (clé en minuscules).
    connus: BTreeMap<String, bool>,
    ecrivain: Option<Ecrivain>,
    nouvelles: Vec<Attendue>,
    remplaces: BTreeSet<String>,
    supprimes: BTreeSet<String>,
    /// Erreur qui rend le temporaire inutilisable (écriture impossible).
    casse: Option<String>,
    #[cfg(test)]
    essais: EssaisTest,
}

/// Pannes simulées par les tests unitaires.
#[cfg(test)]
#[derive(Default)]
struct EssaisTest {
    /// Échec après la recopie de n entrées anciennes.
    echec_apres_recopie: Option<usize>,
    /// Nom d'une entrée nouvelle dont les octets sont altérés dans le temporaire.
    corrompre: Option<String>,
    /// Échec juste avant le renommage final.
    echec_avant_renommage: bool,
}

impl Unique {
    pub(crate) fn nouveau(p: &Profil, reglages: Reglages) -> Self {
        let chemin = p.droite.join(&p.compression.nom_archive);
        let mut nom_tmp = chemin.file_name().unwrap_or_default().to_os_string();
        nom_tmp.push(".syncrust.tmp");
        let tmp = chemin.with_file_name(nom_tmp);
        Unique {
            chemin,
            tmp,
            reglages,
            signature: None,
            connus: BTreeMap::new(),
            ecrivain: None,
            nouvelles: Vec::new(),
            remplaces: BTreeSet::new(),
            supprimes: BTreeSet::new(),
            casse: None,
            #[cfg(test)]
            essais: EssaisTest::default(),
        }
    }

    /// Ouvre l'archive existante et contrôle son marqueur. `Ok(None)` si absente.
    fn ouvrir_existante(&self) -> std::result::Result<Option<Lecteur>, String> {
        match fs::symlink_metadata(&self.chemin) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
            Ok(m) if m.is_dir() => {
                return Err(format!(
                    "{} est un dossier : l'archive ne peut pas y être écrite",
                    self.chemin.display()
                ))
            }
            Ok(_) => {}
        }
        let f = fs::File::open(&self.chemin).map_err(|e| e.to_string())?;
        let archive = ZipArchive::new(BufReader::new(f)).map_err(|e| {
            format!(
                "{} existe mais n'est pas une archive ZIP lisible ({e}) : elle n'est jamais remplacée",
                self.chemin.display()
            )
        })?;
        if !archive.comment().starts_with(PREFIXE_UNIQUE.as_bytes()) {
            return Err(format!(
                "{} existe mais n'a pas le marqueur SyncRust « archive unique » : \
                 elle n'est jamais remplacée ni supprimée (choisissez un autre nom_archive)",
                self.chemin.display()
            ));
        }
        Ok(Some(archive))
    }

    fn signature_actuelle(&self) -> Option<(u64, Option<SystemTime>)> {
        fs::metadata(&self.chemin)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    }

    /// Crée le temporaire (un reste d'une exécution interrompue est supprimé).
    fn demarrer(&mut self) -> std::result::Result<(), String> {
        if self.ecrivain.is_some() {
            return Ok(());
        }
        match fs::symlink_metadata(&self.tmp) {
            Ok(m) if m.is_dir() => {
                return Err(format!(
                    "le temporaire {} est un dossier : archive non écrite",
                    self.tmp.display()
                ))
            }
            Ok(_) => fs::remove_file(&self.tmp).map_err(|e| {
                format!(
                    "temporaire {} impossible à supprimer : {e}",
                    self.tmp.display()
                )
            })?,
            Err(_) => {}
        }
        let f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.tmp)
            .map_err(|e| format!("création de {} impossible : {e}", self.tmp.display()))?;
        self.ecrivain = Some(ZipWriter::new(BufWriter::with_capacity(256 * 1024, f)));
        Ok(())
    }

    /// Libère le temporaire sans toucher à l'archive.
    fn nettoyer(&mut self) {
        self.ecrivain = None;
        let _ = fs::remove_file(&self.tmp);
    }

    fn verifier_ecriture_possible(&self) -> std::result::Result<(), String> {
        match &self.casse {
            Some(m) => Err(format!("archive en construction inutilisable : {m}")),
            None => Ok(()),
        }
    }

    fn finaliser_interne(&mut self, journal: &mut Journal) -> std::result::Result<(), String> {
        self.verifier_ecriture_possible()?;
        if let Some(sig) = self.signature {
            if self.signature_actuelle() != Some(sig) {
                return Err(format!(
                    "{} a été modifiée depuis le scan : rien n'est remplacé, relancez l'exécution",
                    self.chemin.display()
                ));
            }
        }
        let mut ancienne = self.ouvrir_existante()?;
        let infos_anciennes = match ancienne.as_mut() {
            Some(a) => lire_infos(a)?,
            None => Vec::new(),
        };
        let retire = |i: &InfoEntree, ens: &BTreeSet<String>| {
            i.nom.as_deref().is_some_and(|n| ens.contains(&cle_nom(n)))
        };
        let conservees: Vec<&InfoEntree> = infos_anciennes
            .iter()
            .filter(|i| !retire(i, &self.remplaces) && !retire(i, &self.supprimes))
            .collect();
        let suppressions_effectives = infos_anciennes
            .iter()
            .filter(|i| retire(i, &self.supprimes) && !retire(i, &self.remplaces))
            .count();
        if self.nouvelles.is_empty() && suppressions_effectives == 0 {
            // Rien ne change dans l'archive : elle n'est pas réécrite.
            return Ok(());
        }
        self.demarrer()?;

        // 1. Entrées inchangées : recopie brute (aucun déchiffrement).
        let mut attendues: Vec<Attendue> = std::mem::take(&mut self.nouvelles);
        #[cfg(test)]
        let nb_nouvelles = attendues.len();
        if let Some(a) = ancienne.as_mut() {
            let zw = self.ecrivain.as_mut().ok_or("écrivain absent")?;
            for info in conservees.iter() {
                #[cfg(test)]
                if self.essais.echec_apres_recopie == Some(attendues.len() - nb_nouvelles) {
                    return Err("panne simulée pendant la recopie".into());
                }
                let f = a
                    .by_index_raw(info.index)
                    .map_err(|e| format!("entrée n°{} illisible : {e}", info.index))?;
                zw.raw_copy_file(f).map_err(|e| {
                    format!(
                        "recopie de l'entrée « {} » impossible : {e}",
                        info.nom.as_deref().unwrap_or("?")
                    )
                })?;
                attendues.push(if info.est_dossier {
                    Attendue::Dossier {
                        nom_raw: info.nom_raw.clone(),
                    }
                } else {
                    Attendue::Ancienne {
                        nom_raw: info.nom_raw.clone(),
                        taille: info.taille,
                        taille_comp: info.taille_comp,
                        crc32: info.crc32,
                    }
                });
            }
        }

        // 2. Marqueur, répertoire central, sauvegarde sur le disque.
        let mut zw = self.ecrivain.take().ok_or("écrivain absent")?;
        zw.set_comment(MARQUEUR_UNIQUE).map_err(|e| e.to_string())?;
        let mut sortie = zw.finish().map_err(|e| e.to_string())?;
        sortie.flush().map_err(|e| e.to_string())?;
        let fichier = sortie.into_inner().map_err(|e| e.to_string())?;
        fichier.sync_all().map_err(|e| e.to_string())?;
        drop(fichier);
        #[cfg(test)]
        if let Some(nom) = self.essais.corrompre.clone() {
            corrompre_entree(&self.tmp, &nom)?;
        }

        // 3. Relecture et vérification.
        let mdp = self.reglages.mdp.as_ref().map(|m| m.as_str().to_string());
        let defaillantes = verifier_archive(
            &self.tmp,
            &attendues,
            mdp.as_deref(),
            self.reglages.verifier,
        )?;

        // 4. Entrées nouvelles défaillantes : reconstruction sans elles, avec
        //    l'ancienne version de celles qui en avaient une.
        let mut rapport_defaillantes = Vec::new();
        if !defaillantes.is_empty() {
            rapport_defaillantes = self.reparer(
                &attendues,
                &defaillantes,
                ancienne.as_mut(),
                &infos_anciennes,
                mdp.as_deref(),
            )?;
        }

        // 5. Remplacement atomique.
        drop(ancienne);
        #[cfg(test)]
        if self.essais.echec_avant_renommage {
            return Err("panne simulée avant le renommage".into());
        }
        rendre_modifiable(&self.chemin);
        fs::rename(&self.tmp, &self.chemin).map_err(|e| {
            format!(
                "remplacement de {} impossible : {e} (l'ancienne archive est intacte)",
                self.chemin.display()
            )
        })?;
        journal.info(&format!(
            "Archive {} écrite : {} entrée(s)",
            self.chemin.display(),
            attendues.len() - defaillantes.len()
        ));
        if rapport_defaillantes.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "archive remplacée, mais {} entrée(s) n'ont pas pu être écrites ou relues \
                 (ancienne version conservée) : {}",
                rapport_defaillantes.len(),
                rapport_defaillantes.join(" ; ")
            ))
        }
    }

    /// Reconstruit le temporaire sans les entrées nouvelles `defaillantes`
    /// (indices dans `attendues`), en y remettant leur ancienne version. Renvoie
    /// les noms concernés (pour le message d'erreur).
    fn reparer(
        &mut self,
        attendues: &[Attendue],
        defaillantes: &[(usize, String)],
        ancienne: Option<&mut Lecteur>,
        infos_anciennes: &[InfoEntree],
        mdp: Option<&str>,
    ) -> std::result::Result<Vec<String>, String> {
        let mauvais: BTreeSet<&[u8]> = defaillantes
            .iter()
            .map(|(i, _)| attendues[*i].nom_raw())
            .collect();
        let mut nom_tmp2 = self.tmp.file_name().unwrap_or_default().to_os_string();
        nom_tmp2.push(".reparation.syncrust.tmp");
        let tmp2 = self.tmp.with_file_name(nom_tmp2);
        let _ = fs::remove_file(&tmp2);
        let resultat = (|| -> std::result::Result<Vec<Attendue>, String> {
            let f = fs::File::open(&self.tmp).map_err(|e| e.to_string())?;
            let mut courante = ZipArchive::new(BufReader::new(f)).map_err(|e| e.to_string())?;
            let infos = lire_infos(&mut courante)?;
            let sortie = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp2)
                .map_err(|e| e.to_string())?;
            let mut zw = ZipWriter::new(BufWriter::with_capacity(256 * 1024, sortie));
            let mut nouvelles_attendues = Vec::new();
            for (i, info) in infos.iter().enumerate() {
                if mauvais.contains(info.nom_raw.as_slice()) {
                    continue;
                }
                let f = courante
                    .by_index_raw(info.index)
                    .map_err(|e| e.to_string())?;
                zw.raw_copy_file(f).map_err(|e| e.to_string())?;
                let _ = i;
                nouvelles_attendues.push(attendue_depuis_info(info, attendues));
            }
            if let Some(a) = ancienne {
                let cles_mauvaises: BTreeSet<String> = defaillantes
                    .iter()
                    .filter_map(|(i, _)| String::from_utf8(attendues[*i].nom_raw().to_vec()).ok())
                    .map(|n| cle_nom(&n))
                    .collect();
                for info in infos_anciennes {
                    let Some(n) = info.nom.as_deref() else {
                        continue;
                    };
                    if cles_mauvaises.contains(&cle_nom(n)) {
                        let f = a.by_index_raw(info.index).map_err(|e| e.to_string())?;
                        zw.raw_copy_file(f).map_err(|e| e.to_string())?;
                        nouvelles_attendues.push(Attendue::Ancienne {
                            nom_raw: info.nom_raw.clone(),
                            taille: info.taille,
                            taille_comp: info.taille_comp,
                            crc32: info.crc32,
                        });
                    }
                }
            }
            zw.set_comment(MARQUEUR_UNIQUE).map_err(|e| e.to_string())?;
            let mut s = zw.finish().map_err(|e| e.to_string())?;
            s.flush().map_err(|e| e.to_string())?;
            let f = s.into_inner().map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            Ok(nouvelles_attendues)
        })();
        let attendues2 = match resultat {
            Ok(a) => a,
            Err(e) => {
                let _ = fs::remove_file(&tmp2);
                return Err(format!("reconstruction après entrée défaillante : {e}"));
            }
        };
        // Les entrées déjà vérifiées gardent leurs garanties ; on contrôle la structure.
        match verifier_archive(&tmp2, &attendues2, mdp, false) {
            Ok(v) if v.is_empty() => {}
            Ok(_) | Err(_) => {
                let _ = fs::remove_file(&tmp2);
                return Err("vérification de l'archive reconstruite échouée".into());
            }
        }
        if let Err(e) = fs::rename(&tmp2, &self.tmp) {
            let _ = fs::remove_file(&tmp2);
            return Err(format!("reconstruction : {e}"));
        }
        Ok(defaillantes
            .iter()
            .map(|(i, raison)| {
                format!(
                    "{} ({raison})",
                    String::from_utf8_lossy(attendues[*i].nom_raw())
                )
            })
            .collect())
    }
}

/// Attendue d'une entrée du temporaire de première passe, d'après la liste
/// d'origine (nouvelle ou ancienne) ; à défaut, d'après ses propres métadonnées.
fn attendue_depuis_info(info: &InfoEntree, attendues: &[Attendue]) -> Attendue {
    attendues
        .iter()
        .find(|a| a.nom_raw() == info.nom_raw.as_slice())
        .map(|a| match a {
            Attendue::Ancienne {
                nom_raw,
                taille,
                taille_comp,
                crc32,
            } => Attendue::Ancienne {
                nom_raw: nom_raw.clone(),
                taille: *taille,
                taille_comp: *taille_comp,
                crc32: *crc32,
            },
            Attendue::Dossier { nom_raw } => Attendue::Dossier {
                nom_raw: nom_raw.clone(),
            },
            Attendue::Nouvelle {
                nom_raw, octets, ..
            } => Attendue::Ancienne {
                nom_raw: nom_raw.clone(),
                taille: *octets,
                taille_comp: info.taille_comp,
                crc32: info.crc32,
            },
        })
        .unwrap_or(Attendue::Ancienne {
            nom_raw: info.nom_raw.clone(),
            taille: info.taille,
            taille_comp: info.taille_comp,
            crc32: info.crc32,
        })
}

/// Relit l'archive `chemin` et la compare aux entrées `attendues`. Renvoie les
/// entrées NOUVELLES défaillantes (indice, raison) ; toute autre anomalie (nombre
/// d'entrées, entrée inchangée altérée, marqueur) est une erreur fatale.
fn verifier_archive(
    chemin: &Path,
    attendues: &[Attendue],
    mdp: Option<&str>,
    contenu: bool,
) -> std::result::Result<Vec<(usize, String)>, String> {
    let f = fs::File::open(chemin).map_err(|e| format!("relecture impossible : {e}"))?;
    let mut a = ZipArchive::new(BufReader::new(f))
        .map_err(|e| format!("archive écrite illisible : {e}"))?;
    if !a.comment().starts_with(PREFIXE_UNIQUE.as_bytes()) {
        return Err("archive écrite sans marqueur".into());
    }
    let infos = lire_infos(&mut a).map_err(|e| format!("archive écrite illisible : {e}"))?;
    let par_nom: BTreeMap<&[u8], &InfoEntree> =
        infos.iter().map(|i| (i.nom_raw.as_slice(), i)).collect();
    if infos.len() != attendues.len() || par_nom.len() != infos.len() {
        return Err(format!(
            "vérification échouée : {} entrée(s) relue(s) pour {} attendue(s)",
            infos.len(),
            attendues.len()
        ));
    }
    let mut defaillantes = Vec::new();
    for (n, attendue) in attendues.iter().enumerate() {
        let Some(info) = par_nom.get(attendue.nom_raw()).copied() else {
            match attendue {
                Attendue::Nouvelle { .. } => {
                    defaillantes.push((n, "absente de l'archive écrite".to_string()));
                    continue;
                }
                _ => {
                    return Err(format!(
                        "vérification échouée : entrée « {} » absente",
                        String::from_utf8_lossy(attendue.nom_raw())
                    ))
                }
            }
        };
        match attendue {
            Attendue::Dossier { .. } => {
                if !info.est_dossier {
                    return Err("vérification échouée : un dossier est devenu un fichier".into());
                }
            }
            Attendue::Ancienne {
                taille,
                taille_comp,
                crc32,
                ..
            } => {
                if info.taille != *taille
                    || info.taille_comp != *taille_comp
                    || info.crc32 != *crc32
                {
                    return Err(format!(
                        "vérification échouée : l'entrée recopiée « {} » diffère de l'original",
                        String::from_utf8_lossy(&info.nom_raw)
                    ));
                }
            }
            Attendue::Nouvelle {
                octets, empreinte, ..
            } => {
                if info.taille != *octets {
                    defaillantes.push((n, "taille relue différente".to_string()));
                } else if contenu {
                    match relire_entree(&mut a, info.index, mdp) {
                        Ok((lus, h)) if lus == *octets && Some(h) == *empreinte => {}
                        Ok(_) => defaillantes.push((n, "contenu relu différent".to_string())),
                        Err(m) => defaillantes.push((n, m)),
                    }
                }
            }
        }
    }
    Ok(defaillantes)
}

#[allow(clippy::permissions_set_readonly_false)]
fn rendre_modifiable(chemin: &Path) {
    if let Ok(m) = fs::metadata(chemin) {
        let mut p = m.permissions();
        if p.readonly() {
            p.set_readonly(false);
            let _ = fs::set_permissions(chemin, p);
        }
    }
}

/// Test : altère un octet de données de l'entrée `nom` dans l'archive `chemin`.
#[cfg(test)]
fn corrompre_entree(chemin: &Path, nom: &str) -> std::result::Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let f = fs::File::open(chemin).map_err(|e| e.to_string())?;
    let mut a = ZipArchive::new(BufReader::new(f)).map_err(|e| e.to_string())?;
    let debut = {
        let e = a.by_name_raw(nom.as_bytes()).map_err(|e| e.to_string())?;
        e.data_start().ok_or("début des données inconnu")? + e.compressed_size() / 2
    };
    drop(a);
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(chemin)
        .map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(debut)).map_err(|e| e.to_string())?;
    let mut o = [0u8];
    io::Read::read_exact(&mut f, &mut o).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(debut)).map_err(|e| e.to_string())?;
    f.write_all(&[o[0] ^ 0xFF]).map_err(|e| e.to_string())
}

impl Emplacement for Unique {
    fn description(&self) -> String {
        format!(
            "archive ZIP unique {} ({})",
            self.chemin.display(),
            self.reglages.description()
        )
    }

    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan> {
        self.connus.clear();
        self.signature = None;
        let mut resultat = ResultatScan::default();
        let existante = self.ouvrir_existante().map_err(Erreur::Archive)?;
        let Some(mut archive) = existante else {
            return Ok(resultat);
        };
        self.signature = self.signature_actuelle();
        let infos = lire_infos(&mut archive).map_err(Erreur::Archive)?;
        // Éléments non retenus : ils restent dans l'archive, le plan ne les voit pas.
        let mut ecartes: Vec<String> = Vec::new();
        for info in &infos {
            let Some(nom) = info.nom.as_deref().filter(|n| nom_valide(n)) else {
                resultat.avertissements.push(format!(
                    "entrée d'archive au nom invalide conservée telle quelle : {}",
                    String::from_utf8_lossy(&info.nom_raw)
                ));
                continue;
            };
            let chemin = nom.trim_end_matches('/');
            if !filtre.retenir(chemin, info.est_dossier) {
                ecartes.push(chemin.to_string());
                continue;
            }
            let k = cle_nom(nom);
            if resultat.entrees.contains_key(&k) {
                resultat.avertissements.push(format!(
                    "entrée d'archive en double (casse) conservée telle quelle : {nom}"
                ));
                ecartes.push(chemin.to_string());
                continue;
            }
            resultat.entrees.insert(
                k,
                Entree {
                    chemin_relatif: chemin.to_string(),
                    est_dossier: info.est_dossier,
                    taille: if info.est_dossier { 0 } else { info.taille },
                    mtime: info.mtime.unwrap_or(0),
                    ..Entree::default()
                },
            );
        }
        // Dossiers implicites (fichier dont aucune entrée de dossier ne précède).
        let chemins: Vec<String> = resultat
            .entrees
            .values()
            .map(|e| e.chemin_relatif.clone())
            .collect();
        for c in &chemins {
            let mut parent = c.as_str();
            while let Some((p, _)) = parent.rsplit_once('/') {
                parent = p;
                resultat
                    .entrees
                    .entry(cle_nom(p))
                    .or_insert_with(|| Entree {
                        chemin_relatif: p.to_string(),
                        est_dossier: true,
                        ..Entree::default()
                    });
            }
        }
        // Le dossier qui contient un élément écarté n'est jamais « vidable ».
        for c in &ecartes {
            if let Some((p, _)) = c.rsplit_once('/') {
                if let Some(e) = resultat.entrees.get_mut(&cle_nom(p)) {
                    e.contient_ecartes = true;
                }
            }
        }
        for (k, e) in &resultat.entrees {
            self.connus.insert(k.clone(), e.est_dossier);
        }
        Ok(resultat)
    }

    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), ErreurEmplacement> {
        // Corps v0.3 inchangé (messages en `String`), converti à la sortie.
        let resultat: std::result::Result<(), String> = (|| {
            if !nom_valide(chemin) || chemin.ends_with('/') {
                return Err(format!("nom de dossier invalide : {chemin}"));
            }
            self.verifier_ecriture_possible()?;
            let cle = cle_nom(chemin);
            if self.remplaces.contains(&cle) {
                return Ok(());
            }
            self.demarrer()?;
            let zw = self.ecrivain.as_mut().ok_or("écrivain absent")?;
            if let Err(e) = ecrire_dossier(zw, chemin) {
                self.casse = Some(e.clone());
                return Err(e);
            }
            self.remplaces.insert(cle);
            self.nouvelles.push(Attendue::Dossier {
                nom_raw: format!("{chemin}/").into_bytes(),
            });
            Ok(())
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
            if !nom_valide(chemin) || chemin.ends_with('/') {
                return Err(format!(
                    "nom de fichier invalide pour une archive : {chemin}"
                ));
            }
            self.verifier_ecriture_possible()?;
            let cle = cle_nom(chemin);
            if self.remplaces.contains(&cle) {
                return Err(format!("{chemin} est déjà écrit dans cette exécution"));
            }
            self.demarrer()?;
            let zw = self.ecrivain.as_mut().ok_or("écrivain absent")?;
            match ecrire_entree(zw, &self.reglages, chemin, source, meta) {
                Ok(e) => {
                    self.remplaces.insert(cle);
                    self.nouvelles.push(Attendue::Nouvelle {
                        nom_raw: chemin.as_bytes().to_vec(),
                        octets: e.octets,
                        empreinte: e.empreinte,
                    });
                    Ok(Ecriture {
                        octets: e.octets,
                        version: None,
                        // La date de la source est celle de l'entrée de l'archive.
                        date_posee: true,
                        ..Ecriture::default()
                    })
                }
                // L'entrée est retirée, l'ancienne version sera recopiée.
                Err(EchecEntree::Entree(m)) => Err(m),
                Err(EchecEntree::Fatal(m)) => {
                    self.casse = Some(m.clone());
                    Err(m)
                }
            }
        })();
        resultat.map_err(ErreurEmplacement::from)
    }

    fn supprimer(
        &mut self,
        chemin: &str,
        _est_dossier: bool,
    ) -> std::result::Result<Option<PathBuf>, ErreurEmplacement> {
        // Corps v0.3 inchangé (messages en `String`), converti à la sortie.
        let resultat: std::result::Result<Option<PathBuf>, String> = (|| {
            if !nom_valide(chemin) {
                return Err(format!("nom invalide : {chemin}"));
            }
            // La suppression n'a lieu qu'à la reconstruction : rien n'est modifié ici.
            self.supprimes.insert(cle_nom(chemin));
            Ok(None)
        })();
        resultat.map_err(ErreurEmplacement::from)
    }

    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String> {
        let resultat = self.finaliser_interne(journal);
        // Succès : le temporaire a été renommé ; échec : on le supprime.
        self.nettoyer();
        self.remplaces.clear();
        self.supprimes.clear();
        self.nouvelles.clear();
        resultat
    }

    fn abandonner(&mut self) {
        self.nettoyer();
        self.remplaces.clear();
        self.supprimes.clear();
        self.nouvelles.clear();
    }

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        self.connus.get(&cle_nom(chemin)).copied()
    }
}

impl Drop for Unique {
    fn drop(&mut self) {
        // Exécution interrompue (erreur, panique) : jamais de temporaire orphelin.
        if self.ecrivain.is_some() {
            self.nettoyer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;
    use std::io::{Cursor, Read};
    use std::time::{Duration, UNIX_EPOCH};
    use zeroize::Zeroizing;

    const T0: u64 = 1_700_000_000;

    fn meta(taille: usize, t: u64) -> MetaSource {
        MetaSource {
            taille: taille as u64,
            mtime: UNIX_EPOCH + Duration::from_secs(t),
        }
    }

    fn reglages(mdp: Option<&str>) -> Reglages {
        Reglages {
            niveau: 6,
            mdp: mdp.map(|m| Zeroizing::new(m.to_string())),
            non_compresses: BTreeSet::new(),
            verifier: true,
        }
    }

    fn destination(dossier: &Path, mdp: Option<&str>) -> Unique {
        let p = Profil::nouveau("t", "g", dossier, Mode::Sauvegarde);
        let mut u = Unique::nouveau(&p, reglages(mdp));
        u.chemin = dossier.join("a.zip");
        u.tmp = dossier.join("a.zip.syncrust.tmp");
        u
    }

    fn ecrire(
        u: &mut Unique,
        nom: &str,
        contenu: &str,
        t: u64,
    ) -> std::result::Result<Ecriture, String> {
        u.ecrire_fichier(
            nom,
            &mut Cursor::new(contenu.as_bytes().to_vec()),
            &meta(contenu.len(), t),
            &OptionsEcriture::default(),
        )
        .map_err(String::from)
    }

    fn finir(u: &mut Unique) -> std::result::Result<(), String> {
        u.finaliser(&mut Journal::new())
    }

    fn contenu_de(chemin: &Path, nom: &str, mdp: Option<&str>) -> String {
        let f = fs::File::open(chemin).unwrap();
        let mut a = ZipArchive::new(BufReader::new(f)).unwrap();
        let mut s = String::new();
        match mdp {
            Some(m) => a
                .by_name_decrypt(nom, m.as_bytes())
                .unwrap()
                .read_to_string(&mut s),
            None => a.by_name(nom).unwrap().read_to_string(&mut s),
        }
        .unwrap();
        s
    }

    fn noms(chemin: &Path) -> Vec<String> {
        let f = fs::File::open(chemin).unwrap();
        let mut a = ZipArchive::new(BufReader::new(f)).unwrap();
        let mut v: Vec<String> = lire_infos(&mut a)
            .unwrap()
            .into_iter()
            .filter_map(|i| i.nom)
            .collect();
        v.sort();
        v
    }

    fn sans_temporaire(dossier: &Path) {
        let restes: Vec<_> = fs::read_dir(dossier)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".syncrust.tmp"))
            .collect();
        assert!(restes.is_empty(), "temporaires restants : {restes:?}");
    }

    fn archive_de_depart(dossier: &Path, mdp: Option<&str>) -> Unique {
        let mut u = destination(dossier, mdp);
        u.creer_dossier("d").unwrap();
        ecrire(&mut u, "a.txt", "ancien a", T0).unwrap();
        ecrire(&mut u, "b.txt", "ancien b", T0).unwrap();
        ecrire(&mut u, "d/c.txt", "ancien c", T0).unwrap();
        finir(&mut u).unwrap();
        destination(dossier, mdp)
    }

    #[test]
    fn creation_puis_liste_avec_dossiers_et_dates() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let r = u.lister(&Filtre::aucun()).unwrap();
        let cles: Vec<_> = r.entrees.keys().cloned().collect();
        assert_eq!(cles, ["a.txt", "b.txt", "d", "d/c.txt"]);
        assert!(r.entrees["d"].est_dossier);
        assert_eq!(r.entrees["a.txt"].taille, 8);
        assert_eq!(r.entrees["a.txt"].mtime, T0 as i64);
        assert_eq!(u.est_dossier("D/C.txt"), Some(false));
        assert_eq!(u.est_dossier("d"), Some(true));
        assert_eq!(u.est_dossier("absent"), None);
        sans_temporaire(t.path());
    }

    #[test]
    fn rien_a_faire_ne_reecrit_pas_l_archive() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let avant = fs::read(t.path().join("a.zip")).unwrap();
        let date = fs::metadata(t.path().join("a.zip"))
            .unwrap()
            .modified()
            .unwrap();
        u.lister(&Filtre::aucun()).unwrap();
        finir(&mut u).unwrap();
        assert_eq!(fs::read(t.path().join("a.zip")).unwrap(), avant);
        assert_eq!(
            fs::metadata(t.path().join("a.zip"))
                .unwrap()
                .modified()
                .unwrap(),
            date
        );
        // Suppression d'un élément absent : toujours rien à réécrire.
        let mut u = destination(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        u.supprimer("inexistant", false).unwrap();
        finir(&mut u).unwrap();
        assert_eq!(fs::read(t.path().join("a.zip")).unwrap(), avant);
        sans_temporaire(t.path());
    }

    #[test]
    fn remplacement_ajout_et_suppression() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "a.txt", "nouveau a", T0 + 10).unwrap();
        ecrire(&mut u, "e.txt", "nouveau e", T0 + 10).unwrap();
        u.supprimer("b.txt", false).unwrap();
        finir(&mut u).unwrap();
        let z = t.path().join("a.zip");
        assert_eq!(noms(&z), ["a.txt", "d/", "d/c.txt", "e.txt"]);
        assert_eq!(contenu_de(&z, "a.txt", None), "nouveau a");
        assert_eq!(contenu_de(&z, "d/c.txt", None), "ancien c");
        assert_eq!(contenu_de(&z, "e.txt", None), "nouveau e");
        sans_temporaire(t.path());
    }

    #[test]
    fn casse_differente_remplace_l_ancienne_entree() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "A.TXT", "majuscules", T0 + 5).unwrap();
        finir(&mut u).unwrap();
        let n = noms(&t.path().join("a.zip"));
        assert!(
            n.contains(&"A.TXT".to_string()) && !n.contains(&"a.txt".to_string()),
            "{n:?}"
        );
    }

    #[test]
    fn entrees_chiffrees_inchangees_recopiees_brutes() {
        let t = tempfile::tempdir().unwrap();
        let u = archive_de_depart(t.path(), Some("mdp-initial"));
        let z = t.path().join("a.zip");
        let octets_b = {
            let f = fs::File::open(&z).unwrap();
            let mut a = ZipArchive::new(BufReader::new(f)).unwrap();
            let i = lire_infos(&mut a)
                .unwrap()
                .into_iter()
                .find(|i| i.nom.as_deref() == Some("b.txt"))
                .unwrap();
            let mut e = a.by_index_raw(i.index).unwrap();
            let mut brut = Vec::new();
            e.read_to_end(&mut brut).unwrap();
            brut
        };
        // Nouvelle exécution avec un AUTRE mot de passe : seules les entrées
        // écrites changent de mot de passe, les autres sont recopiées sans être
        // déchiffrées (octets chiffrés identiques).
        let mut u2 = destination(t.path(), Some("mdp-nouveau"));
        u2.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u2, "a.txt", "a version 2", T0 + 1).unwrap();
        finir(&mut u2).unwrap();
        let f = fs::File::open(&z).unwrap();
        let mut a = ZipArchive::new(BufReader::new(f)).unwrap();
        let i = lire_infos(&mut a)
            .unwrap()
            .into_iter()
            .find(|i| i.nom.as_deref() == Some("b.txt"))
            .unwrap();
        let mut e = a.by_index_raw(i.index).unwrap();
        let mut brut = Vec::new();
        e.read_to_end(&mut brut).unwrap();
        assert_eq!(brut, octets_b, "entrée inchangée recopiée brute");
        drop(e);
        drop(a);
        assert_eq!(contenu_de(&z, "b.txt", Some("mdp-initial")), "ancien b");
        assert_eq!(contenu_de(&z, "a.txt", Some("mdp-nouveau")), "a version 2");
        drop(u);
    }

    #[test]
    fn panne_pendant_la_reconstruction_laisse_l_ancienne_archive() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let z = t.path().join("a.zip");
        let avant = fs::read(&z).unwrap();
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "a.txt", "nouveau", T0 + 9).unwrap();
        u.essais.echec_apres_recopie = Some(1);
        assert!(finir(&mut u).unwrap_err().contains("panne simulée"));
        assert_eq!(fs::read(&z).unwrap(), avant);
        sans_temporaire(t.path());

        let mut u = destination(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "a.txt", "nouveau", T0 + 9).unwrap();
        u.essais.echec_avant_renommage = true;
        assert!(finir(&mut u).is_err());
        assert_eq!(fs::read(&z).unwrap(), avant);
        sans_temporaire(t.path());
    }

    #[test]
    fn abandon_et_destruction_suppriment_le_temporaire() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let avant = fs::read(t.path().join("a.zip")).unwrap();
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "x.txt", "x", T0).unwrap();
        assert!(t.path().join("a.zip.syncrust.tmp").exists());
        u.abandonner();
        sans_temporaire(t.path());
        assert_eq!(fs::read(t.path().join("a.zip")).unwrap(), avant);
        // Destruction sans finalisation (panique, retour anticipé).
        let mut u = destination(t.path(), None);
        ecrire(&mut u, "y.txt", "y", T0).unwrap();
        drop(u);
        sans_temporaire(t.path());
        assert_eq!(fs::read(t.path().join("a.zip")).unwrap(), avant);
    }

    #[test]
    fn source_illisible_garde_l_ancienne_version() {
        struct Casse;
        impl Read for Casse {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("lecture impossible"))
            }
        }
        impl Source for Casse {
            fn repositionner(&mut self, _: u64) -> io::Result<()> {
                Ok(())
            }
        }
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        let e = u
            .ecrire_fichier(
                "a.txt",
                &mut Casse,
                &meta(10, T0 + 3),
                &OptionsEcriture::default(),
            )
            .unwrap_err();
        assert!(e.message.contains("lecture de la source"), "{e}");
        ecrire(&mut u, "b.txt", "b version 2", T0 + 3).unwrap();
        finir(&mut u).unwrap();
        let z = t.path().join("a.zip");
        assert_eq!(
            contenu_de(&z, "a.txt", None),
            "ancien a",
            "ancienne version gardée"
        );
        assert_eq!(contenu_de(&z, "b.txt", None), "b version 2");
        sans_temporaire(t.path());
    }

    #[test]
    fn entree_dont_la_relecture_echoue_garde_l_ancienne_version() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "a.txt", &"contenu a ".repeat(500), T0 + 7).unwrap();
        ecrire(&mut u, "nouveau.txt", &"brand new ".repeat(500), T0 + 7).unwrap();
        ecrire(&mut u, "b.txt", "b version 2", T0 + 7).unwrap();
        u.essais.corrompre = Some("a.txt".into());
        let e = finir(&mut u).unwrap_err();
        assert!(
            e.contains("ancienne version conservée") && e.contains("a.txt"),
            "{e}"
        );
        let z = t.path().join("a.zip");
        // L'archive est remplacée, relisible, l'entrée défaillante est revenue à
        // son ancienne version, les autres entrées nouvelles sont bonnes.
        assert_eq!(contenu_de(&z, "a.txt", None), "ancien a");
        assert_eq!(contenu_de(&z, "b.txt", None), "b version 2");
        assert_eq!(
            contenu_de(&z, "nouveau.txt", None),
            "brand new ".repeat(500)
        );
        assert_eq!(contenu_de(&z, "d/c.txt", None), "ancien c");
        assert_eq!(noms(&z), ["a.txt", "b.txt", "d/", "d/c.txt", "nouveau.txt"]);
        sans_temporaire(t.path());
    }

    #[test]
    fn archive_modifiee_entre_le_scan_et_la_finalisation_n_est_pas_remplacee() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        u.lister(&Filtre::aucun()).unwrap();
        ecrire(&mut u, "a.txt", "nouveau", T0 + 1).unwrap();
        // Un autre processus remplace l'archive.
        let mut autre = destination(t.path(), None);
        ecrire(&mut autre, "z.txt", "zzzzzzzzzzzz", T0).unwrap();
        finir(&mut autre).unwrap();
        let apres_autre = fs::read(t.path().join("a.zip")).unwrap();
        let e = finir(&mut u).unwrap_err();
        assert!(e.contains("modifiée depuis le scan"), "{e}");
        assert_eq!(fs::read(t.path().join("a.zip")).unwrap(), apres_autre);
        sans_temporaire(t.path());
    }

    #[test]
    fn archive_sans_marqueur_ou_illisible_jamais_remplacee() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        // ZIP valide sans marqueur.
        let mut zw = ZipWriter::new(fs::File::create(&z).unwrap());
        zw.start_file("perso.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"important").unwrap();
        zw.finish().unwrap();
        let avant = fs::read(&z).unwrap();
        let mut u = destination(t.path(), None);
        let e = u.lister(&Filtre::aucun()).unwrap_err();
        assert!(
            matches!(e, Erreur::Archive(_)) && e.to_string().contains("marqueur"),
            "{e}"
        );
        let e = ecrire(&mut u, "x", "x", T0)
            .and_then(|_| finir(&mut u))
            .unwrap_err();
        assert!(e.contains("marqueur"), "{e}");
        assert_eq!(fs::read(&z).unwrap(), avant);
        sans_temporaire(t.path());
        // Fichier qui n'est pas un ZIP.
        fs::write(&z, b"pas une archive").unwrap();
        let mut u = destination(t.path(), None);
        assert!(u.lister(&Filtre::aucun()).is_err());
        assert_eq!(fs::read(&z).unwrap(), b"pas une archive");
    }

    #[test]
    fn noms_invalides_conserves_et_jamais_interpretes() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        // Archive SyncRust contenant des noms dangereux (fabriquée à la main).
        let mut zw = ZipWriter::new(fs::File::create(&z).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for n in ["../evasion.txt", "/absolu.txt", "C:/lecteur.txt", "ok.txt"] {
            zw.start_file(n, o).unwrap();
            zw.write_all(n.as_bytes()).unwrap();
        }
        zw.set_comment(MARQUEUR_UNIQUE).unwrap();
        zw.finish().unwrap();
        let mut u = destination(t.path(), None);
        let r = u.lister(&Filtre::aucun()).unwrap();
        assert_eq!(r.entrees.keys().collect::<Vec<_>>(), ["ok.txt"]);
        assert_eq!(r.avertissements.len(), 3);
        // Une réécriture les conserve telles quelles.
        ecrire(&mut u, "nouveau.txt", "n", T0).unwrap();
        finir(&mut u).unwrap();
        assert_eq!(
            noms(&z),
            [
                "../evasion.txt",
                "/absolu.txt",
                "C:/lecteur.txt",
                "nouveau.txt",
                "ok.txt"
            ]
        );
        // Et elles ne peuvent pas être écrites par SyncRust.
        let mut u = destination(t.path(), None);
        for n in ["../x", "/x", "C:/x", "a\\b"] {
            assert!(ecrire(&mut u, n, "x", T0).is_err(), "{n}");
        }
        assert!(u.creer_dossier("../d").is_err());
    }

    #[test]
    fn elements_filtres_restent_dans_l_archive_et_protegent_leur_dossier() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let filtre =
            Filtre::nouveau(crate::profil::TypeFiltre::Dos, &[], &["*.txt".to_string()]).unwrap();
        let r = u.lister(&filtre).unwrap();
        assert_eq!(r.entrees.keys().collect::<Vec<_>>(), ["d"]);
        assert!(r.entrees["d"].contient_ecartes);
        ecrire(&mut u, "e.bin", "e", T0).unwrap();
        finir(&mut u).unwrap();
        assert_eq!(
            noms(&t.path().join("a.zip")),
            ["a.txt", "b.txt", "d/", "d/c.txt", "e.bin"]
        );
    }

    #[test]
    fn dossiers_implicites_synthetises() {
        let t = tempfile::tempdir().unwrap();
        let mut u = destination(t.path(), None);
        ecrire(&mut u, "x/y/z.txt", "z", T0).unwrap();
        finir(&mut u).unwrap();
        let mut u = destination(t.path(), None);
        let r = u.lister(&Filtre::aucun()).unwrap();
        assert_eq!(
            r.entrees.keys().collect::<Vec<_>>(),
            ["x", "x/y", "x/y/z.txt"]
        );
        assert!(r.entrees["x/y"].est_dossier);
    }

    #[test]
    fn temporaire_impossible_a_creer_n_abime_pas_l_archive() {
        let t = tempfile::tempdir().unwrap();
        let mut u = archive_de_depart(t.path(), None);
        let z = t.path().join("a.zip");
        let avant = fs::read(&z).unwrap();
        fs::create_dir(t.path().join("a.zip.syncrust.tmp")).unwrap();
        u.lister(&Filtre::aucun()).unwrap();
        assert!(ecrire(&mut u, "a.txt", "n", T0).is_err());
        // Rien n'est à réécrire à la finalisation : l'archive reste telle quelle.
        assert!(finir(&mut u).is_ok());
        assert_eq!(fs::read(&z).unwrap(), avant);
    }
}
