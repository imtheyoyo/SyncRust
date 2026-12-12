//! Traduction des noms entre un serveur et Windows (décision du 11/12/2026,
//! issue de la spécification C).
//!
//! - **Lecture** ([`vers_local`]) : `%` devient `%25`, puis `: * ? " < > |`
//!   deviennent `%3A %2A %3F %22 %3C %3E %7C`, et une espace finale devient
//!   `%20`. La traduction est injective : deux noms distants distincts donnent
//!   deux noms locaux distincts.
//! - **Envoi** ([`vers_serveur`]) : retraduction. Seul un nom qui est
//!   l'image exacte d'un nom distant est accepté. Un nom local comme
//!   `100%.txt` (un `%` qui n'introduit pas l'un des codes) n'a pas
//!   d'antécédent : il est refusé, sinon il reviendrait du serveur sous un
//!   autre nom (`100%25.txt`) et serait recopié, voire supprimé, à chaque
//!   passage.
//!
//! Désactivable par profil (`distant.*.traduire_noms = false`) : les noms
//! passent alors tels quels dans les deux sens.

/// Caractères traduits partout dans le nom, avec leur code.
const TRADUITS: [(char, &str); 7] = [
    (':', "%3A"),
    ('*', "%2A"),
    ('?', "%3F"),
    ('"', "%22"),
    ('<', "%3C"),
    ('>', "%3E"),
    ('|', "%7C"),
];

/// Nom distant → nom présenté au moteur.
pub fn vers_local(nom: &str) -> String {
    let mut sortie = String::with_capacity(nom.len() + 8);
    for c in nom.chars() {
        if c == '%' {
            sortie.push_str("%25");
        } else if let Some((_, code)) = TRADUITS.iter().find(|(x, _)| *x == c) {
            sortie.push_str(code);
        } else {
            sortie.push(c);
        }
    }
    if sortie.ends_with(' ') {
        sortie.pop();
        sortie.push_str("%20");
    }
    sortie
}

/// Nom présenté au moteur → nom distant. `Err` : le nom n'est l'image
/// d'aucun nom distant (message prêt pour une erreur de fichier).
pub fn vers_serveur(nom: &str) -> Result<String, String> {
    let mut sortie = String::with_capacity(nom.len());
    let mut reste = nom;
    while let Some(i) = reste.find('%') {
        sortie.push_str(&reste[..i]);
        let code = reste.get(i..i + 3).unwrap_or("");
        let c = match code {
            "%25" => '%',
            "%20" => ' ',
            _ => match TRADUITS.iter().find(|(_, x)| *x == code) {
                Some((c, _)) => *c,
                None => return Err(refus(nom)),
            },
        };
        sortie.push(c);
        reste = &reste[i + 3..];
    }
    sortie.push_str(reste);
    if vers_local(&sortie) == nom {
        Ok(sortie)
    } else {
        Err(refus(nom))
    }
}

fn refus(nom: &str) -> String {
    format!(
        "nom « {nom} » non représentable sur le serveur avec la traduction des noms (un « % » \
         doit introduire %25, %3A, %2A, %3F, %22, %3C, %3E, %7C ou %20 final) ; renommez le \
         fichier ou désactivez traduire_noms"
    )
}

/// Retraduit chaque composant d'un chemin relatif (`a/b`).
pub fn chemin_vers_serveur(chemin: &str) -> Result<String, String> {
    chemin
        .split('/')
        .filter(|c| !c.is_empty())
        .map(vers_serveur)
        .collect::<Result<Vec<_>, _>>()
        .map(|v| v.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_de_traduction() {
        let cas = [
            ("a:b.txt", "a%3Ab.txt"),
            ("q?*\"<>|", "q%3F%2A%22%3C%3E%7C"),
            ("100%.txt", "100%25.txt"),
            ("fin ", "fin%20"),
            ("deux  ", "deux %20"),
            (" debut", " debut"),
            ("milieu ici", "milieu ici"),
            ("été.txt", "été.txt"),
            ("%3A", "%253A"),
        ];
        for (distant, local) in cas {
            assert_eq!(vers_local(distant), local, "{distant}");
            assert_eq!(vers_serveur(local).as_deref(), Ok(distant), "{local}");
        }
    }

    #[test]
    fn noms_sans_antecedent_refuses() {
        for n in ["100%.txt", "a%3ab", "a%20b", "%41", "x%", "x%2"] {
            let e = vers_serveur(n).unwrap_err();
            assert!(e.contains("traduire_noms"), "{n} : {e}");
        }
    }

    #[test]
    fn chemins() {
        assert_eq!(chemin_vers_serveur("a%3Ab/c%3F").unwrap(), "a:b/c?");
        assert_eq!(chemin_vers_serveur("").unwrap(), "");
        assert!(chemin_vers_serveur("ok/100%.txt").is_err());
    }
}
