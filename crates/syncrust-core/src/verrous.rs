//! Lecture des fichiers sources : verrous, réessais, instantané VSS, lecture de
//! sauvegarde.
//!
//! Lot 0 : types et signatures figés, [`classer_echec`] complet ; [`LecteurSource`]
//! est un BOUCHON qui copie directement. Le lot B ajoute la chaîne de lecture
//! (réessais, instantané, privilège de sauvegarde).
//!
//! Règle critique (plan v0.3 §3.1) : la date posée sur la destination est celle
//! du fichier RÉELLEMENT LU (instantané compris), lue AVANT la copie.
//! [`ContenuCopie::mtime`] la porte ; l'exécuteur n'utilise jamais une autre date.

use crate::profil::Verrous;
use crate::vss::Instantanes;
use serde::Serialize;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use crate::win::{ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

/// D'où le contenu d'un fichier a été lu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OrigineLecture {
    /// Fichier vivant, lecture ordinaire.
    Directe,
    /// Instantané VSS.
    Instantane,
    /// Privilège de sauvegarde (`FILE_FLAG_BACKUP_SEMANTICS`).
    Sauvegarde,
    /// Lien physique (aucune lecture : le contenu existe déjà à destination).
    LienPhysique,
}

/// Résultat d'une copie par [`LecteurSource::copier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContenuCopie {
    /// Octets copiés.
    pub octets: u64,
    /// Date de modification du fichier effectivement lu, lue AVANT la copie.
    pub mtime: SystemTime,
    pub origine: OrigineLecture,
    /// Nombre TOTAL de tentatives de lecture (1 = réussi du premier coup) ;
    /// `reessais` du rapport = somme de `tentatives - 1`.
    pub tentatives: u32,
}

/// Fichier ouvert en lecture par [`LecteurSource::ouvrir`].
#[derive(Debug)]
pub struct Lecture {
    pub fichier: std::fs::File,
    pub taille: u64,
    /// Date de modification du fichier effectivement ouvert.
    pub mtime: SystemTime,
    pub origine: OrigineLecture,
}

/// Nature d'un échec d'ouverture ou de lecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatureEchec {
    /// Fichier utilisé par un autre processus (Win32 32 ou 33) : réessayer, ou
    /// lire depuis un instantané.
    Verrou,
    /// Accès refusé (Win32 5) : lecture de sauvegarde possible.
    AccesRefuse,
    Autre,
}

/// Classe une erreur d'E/S (fonction pure) : codes Win32 32 et 33 donnent
/// [`NatureEchec::Verrou`], le code 5 et `PermissionDenied` donnent
/// [`NatureEchec::AccesRefuse`].
pub fn classer_echec(e: &io::Error) -> NatureEchec {
    match e.raw_os_error().and_then(|c| u32::try_from(c).ok()) {
        Some(ERROR_SHARING_VIOLATION) | Some(ERROR_LOCK_VIOLATION) => NatureEchec::Verrou,
        Some(ERROR_ACCESS_DENIED) => NatureEchec::AccesRefuse,
        _ if e.kind() == io::ErrorKind::PermissionDenied => NatureEchec::AccesRefuse,
        _ => NatureEchec::Autre,
    }
}

/// Lit les fichiers sources selon la configuration `verrous` du profil et les
/// instantanés disponibles.
pub struct LecteurSource<'a> {
    #[allow(dead_code)] // lu par le lot B (réessais, mode VSS, lecture de sauvegarde)
    cfg: &'a Verrous,
    instantanes: &'a Instantanes,
}

impl<'a> LecteurSource<'a> {
    pub fn nouveau(cfg: &'a Verrous, instantanes: &'a Instantanes) -> Self {
        LecteurSource { cfg, instantanes }
    }

    /// Racine de lecture équivalente à `racine` (celle de l'instantané qui la
    /// couvre, sinon `racine`) : utile à un exécuteur qui n'a que le lecteur.
    pub fn racine_lecture(&self, racine: &Path) -> std::path::PathBuf {
        self.instantanes.racine_lecture(racine)
    }

    /// Copie `src` vers `dst` (fichier). Bouchon : `fs::copy`, avec la date de
    /// `src` lue AVANT la copie, origine `Directe`, une tentative.
    pub fn copier(&self, src: &Path, dst: &Path) -> io::Result<ContenuCopie> {
        let mtime = std::fs::metadata(src)?.modified()?;
        let octets = std::fs::copy(src, dst)?;
        Ok(ContenuCopie {
            octets,
            mtime,
            origine: OrigineLecture::Directe,
            tentatives: 1,
        })
    }

    /// Ouvre `src` en lecture (pour un flux : archive, hachage). Bouchon :
    /// ouverture directe.
    pub fn ouvrir(&self, src: &Path) -> io::Result<Lecture> {
        let fichier = std::fs::File::open(src)?;
        let meta = fichier.metadata()?;
        Ok(Lecture {
            taille: meta.len(),
            mtime: meta.modified()?,
            fichier,
            origine: OrigineLecture::Directe,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classement_des_echecs() {
        let e = |c| io::Error::from_raw_os_error(c);
        assert_eq!(classer_echec(&e(32)), NatureEchec::Verrou);
        assert_eq!(classer_echec(&e(33)), NatureEchec::Verrou);
        assert_eq!(classer_echec(&e(5)), NatureEchec::AccesRefuse);
        assert_eq!(classer_echec(&e(2)), NatureEchec::Autre);
        assert_eq!(
            classer_echec(&io::Error::from(io::ErrorKind::PermissionDenied)),
            NatureEchec::AccesRefuse
        );
        assert_eq!(classer_echec(&io::Error::other("x")), NatureEchec::Autre);
    }

    #[test]
    fn copie_directe_avec_date_lue_avant() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("s.txt");
        std::fs::write(&src, b"abc").unwrap();
        let date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(date)
            .unwrap();
        let (cfg, inst) = (Verrous::default(), Instantanes::aucun());
        let l = LecteurSource::nouveau(&cfg, &inst);
        let dst = d.path().join("d.txt");
        let c = l.copier(&src, &dst).unwrap();
        assert_eq!(
            (c.octets, c.mtime, c.origine, c.tentatives),
            (3, date, OrigineLecture::Directe, 1)
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"abc");
        let lec = l.ouvrir(&src).unwrap();
        assert_eq!((lec.taille, lec.mtime), (3, date));
    }
}
