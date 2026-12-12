//! Masquage des secrets (`docs/PLAN_v0.4.md` §6.3) : toute chaîne venant d'un
//! client ou d'un serveur (erreur de bibliothèque, réponse du serveur) passe
//! par [`masquer`] avant le journal, le rapport ou une erreur.

/// Remplace chaque occurrence de chaque secret non vide par `***`. Les secrets
/// les plus longs sont traités d'abord (un secret contenu dans un autre ne
/// laisse pas de reste du plus long).
pub fn masquer(texte: &str, secrets: &[&str]) -> String {
    let mut tries: Vec<&str> = secrets.iter().copied().filter(|s| !s.is_empty()).collect();
    tries.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut sortie = texte.to_string();
    for s in tries {
        if sortie.contains(s) {
            sortie = sortie.replace(s, "***");
        }
    }
    sortie
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remplace_chaque_occurrence() {
        assert_eq!(
            masquer("530 mdp refusé : Secr3t (Secr3t)", &["Secr3t"]),
            "530 mdp refusé : *** (***)"
        );
    }

    #[test]
    fn secrets_vides_ignores_et_plus_long_d_abord() {
        assert_eq!(masquer("abc", &[""]), "abc");
        assert_eq!(
            masquer("xx-motdepasse-xx", &["mot", "motdepasse"]),
            "xx-***-xx"
        );
        assert_eq!(masquer("rien", &[]), "rien");
    }
}
