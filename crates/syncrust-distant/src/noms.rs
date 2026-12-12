//! Traduction des noms entre un serveur et Windows, commune aux clients FTP et
//! SFTP (décision du 11/12/2026, issue de la spécification C ;
//! `docs/PLAN_v0.4.md` §15). Le masquage des secrets est dans [`crate::masque`].
//!
//! # Traduction (`distant.*.traduire_noms`, vrai par défaut)
//!
//! À la lecture du serveur ([`traduire`]), `: * ? " < > |` et les espaces
//! finales deviennent `%3A %2A %3F %22 %3C %3E %7C %20`, et `%` devient `%25` :
//! la traduction est injective (deux noms distants distincts donnent deux noms
//! locaux distincts) et réversible. À l'envoi ([`retraduire`]), le nom est
//! retraduit. Un nom local qui ne survit pas à l'aller-retour (`100%.txt` : un
//! `%` qui n'introduit pas l'un de ces codes) est refusé : sinon il serait écrit
//! sous un nom que la liste suivante présenterait autrement (`100%25.txt`), ce
//! qui ferait recopier puis supprimer le fichier à chaque passage.
//!
//! Les suffixes réservés (`.syncrust.tmp`, `.ancien.syncrust.tmp`) sont
//! détachés avant la traduction : `fin .syncrust.tmp` (serveur) et
//! `fin%20.syncrust.tmp` (moteur) se correspondent comme `fin ` et `fin%20`.
//! Les codes sont reconnus sans égard à la casse (`%3a` comme `%3A`).

/// Suffixes réservés (temporaire, mise de côté) : la traduction porte sur le
/// nom qui les précède, pour que `fin .syncrust.tmp` (serveur) et
/// `fin%20.syncrust.tmp` (moteur) se correspondent comme `fin ` et `fin%20`.
const SUFFIXES: [&str; 2] = [".ancien.syncrust.tmp", ".syncrust.tmp"];

/// Sépare un nom en (base, suffixes réservés en fin de nom).
fn separer(nom: &str) -> (&str, &str) {
    let mut base = nom;
    'boucle: loop {
        for s in SUFFIXES {
            let (n, k) = (base.len(), s.len());
            if n > k && base.is_char_boundary(n - k) && base[n - k..].eq_ignore_ascii_case(s) {
                base = &base[..n - k];
                continue 'boucle;
            }
        }
        break;
    }
    (base, &nom[base.len()..])
}

/// [`traduire_simple`] appliquée au nom sans ses suffixes réservés.
pub fn traduire(nom: &str) -> String {
    let (base, suffixes) = separer(nom);
    format!("{}{suffixes}", traduire_simple(base))
}

/// [`retraduire_simple`] appliquée au nom sans ses suffixes réservés.
pub fn retraduire(nom: &str) -> Option<String> {
    let (base, suffixes) = separer(nom);
    retraduire_simple(base).map(|b| format!("{b}{suffixes}"))
}

/// Caractères traduits partout dans le nom (en plus de `%`).
const INTERDITS: [char; 7] = [':', '*', '?', '"', '<', '>', '|'];

/// Nom tel que le serveur le donne → nom vu par le moteur.
fn traduire_simple(nom: &str) -> String {
    let fin = nom.trim_end_matches(' ').len();
    let mut sortie = String::with_capacity(nom.len() + 8);
    for (i, c) in nom.char_indices() {
        match c {
            '%' => sortie.push_str("%25"),
            ' ' if i >= fin => sortie.push_str("%20"),
            c if INTERDITS.contains(&c) => {
                sortie.push_str(&format!("%{:02X}", c as u32));
            }
            c => sortie.push(c),
        }
    }
    sortie
}

/// Nom vu par le moteur → nom sur le serveur. Les codes sont reconnus sans
/// égard à la casse (`%3a` comme `%3A`). `None` : le nom ne survit pas à
/// l'aller-retour (voir l'en-tête du module).
fn retraduire_simple(nom: &str) -> Option<String> {
    let octets = nom.as_bytes();
    let mut sortie = String::with_capacity(nom.len());
    let mut i = 0;
    while i < octets.len() {
        if octets[i] == b'%' {
            let code = nom.get(i + 1..i + 3)?;
            let c = match code.to_ascii_uppercase().as_str() {
                "25" => '%',
                "3A" => ':',
                "2A" => '*',
                "3F" => '?',
                "22" => '"',
                "3C" => '<',
                "3E" => '>',
                "7C" => '|',
                "20" => ' ',
                _ => return None,
            };
            sortie.push(c);
            i += 3;
        } else {
            // Caractère UTF-8 complet.
            let c = nom[i..].chars().next()?;
            sortie.push(c);
            i += c.len_utf8();
        }
    }
    // Aller-retour exact à la casse des codes près : un caractère interdit
    // brut, ou une espace « %20 » qui ne serait pas finale, est refusé.
    traduire_simple(&sortie)
        .eq_ignore_ascii_case(nom)
        .then_some(sortie)
}

/// Message de refus d'un nom local sans antécédent sur le serveur.
pub fn refus(nom: &str) -> String {
    format!(
        "nom « {nom} » non transposable sur le serveur : un « % » n'y est permis que dans %25, \
         %3A, %2A, %3F, %22, %3C, %3E, %7C et %20 final (renommez-le ou désactivez traduire_noms)"
    )
}

/// Retraduit un composant de chemin ; `Err` : message de [`refus`].
pub fn composant_vers_serveur(nom: &str) -> Result<String, String> {
    retraduire(nom).ok_or_else(|| refus(nom))
}

/// Retraduit chaque composant d'un chemin relatif (`a/b`) ; les composants
/// vides sont ignorés.
pub fn chemin_vers_serveur(chemin: &str) -> Result<String, String> {
    chemin
        .split('/')
        .filter(|c| !c.is_empty())
        .map(composant_vers_serveur)
        .collect::<Result<Vec<_>, _>>()
        .map(|v| v.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traduction_et_retraduction() {
        let cas = [
            ("a:b.txt", "a%3Ab.txt"),
            ("q?*\"<>|", "q%3F%2A%22%3C%3E%7C"),
            ("100%.txt", "100%25.txt"),
            ("fin ", "fin%20"),
            ("fin  ", "fin%20%20"),
            (" a b ", " a b%20"),
            ("été", "été"),
            ("%3A", "%253A"),
        ];
        for (serveur, moteur) in cas {
            assert_eq!(traduire(serveur), moteur, "{serveur:?}");
            assert_eq!(retraduire(moteur).as_deref(), Some(serveur), "{moteur:?}");
        }
        assert_eq!(retraduire("a%3ab").as_deref(), Some("a:b"));
        // Suffixes réservés : la traduction porte sur le nom qui les précède.
        for (serveur, moteur) in [
            ("fin .syncrust.tmp", "fin%20.syncrust.tmp"),
            ("fin .ancien.syncrust.tmp", "fin%20.ancien.syncrust.tmp"),
            (
                "a:b.syncrust.tmp.syncrust.tmp",
                "a%3Ab.syncrust.tmp.syncrust.tmp",
            ),
        ] {
            assert_eq!(traduire(serveur), moteur);
            assert_eq!(retraduire(moteur).as_deref(), Some(serveur));
        }
    }

    #[test]
    fn noms_locaux_sans_aller_retour_refuses() {
        for n in ["100%.txt", "a%", "a%4", "a%41", "a%20b", "a:b", "fin "] {
            assert_eq!(retraduire(n), None, "{n:?}");
        }
        assert_eq!(retraduire("normal.txt").as_deref(), Some("normal.txt"));
    }

    #[test]
    fn chemins() {
        assert_eq!(chemin_vers_serveur("a%3Ab/c%3F").unwrap(), "a:b/c?");
        assert_eq!(chemin_vers_serveur("").unwrap(), "");
        let e = chemin_vers_serveur("ok/100%.txt").unwrap_err();
        assert!(
            e.contains("traduire_noms") && e.contains("non transposable"),
            "{e}"
        );
        assert_eq!(
            chemin_vers_serveur("d%20/fin%20.syncrust.tmp").unwrap(),
            "d /fin .syncrust.tmp"
        );
    }
}
