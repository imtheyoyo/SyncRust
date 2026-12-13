//! Aléa du système : mots de passe, phrases et clés de test.

use russh::keys::ssh_key::rand_core::{TryCryptoRng, TryRng};
use std::convert::Infallible;
use zeroize::Zeroizing;

/// Générateur adossé à l'aléa du système d'exploitation.
///
/// Si le système ne fournit pas d'aléa, le processus s'interrompt : mieux
/// vaut arrêter un serveur de test que lui faire produire des secrets
/// prévisibles (même choix que `OsRng` de la bibliothèque `rand`).
pub(crate) struct AleaSysteme;

fn remplir(dst: &mut [u8]) {
    if getrandom::fill(dst).is_err() {
        std::process::abort();
    }
}

impl TryRng for AleaSysteme {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut o = [0u8; 4];
        remplir(&mut o);
        Ok(u32::from_le_bytes(o))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut o = [0u8; 8];
        remplir(&mut o);
        Ok(u64::from_le_bytes(o))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        remplir(dst);
        Ok(())
    }
}

impl TryCryptoRng for AleaSysteme {}

const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Chaîne aléatoire alphanumérique de `n` caractères (sans biais de modulo).
pub(crate) fn chaine_aleatoire(n: usize) -> Zeroizing<String> {
    let mut sortie = Zeroizing::new(String::with_capacity(n));
    let mut tampon = [0u8; 64];
    while sortie.len() < n {
        remplir(&mut tampon);
        for &o in tampon.iter() {
            // 248 = 62 × 4 : on rejette le reste pour rester uniforme.
            if o < 248 && sortie.len() < n {
                sortie.push(ALPHABET[(o % 62) as usize] as char);
            }
        }
    }
    sortie
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chaines_de_la_bonne_taille_et_differentes() {
        let a = chaine_aleatoire(24);
        let b = chaine_aleatoire(24);
        assert_eq!(a.len(), 24);
        assert_ne!(*a, *b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
