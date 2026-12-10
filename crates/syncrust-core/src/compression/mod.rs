//! Compression et chiffrement de la destination (ZIP).
//!
//! Deux destinations implémentent [`Emplacement`] :
//!
//! - [`par_fichier::ParFichier`] : un `.zip` par fichier (`x.ext` devient
//!   `x.ext.zip`), remplacé atomiquement fichier par fichier ;
//! - [`unique::Unique`] : une seule archive dans `droite`, reconstruite dans
//!   `<nom>.syncrust.tmp`, relue et vérifiée, puis substituée atomiquement.
//!
//! Format : ZIP64 au besoin, Deflate (niveau 0 à 9 ; niveau 0 et extensions
//! `non_compresses` : stocké), noms UTF-8, chiffrement AES-256 (format AE-2).
//! Les dates sont stockées exactement (voir [`horodatage`]).
//!
//! Invariants (docs/ARCHITECTURE.md, « Archives ZIP ») :
//! - une archive existante n'est jamais modifiée sur place ;
//! - une archive SANS marqueur SyncRust (commentaire d'archive
//!   `syncrust:<mode>:1`) n'est jamais remplacée ni supprimée ;
//! - un nom d'entrée invalide lu dans une archive (`..`, chemin absolu,
//!   lecteur) n'est jamais interprété : l'entrée est conservée telle quelle ;
//! - le mot de passe ne figure dans aucun message, journal ni rapport.

use crate::emplacement::{Emplacement, MetaSource};
use crate::erreur::{Erreur, Result};
use crate::profil::{Chiffrement, ModeCompression, Profil};
use crate::secrets::Coffre;
use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};
use std::path::Path;
use zeroize::Zeroizing;
use zip::result::ZipError;
use zip::write::{FullFileOptions, SimpleFileOptions};
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

pub mod horodatage;
pub mod par_fichier;
pub mod unique;

/// Début du marqueur du mode « un `.zip` par fichier » (commentaire d'archive).
pub(crate) const PREFIXE_PAR_FICHIER: &str = "syncrust:par_fichier:";
/// Début du marqueur du mode « archive unique ».
pub(crate) const PREFIXE_UNIQUE: &str = "syncrust:unique:";
/// Marqueur écrit (version 1 du format).
pub(crate) const MARQUEUR_PAR_FICHIER: &str = "syncrust:par_fichier:1";
pub(crate) const MARQUEUR_UNIQUE: &str = "syncrust:unique:1";

/// Au-delà de ce seuil (4 Gio moins 64 Mio), l'entrée est écrite en ZIP64.
pub const SEUIL_ZIP64: u64 = 4 * 1024 * 1024 * 1024 - 64 * 1024 * 1024;

/// Entrée d'une archive (lecture du répertoire central).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntreeArchive {
    /// Nom tel qu'il est stocké dans l'archive.
    pub nom: String,
    pub est_dossier: bool,
    pub taille: u64,
    pub taille_compressee: u64,
    /// Date de modification, en secondes Unix.
    pub mtime: i64,
    pub chiffree: bool,
}

/// Réglages d'écriture communs aux deux destinations.
pub(crate) struct Reglages {
    pub niveau: u32,
    /// Mot de passe d'archive (`aes256`), copié du coffre et effacé à la libération.
    pub mdp: Option<Zeroizing<String>>,
    /// Extensions stockées sans compression, en minuscules.
    pub non_compresses: BTreeSet<String>,
    /// Relecture et déchiffrement de chaque entrée écrite (`copie.verifier`).
    pub verifier: bool,
}

impl Reglages {
    /// Réglages d'un profil ; avec `aes256`, le mot de passe est lu dans le coffre
    /// (erreur claire, sans valeur, s'il est introuvable).
    pub(crate) fn depuis(p: &Profil, coffre: Option<&Coffre>) -> Result<Reglages> {
        let c = &p.compression;
        let mdp = match c.chiffrement {
            Chiffrement::Aucun => None,
            Chiffrement::Aes256 => {
                let coffre = coffre.ok_or_else(|| {
                    Erreur::Secret(format!(
                        "aucun coffre de secrets disponible pour le mot de passe d'archive « {} »",
                        c.mot_de_passe
                    ))
                })?;
                let secret = coffre.lire(&c.mot_de_passe)?;
                if secret.mot_de_passe().is_empty() {
                    return Err(Erreur::Secret(format!(
                        "le secret « {} » a un mot de passe vide : chiffrement impossible",
                        c.mot_de_passe
                    )));
                }
                Some(Zeroizing::new(secret.mot_de_passe().to_string()))
            }
        };
        Ok(Reglages {
            niveau: c.niveau,
            mdp,
            non_compresses: c
                .non_compresses
                .iter()
                .map(|e| e.trim_start_matches('.').to_lowercase())
                .collect(),
            verifier: p.copie.verifier,
        })
    }

    /// Texte décrivant la méthode (journal ; aucun secret).
    pub(crate) fn description(&self) -> String {
        let methode = if self.niveau == 0 {
            "stocké".to_string()
        } else {
            format!("Deflate niveau {}", self.niveau)
        };
        if self.mdp.is_some() {
            format!("{methode}, AES-256")
        } else {
            methode
        }
    }

    fn est_stocke(&self, nom: &str) -> bool {
        if self.niveau == 0 {
            return true;
        }
        match nom.rsplit_once('.') {
            Some((radical, ext)) if !radical.is_empty() => {
                self.non_compresses.contains(&ext.to_lowercase())
            }
            _ => false,
        }
    }

    /// Options d'écriture d'un fichier : méthode, ZIP64 selon la taille, dates
    /// exactes, chiffrement.
    pub(crate) fn options_fichier(
        &self,
        nom: &str,
        meta: &MetaSource,
    ) -> zip::result::ZipResult<FullFileOptions<'_, 'static>> {
        let stocke = self.est_stocke(nom);
        let mut o = SimpleFileOptions::default()
            .compression_method(if stocke {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            })
            .large_file(meta.taille >= SEUIL_ZIP64)
            .unix_permissions(0o644);
        if !stocke {
            o = o.compression_level(Some(i64::from(self.niveau)));
        }
        let mut o = horodatage::appliquer(o, meta.mtime)?;
        if let Some(m) = &self.mdp {
            o = o.with_aes_encryption(AesMode::Aes256, m.as_str());
        }
        Ok(o)
    }
}

/// Ouvre la destination décrite par `p.compression` (profil développé).
/// `Ok(None)` sans compression. N'écrit rien et ne crée rien : appelée aussi
/// par le calcul de plan. Avec `aes256`, le mot de passe vient du coffre.
pub fn ouvrir_destination(
    p: &Profil,
    coffre: Option<&Coffre>,
) -> Result<Option<Box<dyn Emplacement>>> {
    match p.compression.mode {
        ModeCompression::Aucune => Ok(None),
        ModeCompression::ParFichier => {
            let reglages = Reglages::depuis(p, coffre)?;
            Ok(Some(Box::new(par_fichier::ParFichier::nouveau(
                p, reglages,
            ))))
        }
        ModeCompression::Unique => {
            let reglages = Reglages::depuis(p, coffre)?;
            Ok(Some(Box::new(unique::Unique::nouveau(p, reglages))))
        }
    }
}

// ---------------------------------------------------------------------------
// Noms d'entrée
// ---------------------------------------------------------------------------

/// Un nom d'entrée est-il sûr (relatif, sans `..`, sans lecteur, sans `\`) ?
/// Un dossier peut se terminer par `/`. Fonction pure.
pub(crate) fn nom_valide(nom: &str) -> bool {
    let nom = nom.strip_suffix('/').unwrap_or(nom);
    if nom.is_empty() || nom.len() > 60_000 || nom.contains(['\0', '\\']) {
        return false;
    }
    let mut premier = true;
    for composant in nom.split('/') {
        if composant.is_empty() || composant == "." || composant == ".." {
            return false;
        }
        if premier {
            let o = composant.as_bytes();
            if o.len() >= 2 && o[0].is_ascii_alphabetic() && o[1] == b':' {
                return false;
            }
            premier = false;
        }
    }
    true
}

/// Clé de correspondance (insensible à la casse, sans `/` final) d'un nom d'entrée.
pub(crate) fn cle_nom(nom: &str) -> String {
    nom.trim_end_matches('/').to_lowercase()
}

// ---------------------------------------------------------------------------
// Écriture
// ---------------------------------------------------------------------------

/// Échec de l'écriture d'une entrée.
#[derive(Debug)]
pub(crate) enum EchecEntree {
    /// Seule l'entrée est perdue (lecture de la source impossible) : l'archive
    /// reste utilisable, l'entrée a été retirée.
    Entree(String),
    /// L'archive en construction est inutilisable.
    Fatal(String),
}

/// Entrée écrite : octets non compressés lus et, si demandé, empreinte blake3.
pub(crate) struct EntreeEcrite {
    pub octets: u64,
    pub empreinte: Option<[u8; 32]>,
}

/// Écrit le fichier `nom` dans `zw` en lisant `source` par blocs. Une erreur de
/// LECTURE retire l'entrée (`abort_file`) et laisse l'archive utilisable ; une
/// erreur d'ÉCRITURE rend l'archive inutilisable.
pub(crate) fn ecrire_entree<W: Write + Seek>(
    zw: &mut ZipWriter<W>,
    reglages: &Reglages,
    nom: &str,
    source: &mut dyn Read,
    meta: &MetaSource,
) -> std::result::Result<EntreeEcrite, EchecEntree> {
    let options = reglages
        .options_fichier(nom, meta)
        .map_err(|e| EchecEntree::Entree(format!("options d'archive invalides : {e}")))?;
    zw.start_file(nom, options)
        .map_err(|e| EchecEntree::Fatal(format!("début d'entrée « {nom} » impossible : {e}")))?;
    let mut hacheur = reglages.verifier.then(blake3::Hasher::new);
    let mut tampon = vec![0u8; 64 * 1024];
    let mut octets = 0u64;
    loop {
        let lu = match source.read(&mut tampon) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return match zw.abort_file() {
                    Ok(()) => Err(EchecEntree::Entree(format!(
                        "lecture de la source impossible : {e}"
                    ))),
                    Err(e2) => Err(EchecEntree::Fatal(format!(
                        "lecture de la source impossible ({e}) et entrée non retirée : {e2}"
                    ))),
                };
            }
        };
        if let Some(h) = hacheur.as_mut() {
            h.update(&tampon[..lu]);
        }
        zw.write_all(&tampon[..lu])
            .map_err(|e| EchecEntree::Fatal(format!("écriture de l'archive impossible : {e}")))?;
        octets += lu as u64;
    }
    Ok(EntreeEcrite {
        octets,
        empreinte: hacheur.map(|h| *h.finalize().as_bytes()),
    })
}

/// Ajoute l'entrée de dossier `nom` (sans `/` final).
pub(crate) fn ecrire_dossier<W: Write + Seek>(
    zw: &mut ZipWriter<W>,
    nom: &str,
) -> std::result::Result<(), String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o755);
    // Date de création de l'entrée (le plan ne transmet pas celle du dossier).
    let options = horodatage::appliquer(options, std::time::SystemTime::now())
        .map_err(|e| format!("entrée de dossier « {nom} » impossible : {e}"))?;
    zw.add_directory(nom, options)
        .map_err(|e| format!("entrée de dossier « {nom} » impossible : {e}"))
}

// ---------------------------------------------------------------------------
// Lecture
// ---------------------------------------------------------------------------

/// Métadonnées d'une entrée lue dans le répertoire central.
#[derive(Debug, Clone)]
pub(crate) struct InfoEntree {
    pub index: usize,
    pub nom_raw: Vec<u8>,
    /// Nom décodé ; `None` s'il n'est pas décodable (entrée conservée telle quelle).
    pub nom: Option<String>,
    pub est_dossier: bool,
    pub taille: u64,
    pub taille_comp: u64,
    pub crc32: u32,
    pub chiffree: bool,
    /// Secondes Unix ; `None` si aucune date n'est lisible.
    pub mtime: Option<i64>,
}

/// Métadonnées de toutes les entrées (sans décompresser ni déchiffrer).
pub(crate) fn lire_infos<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> std::result::Result<Vec<InfoEntree>, String> {
    let mut infos = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let f = archive
            .by_index_raw(index)
            .map_err(|e| format!("entrée n°{index} illisible : {e}"))?;
        infos.push(InfoEntree {
            index,
            nom_raw: f.name_raw().to_vec(),
            nom: f.name().ok().map(|n| n.into_owned()),
            est_dossier: f.is_dir(),
            taille: f.size(),
            taille_comp: f.compressed_size(),
            crc32: f.crc32(),
            chiffree: f.encrypted(),
            mtime: horodatage::lire_mtime(f.extra_data_fields(), f.last_modified()),
        });
    }
    Ok(infos)
}

/// Relit une entrée de fichier (décompresse, déchiffre si besoin, contrôle le
/// CRC et l'authentification AES) : renvoie les octets lus et leur empreinte.
pub(crate) fn relire_entree<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    mdp: Option<&str>,
) -> std::result::Result<(u64, [u8; 32]), String> {
    let chiffree = archive
        .by_index_data(index)
        .map_err(|e| e.to_string())?
        .encrypted();
    let mut f = if chiffree {
        let mdp = mdp.ok_or_else(|| "entrée chiffrée : mot de passe requis".to_string())?;
        archive.by_index_decrypt(index, mdp.as_bytes())
    } else {
        archive.by_index(index)
    }
    .map_err(erreur_zip_lisible)?;
    let mut h = blake3::Hasher::new();
    let mut tampon = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        match f.read(&mut tampon) {
            Ok(0) => break,
            Ok(n) => {
                h.update(&tampon[..n]);
                total += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                return Err(if chiffree {
                    format!("mot de passe incorrect ou données altérées ({e})")
                } else {
                    format!("données altérées ({e})")
                })
            }
        }
    }
    Ok((total, *h.finalize().as_bytes()))
}

fn erreur_zip_lisible(e: ZipError) -> String {
    match e {
        ZipError::InvalidPassword => "mot de passe incorrect".to_string(),
        autre => autre.to_string(),
    }
}

/// Lit le commentaire (marqueur) d'une archive ZIP ; `None` si elle n'en a pas.
pub fn lire_marqueur(chemin: &Path) -> Result<Option<String>> {
    let f = std::fs::File::open(chemin).map_err(|e| Erreur::io(chemin, e))?;
    let archive = ZipArchive::new(std::io::BufReader::new(f))
        .map_err(|e| Erreur::Archive(format!("archive illisible ({}) : {e}", chemin.display())))?;
    let c = archive.comment();
    if c.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from_utf8_lossy(c).into_owned()))
    }
}

/// Liste les entrées d'une archive ; `verifier` relit et déchiffre chaque
/// entrée avec le mot de passe `mdp` ou, à défaut, avec celui des secrets du
/// `coffre` qui l'ouvre (essayés dans l'ordre des noms). Un mot de passe faux
/// ou absent, ou une entrée altérée, donne une erreur claire ; aucun mot de
/// passe n'apparaît dans les messages.
pub fn lister_archive(
    chemin: &Path,
    coffre: Option<&Coffre>,
    mdp: Option<&str>,
    verifier: bool,
) -> Result<Vec<EntreeArchive>> {
    let f = std::fs::File::open(chemin).map_err(|e| Erreur::io(chemin, e))?;
    let mut archive = ZipArchive::new(std::io::BufReader::new(f))
        .map_err(|e| Erreur::Archive(format!("archive illisible ({}) : {e}", chemin.display())))?;
    let infos = lire_infos(&mut archive).map_err(Erreur::Archive)?;
    let nom_de = |i: &InfoEntree| {
        i.nom
            .clone()
            .unwrap_or_else(|| String::from_utf8_lossy(&i.nom_raw).into_owned())
    };
    if verifier {
        let mut candidats: Vec<Zeroizing<String>> = match (mdp, coffre) {
            (Some(m), _) => vec![Zeroizing::new(m.to_string())],
            (None, Some(c)) => c
                .noms()
                .iter()
                .filter_map(|n| c.lire(n).ok())
                .map(|s| Zeroizing::new(s.mot_de_passe().to_string()))
                .collect(),
            (None, None) => Vec::new(),
        };
        for info in infos.iter().filter(|i| !i.est_dossier) {
            let nom = nom_de(info);
            if !info.chiffree {
                relire_entree(&mut archive, info.index, None)
                    .map_err(|m| Erreur::Archive(format!("entrée « {nom} » : {m}")))?;
                continue;
            }
            if candidats.is_empty() {
                return Err(Erreur::Archive(format!(
                    "entrée « {nom} » chiffrée : mot de passe requis"
                )));
            }
            let mut ouverte = false;
            for i in 0..candidats.len() {
                if relire_entree(&mut archive, info.index, Some(candidats[i].as_str())).is_ok() {
                    // Le mot de passe qui fonctionne est essayé en premier ensuite.
                    candidats.swap(0, i);
                    ouverte = true;
                    break;
                }
            }
            if !ouverte {
                return Err(Erreur::Archive(format!(
                    "entrée « {nom} » : mot de passe incorrect ou données altérées"
                )));
            }
        }
    }
    Ok(infos
        .iter()
        .map(|i| EntreeArchive {
            nom: nom_de(i),
            est_dossier: i.est_dossier,
            taille: i.taille,
            taille_compressee: i.taille_comp,
            mtime: i.mtime.unwrap_or(0),
            chiffree: i.chiffree,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profil::Mode;
    use crate::secrets::Secret;
    use std::io::Cursor;
    use std::time::{Duration, UNIX_EPOCH};

    fn meta(t: u64) -> MetaSource {
        MetaSource {
            taille: 0,
            mtime: UNIX_EPOCH + Duration::from_secs(t),
        }
    }

    fn reglages(niveau: u32, mdp: Option<&str>) -> Reglages {
        Reglages {
            niveau,
            mdp: mdp.map(|m| Zeroizing::new(m.to_string())),
            non_compresses: ["png".to_string()].into_iter().collect(),
            verifier: true,
        }
    }

    #[test]
    fn sans_compression_pas_de_destination() {
        let p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        assert!(ouvrir_destination(&p, None).unwrap().is_none());
    }

    #[test]
    fn compression_ouvre_les_deux_destinations() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.compression.mode = ModeCompression::Unique;
        let d = ouvrir_destination(&p, None).unwrap().unwrap();
        assert!(d.description().contains("archive"));
        p.compression.mode = ModeCompression::ParFichier;
        assert!(ouvrir_destination(&p, None).unwrap().is_some());
    }

    #[test]
    fn mot_de_passe_introuvable_ou_sans_coffre_sans_fuite() {
        let mut p = Profil::nouveau("t", "g", "d", Mode::Sauvegarde);
        p.compression.mode = ModeCompression::Unique;
        p.compression.chiffrement = Chiffrement::Aes256;
        p.compression.mot_de_passe = "cle".into();
        let Err(e) = ouvrir_destination(&p, None) else {
            panic!("un coffre est exigé");
        };
        assert!(matches!(e, Erreur::Secret(_)), "{e}");
        let coffre = Coffre::en_memoire();
        let Err(e) = ouvrir_destination(&p, Some(&coffre)) else {
            panic!("secret introuvable");
        };
        assert!(e.to_string().contains("introuvable"), "{e}");
        let mut coffre = Coffre::en_memoire();
        coffre
            .definir("cle", Secret::nouveau("u", "tres-secret"))
            .unwrap();
        assert!(ouvrir_destination(&p, Some(&coffre)).is_ok());
    }

    #[test]
    fn noms_valides_et_invalides() {
        for bon in ["a", "a/b.txt", "dossier/", "é/ü.txt", "a b/c d"] {
            assert!(nom_valide(bon), "{bon}");
        }
        for mauvais in [
            "", "/", "/abs", "../x", "a/../b", "a//b", "./a", "C:/x", "c:x", "a\\b", "a/./b",
            "a\0b",
        ] {
            assert!(!nom_valide(mauvais), "{mauvais:?}");
        }
        assert_eq!(cle_nom("Dossier/Sous/"), "dossier/sous");
    }

    #[test]
    fn methode_selon_niveau_et_extension() {
        let r = reglages(6, None);
        assert!(r.est_stocke("photo.PNG"));
        assert!(!r.est_stocke("texte.txt"));
        assert!(!r.est_stocke("png")); // pas d'extension
        assert!(!r.est_stocke(".png")); // fichier caché, pas une extension
        assert!(reglages(0, None).est_stocke("texte.txt"));
    }

    /// Écrit une archive en mémoire avec `ecrire_entree`.
    fn archive_en_memoire(reglages: &Reglages, entrees: &[(&str, &[u8], u64)]) -> Cursor<Vec<u8>> {
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        for (nom, contenu, t) in entrees {
            let mut src = Cursor::new(contenu.to_vec());
            let m = MetaSource {
                taille: contenu.len() as u64,
                mtime: UNIX_EPOCH + Duration::from_secs(*t),
            };
            ecrire_entree(&mut zw, reglages, nom, &mut src, &m).unwrap();
        }
        zw.finish().unwrap()
    }

    #[test]
    fn aller_retour_stocke_deflate_et_dates_exactes() {
        for niveau in [0, 1, 6, 9] {
            let r = reglages(niveau, None);
            let contenu = vec![b'x'; 10_000];
            let c = archive_en_memoire(&r, &[("a.txt", &contenu, 1_700_000_123)]);
            let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
            let infos = lire_infos(&mut a).unwrap();
            assert_eq!(infos.len(), 1);
            assert_eq!(infos[0].taille, 10_000);
            assert_eq!(infos[0].mtime, Some(1_700_000_123), "date exacte (NTFS)");
            if niveau > 0 {
                assert!(infos[0].taille_comp < 1_000, "compressé au niveau {niveau}");
            } else {
                assert_eq!(infos[0].taille_comp, 10_000);
            }
            let (n, h) = relire_entree(&mut a, 0, None).unwrap();
            assert_eq!(n, 10_000);
            assert_eq!(h, *blake3::hash(&contenu).as_bytes());
        }
    }

    #[test]
    fn date_impaire_et_ancienne_restent_exactes() {
        let r = reglages(6, None);
        // Seconde impaire (la date DOS arrondit) ; date avant 1980 (hors plage DOS).
        let c = archive_en_memoire(&r, &[("a", b"1", 1_700_000_001), ("b", b"2", 86_400)]);
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let infos = lire_infos(&mut a).unwrap();
        assert_eq!(infos[0].mtime, Some(1_700_000_001));
        assert_eq!(infos[1].mtime, Some(86_400));
    }

    #[test]
    fn repli_sur_la_date_dos_sans_champ_etendu() {
        // Archive écrite sans aucun champ supplémentaire de date : repli DOS.
        let dos = horodatage::unix_vers_dos(1_700_000_000).unwrap();
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        zw.start_file("a", SimpleFileOptions::default().last_modified_time(dos))
            .unwrap();
        zw.write_all(b"x").unwrap();
        let c = zw.finish().unwrap();
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let t = lire_infos(&mut a).unwrap()[0].mtime.unwrap();
        assert!((0..=1).contains(&(1_700_000_000 - t)), "{t}");
    }

    #[test]
    fn chiffrement_aes_aller_retour_et_mauvais_mot_de_passe() {
        let r = reglages(6, Some("sésame"));
        let c = archive_en_memoire(
            &r,
            &[("secret.txt", b"contenu confidentiel", 1_700_000_000)],
        );
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let infos = lire_infos(&mut a).unwrap();
        assert!(infos[0].chiffree);
        let (n, h) = relire_entree(&mut a, 0, Some("sésame")).unwrap();
        assert_eq!(n, 20);
        assert_eq!(h, *blake3::hash(b"contenu confidentiel").as_bytes());
        let e = relire_entree(&mut a, 0, Some("faux")).unwrap_err();
        assert!(e.contains("incorrect"), "{e}");
        assert!(!e.contains("faux") && !e.contains("sésame"));
        let e = relire_entree(&mut a, 0, None).unwrap_err();
        assert!(e.contains("mot de passe requis"), "{e}");
    }

    #[test]
    fn zip64_force_relisible() {
        let r = reglages(6, None);
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        // Taille annoncée au-dessus du seuil : `large_file(true)`, ZIP64 forcé.
        let m = MetaSource {
            taille: SEUIL_ZIP64,
            mtime: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        };
        let mut src = Cursor::new(b"petit contenu".to_vec());
        ecrire_entree(&mut zw, &r, "gros.bin", &mut src, &m).unwrap();
        let c = zw.finish().unwrap();
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let (n, _) = relire_entree(&mut a, 0, None).unwrap();
        assert_eq!(n, 13);
        let f = a.by_index_raw(0).unwrap();
        assert!(f.version_needed() >= 45, "ZIP64 annoncé");
    }

    #[test]
    fn plus_de_65535_entrees_zip64() {
        let r = Reglages {
            verifier: false,
            ..reglages(0, None)
        };
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        let n = 70_000usize;
        for i in 0..n {
            let nom = format!("d{}/f{i}.txt", i % 50);
            let mut src = Cursor::new(i.to_string().into_bytes());
            let m = MetaSource {
                taille: 0,
                mtime: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            };
            ecrire_entree(&mut zw, &r, &nom, &mut src, &m).unwrap();
        }
        let c = zw.finish().unwrap();
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        assert_eq!(a.len(), n);
        let infos = lire_infos(&mut a).unwrap();
        assert_eq!(infos.len(), n);
        assert_eq!(infos[69_999].nom.as_deref(), Some("d49/f69999.txt"));
        let mut s = String::new();
        a.by_name("d49/f69999.txt")
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "69999");
    }

    #[test]
    fn source_defaillante_retire_l_entree_et_garde_l_archive() {
        struct Casse(usize);
        impl Read for Casse {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Err(std::io::Error::other("disque débranché"));
                }
                self.0 -= 1;
                b[0] = b'z';
                Ok(1)
            }
        }
        let r = reglages(6, None);
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        let m = meta(1_700_000_000);
        ecrire_entree(
            &mut zw,
            &r,
            "avant.txt",
            &mut Cursor::new(b"1".to_vec()),
            &m,
        )
        .unwrap();
        let e = ecrire_entree(&mut zw, &r, "casse.txt", &mut Casse(5), &m);
        assert!(matches!(e, Err(EchecEntree::Entree(_))));
        ecrire_entree(
            &mut zw,
            &r,
            "apres.txt",
            &mut Cursor::new(b"3".to_vec()),
            &m,
        )
        .unwrap();
        let c = zw.finish().unwrap();
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let noms: Vec<_> = lire_infos(&mut a)
            .unwrap()
            .into_iter()
            .filter_map(|i| i.nom)
            .collect();
        assert_eq!(noms, ["avant.txt", "apres.txt"]);
        let mut s = String::new();
        a.by_name("apres.txt")
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "3");
    }

    #[test]
    fn noms_utf8_conserves() {
        let r = reglages(6, None);
        let c = archive_en_memoire(&r, &[("Éléphant/日本語 ✓.txt", b"ok", 1_700_000_000)]);
        let mut a = ZipArchive::new(Cursor::new(c.into_inner())).unwrap();
        let infos = lire_infos(&mut a).unwrap();
        assert_eq!(infos[0].nom.as_deref(), Some("Éléphant/日本語 ✓.txt"));
    }
}
