//! Confinement des serveurs à leur racine.
//!
//! - les chemins reçus sont normalisés lexicalement ; `..`, NUL, antislash et
//!   caractères de contrôle sont refusés ;
//! - aucun lien n'est suivi : un composant existant qui est un lien est refusé
//!   (le dernier peut être désigné lui-même pour `lstat`, `remove`) ;
//! - le chemin canonique du plus long préfixe existant est vérifié sous la
//!   racine avant chaque accès.

use std::io;
use std::path::{Path, PathBuf};

/// Raison du refus d'un chemin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErreurChemin {
    /// `..`, caractère interdit ou nom invalide.
    Invalide,
    /// Un composant existant est un lien (jamais suivi).
    Lien,
    /// Le chemin canonique sort de la racine.
    HorsRacine,
}

/// Que faire d'un lien en dernier composant ?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DernierLien {
    /// Refusé comme les autres.
    Refuser,
    /// Désigné lui-même (jamais sa cible).
    Designer,
}

/// Racine confinée d'un serveur.
#[derive(Debug, Clone)]
pub(crate) struct Racine {
    base: PathBuf,
}

impl Racine {
    /// Crée le dossier au besoin et retient son chemin canonique.
    pub(crate) fn nouvelle(dossier: &Path) -> io::Result<Racine> {
        std::fs::create_dir_all(dossier)?;
        Ok(Racine {
            base: dossier.canonicalize()?,
        })
    }

    pub(crate) fn base(&self) -> &Path {
        &self.base
    }

    /// Chemin virtuel absolu (`/a/b`) de `arg` relatif à `cwd` (virtuel).
    pub(crate) fn normaliser(cwd: &str, arg: &str) -> Result<String, ErreurChemin> {
        let mut composants: Vec<&str> = if arg.starts_with('/') {
            Vec::new()
        } else {
            cwd.split('/').filter(|c| !c.is_empty()).collect()
        };
        for c in arg.split('/') {
            match c {
                "" | "." => {}
                ".." => return Err(ErreurChemin::Invalide),
                c if nom_interdit(c) => return Err(ErreurChemin::Invalide),
                c => composants.push(c),
            }
        }
        Ok(format!("/{}", composants.join("/")))
    }

    /// Parent virtuel (la racine est son propre parent) : sert à `CDUP`.
    pub(crate) fn parent_virtuel(virt: &str) -> String {
        let mut c: Vec<&str> = virt.split('/').filter(|c| !c.is_empty()).collect();
        c.pop();
        format!("/{}", c.join("/"))
    }

    /// Chemin réel d'un chemin virtuel normalisé, vérifié.
    pub(crate) fn reel(&self, virt: &str, dernier: DernierLien) -> Result<PathBuf, ErreurChemin> {
        let composants: Vec<&str> = virt.split('/').filter(|c| !c.is_empty()).collect();
        let mut courant = self.base.clone();
        for (i, c) in composants.iter().enumerate() {
            if nom_interdit(c) || *c == ".." || *c == "." {
                return Err(ErreurChemin::Invalide);
            }
            courant.push(c);
            match std::fs::symlink_metadata(&courant) {
                Ok(m) if m.file_type().is_symlink() => {
                    if i + 1 == composants.len() && dernier == DernierLien::Designer {
                        return Ok(courant);
                    }
                    return Err(ErreurChemin::Lien);
                }
                Ok(_) => {}
                Err(_) => {
                    // Inexistant : les composants suivants ne peuvent pas être des liens.
                    for r in &composants[i + 1..] {
                        if nom_interdit(r) {
                            return Err(ErreurChemin::Invalide);
                        }
                        courant.push(r);
                    }
                    break;
                }
            }
        }
        self.verifier_canonique(&courant)?;
        Ok(courant)
    }

    /// Le plus long préfixe existant de `p` doit être sous la racine canonique.
    fn verifier_canonique(&self, p: &Path) -> Result<(), ErreurChemin> {
        let mut existant = p.to_path_buf();
        while !existant.exists() {
            if !existant.pop() {
                return Err(ErreurChemin::HorsRacine);
            }
        }
        match existant.canonicalize() {
            Ok(c) if c.starts_with(&self.base) => Ok(()),
            _ => Err(ErreurChemin::HorsRacine),
        }
    }
}

/// Noms refusés : antislash, NUL, contrôles (et `:` sous Windows : flux de données).
fn nom_interdit(c: &str) -> bool {
    c.chars()
        .any(|ch| ch == '\\' || ch == '\0' || ch.is_control() || (cfg!(windows) && ch == ':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation_lexicale() {
        assert_eq!(Racine::normaliser("/", "a/b").unwrap(), "/a/b");
        assert_eq!(Racine::normaliser("/x", "a//b/./c").unwrap(), "/x/a/b/c");
        assert_eq!(Racine::normaliser("/x", "/a").unwrap(), "/a");
        assert_eq!(Racine::normaliser("/x", "").unwrap(), "/x");
        for mauvais in ["..", "a/../b", "/a/..", "a\\b", "a\0b", "a\nb"] {
            assert_eq!(
                Racine::normaliser("/", mauvais),
                Err(ErreurChemin::Invalide),
                "{mauvais:?}"
            );
        }
        assert_eq!(Racine::parent_virtuel("/a/b"), "/a");
        assert_eq!(Racine::parent_virtuel("/a"), "/");
        assert_eq!(Racine::parent_virtuel("/"), "/");
    }

    #[test]
    fn chemins_reels_sous_la_racine() {
        let t = tempfile::tempdir().unwrap();
        let r = Racine::nouvelle(&t.path().join("srv")).unwrap();
        std::fs::create_dir(r.base().join("d")).unwrap();
        std::fs::write(r.base().join("d/f"), b"x").unwrap();
        let p = r.reel("/d/f", DernierLien::Refuser).unwrap();
        assert!(p.starts_with(r.base()));
        // Inexistant : accepté (création), toujours sous la racine.
        let p = r.reel("/d/nouveau/x", DernierLien::Refuser).unwrap();
        assert!(p.starts_with(r.base()));
        assert_eq!(r.reel("/", DernierLien::Refuser).unwrap(), r.base());
        assert_eq!(
            r.reel("/d/../f", DernierLien::Refuser),
            Err(ErreurChemin::Invalide)
        );
    }

    #[cfg(unix)]
    #[test]
    fn les_liens_ne_sont_jamais_suivis() {
        let t = tempfile::tempdir().unwrap();
        let dehors = t.path().join("dehors");
        std::fs::create_dir(&dehors).unwrap();
        std::fs::write(dehors.join("secret"), b"s").unwrap();
        let r = Racine::nouvelle(&t.path().join("srv")).unwrap();
        std::os::unix::fs::symlink(&dehors, r.base().join("lien")).unwrap();
        std::os::unix::fs::symlink("f", r.base().join("lien_f")).unwrap();
        assert_eq!(
            r.reel("/lien/secret", DernierLien::Refuser),
            Err(ErreurChemin::Lien)
        );
        assert_eq!(
            r.reel("/lien", DernierLien::Refuser),
            Err(ErreurChemin::Lien)
        );
        // Désigné lui-même : permis pour lstat/remove.
        assert!(r.reel("/lien", DernierLien::Designer).is_ok());
        assert_eq!(
            r.reel("/lien/secret", DernierLien::Designer),
            Err(ErreurChemin::Lien)
        );
    }
}
