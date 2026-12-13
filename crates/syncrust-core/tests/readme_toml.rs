//! Les exemples TOML du README doivent rester valides : chaque bloc
//! ```` ```toml ```` est lu comme un profil (complété par les champs de base) et
//! passe la vérification de cohérence.

use syncrust_core::{champs_inconnus, Profil};

#[test]
fn les_exemples_toml_du_readme_sont_des_profils_valides() {
    // Fins de ligne normalisées : la copie Windows du dépôt peut être en CRLF.
    let readme = include_str!("../../../README.md").replace("\r\n", "\n");
    let mut nb = 0;
    let mut rest = readme.as_str();
    while let Some(debut) = rest.find("```toml\n") {
        let apres = &rest[debut + "```toml\n".len()..];
        let fin = apres.find("```").expect("bloc toml non fermé");
        let bloc = &apres[..fin];
        // Un bloc qui commence par `nom = ` est un profil complet (exemples
        // distants : les champs `gauche` et `droite` y sont des URL) ; les
        // autres s'ajoutent aux champs de base.
        let texte = if bloc.starts_with("nom = ") {
            bloc.to_string()
        } else {
            format!("nom = \"t\"\ngauche = \"a\"\ndroite = \"b\"\nmode = \"sauvegarde\"\n{bloc}")
        };
        let p: Profil = toml::from_str(&texte).unwrap_or_else(|e| panic!("{e}\n{texte}"));
        p.verifier_coherence()
            .unwrap_or_else(|e| panic!("{e}\n{texte}"));
        let brut: serde_json::Value = toml::from_str(&texte).unwrap();
        assert_eq!(
            champs_inconnus(&brut),
            Vec::<String>::new(),
            "champ inconnu dans l'exemple :\n{texte}"
        );
        nb += 1;
        rest = &apres[fin..];
    }
    assert!(nb >= 10, "{nb} blocs TOML trouvés");
}
