//! Analyse minimale d'un message MIME reçu : en-têtes, parties, décodage
//! base64 et quoted-printable, mots encodés RFC 2047. Sert à relire un
//! message de test, pas à valider un message.

const PROFONDEUR_MAX: usize = 8;
const PARTIES_MAX: usize = 64;

/// Partie feuille d'un message.
#[derive(Debug, Clone)]
pub(crate) struct PartieBrute {
    pub type_mime: String,
    /// Nom de fichier annoncé, brut (à assainir avant tout usage disque).
    pub nom: Option<String>,
    pub piece_jointe: bool,
    pub charset: Option<String>,
    pub contenu: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct MessageBrut {
    pub en_tetes: Vec<(String, String)>,
    pub parties: Vec<PartieBrute>,
}

/// Décodage base64 (alphabet standard), espaces ignorés ; `None` si invalide.
pub(crate) fn base64_decoder(texte: &[u8]) -> Option<Vec<u8>> {
    let mut sortie = Vec::with_capacity(texte.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut fin = false;
    for &c in texte {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                fin = true;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        if fin {
            return None;
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            sortie.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(sortie)
}

fn hexa(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Quoted-printable ; `souple` : `_` vaut espace (mots encodés « Q »).
fn qp_decoder(texte: &[u8], souple: bool) -> Vec<u8> {
    let mut s = Vec::with_capacity(texte.len());
    let mut i = 0;
    while i < texte.len() {
        match texte[i] {
            b'=' if i + 2 < texte.len()
                && hexa(texte[i + 1]).is_some()
                && hexa(texte[i + 2]).is_some() =>
            {
                s.push(hexa(texte[i + 1]).unwrap_or(0) * 16 + hexa(texte[i + 2]).unwrap_or(0));
                i += 3;
            }
            b'=' if !souple && texte[i + 1..].starts_with(b"\r\n") => i += 3,
            b'=' if !souple && texte[i + 1..].starts_with(b"\n") => i += 2,
            b'_' if souple => {
                s.push(b' ');
                i += 1;
            }
            c => {
                s.push(c);
                i += 1;
            }
        }
    }
    s
}

/// Texte d'un jeu de caractères (UTF-8 ou ISO-8859-1/Windows-1252 simplifié).
pub(crate) fn texte_charset(o: &[u8], charset: Option<&str>) -> String {
    match charset.map(str::to_ascii_lowercase).as_deref() {
        Some("iso-8859-1" | "iso-8859-15" | "latin1" | "windows-1252") => {
            o.iter().map(|&b| b as char).collect()
        }
        _ => String::from_utf8_lossy(o).into_owned(),
    }
}

/// Décode les mots encodés `=?charset?B|Q?…?=` d'une valeur d'en-tête.
pub(crate) fn decoder_mots(valeur: &str) -> String {
    let mut sortie = String::new();
    let mut reste = valeur;
    let mut precedent_encode = false;
    while let Some(d) = reste.find("=?") {
        let (avant, apres) = reste.split_at(d);
        let corps = &apres[2..];
        let mut it = corps.splitn(3, '?');
        let (cs, enc, suite) = (it.next(), it.next(), it.next());
        let decode = match (cs, enc, suite) {
            (Some(cs), Some(enc), Some(suite)) if suite.contains("?=") => {
                let fin = suite.find("?=").unwrap_or(0);
                let donnees = &suite[..fin];
                let o = match enc {
                    "B" | "b" => base64_decoder(donnees.as_bytes()),
                    "Q" | "q" => Some(qp_decoder(donnees.as_bytes(), true)),
                    _ => None,
                };
                let consomme = 2 + cs.len() + 1 + enc.len() + 1 + fin + 2;
                o.map(|o| (texte_charset(&o, Some(cs)), consomme))
            }
            _ => None,
        };
        match decode {
            Some((t, consomme)) => {
                // Les blancs entre deux mots encodés ne comptent pas.
                if !(precedent_encode && avant.trim().is_empty()) {
                    sortie.push_str(avant);
                }
                sortie.push_str(&t);
                reste = &apres[consomme..];
                precedent_encode = true;
            }
            None => {
                sortie.push_str(avant);
                sortie.push_str("=?");
                reste = &apres[2..];
                precedent_encode = false;
            }
        }
    }
    sortie.push_str(reste);
    sortie
}

/// Sépare en-têtes et corps (première ligne vide) ; en-têtes dépliés.
fn separer(donnees: &[u8]) -> (Vec<(String, String)>, &[u8]) {
    let (tete, corps) = {
        let mut pos = None;
        let mut i = 0;
        while i < donnees.len() {
            if donnees[i] == b'\n' {
                if donnees[i + 1..].starts_with(b"\n") {
                    pos = Some((i + 1, i + 2));
                    break;
                }
                if donnees[i + 1..].starts_with(b"\r\n") {
                    pos = Some((i + 1, i + 3));
                    break;
                }
            }
            i += 1;
        }
        match pos {
            Some((a, b)) => (&donnees[..a], &donnees[b..]),
            None => (donnees, &donnees[donnees.len()..]),
        }
    };
    let texte = String::from_utf8_lossy(tete);
    let mut champs: Vec<(String, String)> = Vec::new();
    for ligne in texte.split('\n') {
        let ligne = ligne.trim_end_matches('\r');
        if ligne.starts_with([' ', '\t']) {
            if let Some((_, v)) = champs.last_mut() {
                v.push(' ');
                v.push_str(ligne.trim());
            }
        } else if let Some((n, v)) = ligne.split_once(':') {
            champs.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    (champs, corps)
}

fn champ<'a>(e: &'a [(String, String)], nom: &str) -> Option<&'a str> {
    e.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(nom))
        .map(|(_, v)| v.as_str())
}

/// Valeur principale et paramètres d'un en-tête `type; a=b; c="d"`.
fn parametres(v: &str) -> (String, Vec<(String, String)>) {
    let mut morceaux = Vec::new();
    let (mut cur, mut guill) = (String::new(), false);
    for c in v.chars() {
        match c {
            '"' => {
                guill = !guill;
                cur.push(c);
            }
            ';' if !guill => morceaux.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    morceaux.push(cur);
    let principal = morceaux[0].trim().to_ascii_lowercase();
    let params = morceaux[1..]
        .iter()
        .filter_map(|m| {
            let (n, val) = m.split_once('=')?;
            Some((
                n.trim().to_ascii_lowercase(),
                val.trim().trim_matches('"').to_string(),
            ))
        })
        .collect();
    (principal, params)
}

fn param<'a>(p: &'a [(String, String)], nom: &str) -> Option<&'a str> {
    p.iter().find(|(n, _)| n == nom).map(|(_, v)| v.as_str())
}

/// Nom de fichier : `filename*=utf-8''…` (RFC 2231), `filename`, puis `name`.
fn nom_fichier(disp: &[(String, String)], ct: &[(String, String)]) -> Option<String> {
    if let Some(v) = param(disp, "filename*").or_else(|| param(ct, "name*")) {
        let mut it = v.splitn(3, '\'');
        if let (Some(cs), Some(_), Some(codé)) = (it.next(), it.next(), it.next()) {
            let o = qp_decoder(codé.replace('%', "=").as_bytes(), false);
            return Some(texte_charset(&o, Some(cs)));
        }
    }
    param(disp, "filename")
        .or_else(|| param(ct, "name"))
        .map(decoder_mots)
}

fn analyser_partie(donnees: &[u8], profondeur: usize, sortie: &mut Vec<PartieBrute>) {
    if profondeur > PROFONDEUR_MAX || sortie.len() >= PARTIES_MAX {
        return;
    }
    let (en_tetes, corps) = separer(donnees);
    let (type_mime, ct) = parametres(champ(&en_tetes, "Content-Type").unwrap_or("text/plain"));
    if let (true, Some(b)) = (type_mime.starts_with("multipart/"), param(&ct, "boundary")) {
        let ouverture = format!("--{b}");
        let texte = corps;
        let mut debuts: Vec<(usize, usize)> = Vec::new();
        let mut pos = 0;
        while pos < texte.len() {
            let fin_ligne = texte[pos..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(texte.len(), |n| pos + n);
            let ligne = texte[pos..fin_ligne]
                .strip_suffix(b"\r")
                .unwrap_or(&texte[pos..fin_ligne]);
            if ligne.starts_with(ouverture.as_bytes()) {
                let suite = &ligne[ouverture.len()..];
                if suite.is_empty() || suite.iter().all(|c| *c == b' ' || *c == b'\t') {
                    debuts.push((pos, fin_ligne + 1));
                } else if suite.starts_with(b"--") {
                    debuts.push((pos, texte.len()));
                    break;
                }
            }
            pos = fin_ligne + 1;
        }
        for w in debuts.windows(2) {
            let debut = w[0].1.min(texte.len());
            let mut fin = w[1].0.min(texte.len());
            // Le saut de ligne qui précède le séparateur lui appartient.
            if fin > debut && texte[fin - 1] == b'\n' {
                fin -= 1;
                if fin > debut && texte[fin - 1] == b'\r' {
                    fin -= 1;
                }
            }
            analyser_partie(&texte[debut..fin.max(debut)], profondeur + 1, sortie);
        }
        return;
    }
    let (disposition, disp) = parametres(champ(&en_tetes, "Content-Disposition").unwrap_or(""));
    let nom = nom_fichier(&disp, &ct);
    let encodage = champ(&en_tetes, "Content-Transfer-Encoding")
        .unwrap_or("7bit")
        .trim()
        .to_ascii_lowercase();
    let contenu = match encodage.as_str() {
        "base64" => base64_decoder(corps).unwrap_or_else(|| corps.to_vec()),
        "quoted-printable" => qp_decoder(corps, false),
        _ => corps.to_vec(),
    };
    sortie.push(PartieBrute {
        type_mime,
        piece_jointe: disposition == "attachment" || nom.is_some(),
        nom,
        charset: param(&ct, "charset").map(str::to_string),
        contenu,
    });
}

/// Analyse un message complet (corps déjà « dé-pointé »).
pub(crate) fn analyser(donnees: &[u8]) -> MessageBrut {
    let (en_tetes, _) = separer(donnees);
    let mut parties = Vec::new();
    analyser_partie(donnees, 0, &mut parties);
    let en_tetes = en_tetes
        .into_iter()
        .map(|(n, v)| (n, decoder_mots(&v)))
        .collect();
    MessageBrut { en_tetes, parties }
}

/// Nom de fichier sûr : dernier composant, sans caractère interdit sous
/// Windows ni contrôle, ni `..`, ni nom de périphérique réservé.
pub(crate) fn assainir_nom(brut: &str, repli: &str) -> String {
    let dernier = brut.rsplit(['/', '\\']).next().unwrap_or("");
    let mut n: String = dernier
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    n = n.trim_matches(|c| c == '.' || c == ' ').to_string();
    n.truncate(n.char_indices().nth(100).map_or(n.len(), |(i, _)| i));
    let base = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserve = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit());
    if n.is_empty() {
        return repli.to_string();
    }
    if reserve {
        n.insert(0, '_');
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_et_mots() {
        assert_eq!(base64_decoder(b"aGVsbG8=").unwrap(), b"hello");
        assert!(base64_decoder(b"a$b").is_none());
        assert_eq!(decoder_mots("=?UTF-8?B?w6l0w6k=?="), "été");
        assert_eq!(
            decoder_mots("=?utf-8?q?caf=C3=A9_noir?= fin"),
            "café noir fin"
        );
        assert_eq!(decoder_mots("simple"), "simple");
    }

    #[test]
    fn multipart_et_pieces() {
        let m = b"Subject: =?UTF-8?B?w6l0w6k=?=\r\nContent-Type: multipart/mixed; boundary=\"X\"\r\n\r\n--X\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\ncaf=C3=A9\r\n--X\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=\"../a.zip\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--X--\r\n";
        let r = analyser(m);
        assert_eq!(r.en_tetes[0].1, "été");
        assert_eq!(r.parties.len(), 2);
        assert_eq!(texte_charset(&r.parties[0].contenu, Some("utf-8")), "café");
        assert_eq!(r.parties[1].contenu, b"hello");
        assert!(r.parties[1].piece_jointe);
        assert_eq!(
            assainir_nom(r.parties[1].nom.as_deref().unwrap(), "p"),
            "a.zip"
        );
    }

    #[test]
    fn noms_assainis() {
        assert_eq!(assainir_nom("..", "p1"), "p1");
        assert_eq!(assainir_nom("..\\..\\x.txt", "p1"), "x.txt");
        assert_eq!(assainir_nom("a:b?.txt", "p1"), "a_b_.txt");
        assert_eq!(assainir_nom("nul.txt", "p1"), "_nul.txt");
        assert_eq!(assainir_nom("...", "p1"), "p1");
    }
}
