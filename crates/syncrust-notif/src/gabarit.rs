//! Gabarits des notifications (`docs/PLAN_v0.5.md` §6.1) : variables `%NOM%`
//! et échappement selon la cible (URL, HTML, JSON).
//!
//! Les variables d'environnement ne sont **jamais** développées
//! ([`Contexte::sans_environnement`]) : un webhook ne doit pas pouvoir
//! exfiltrer l'environnement de la machine. Seules les valeurs sont
//! échappées ; le texte du gabarit fournit la structure.

use syncrust_core::{developper, Contexte, FinExecution};

/// Échappement appliqué aux valeurs des variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Echappement {
    /// Valeur telle quelle (objet d'un e-mail, corps texte).
    Aucun,
    /// Encodage pourcent UTF-8 (tout sauf `A-Z a-z 0-9 - . _ ~`).
    Url,
    /// `& < > " '`.
    Html,
    /// Contenu d'une chaîne JSON (sans les guillemets).
    Json,
}

/// Libellé du résultat d'après le code de retour (`%RUNRESULT%`).
pub fn libelle_resultat(code: i32) -> &'static str {
    match code {
        0 => "Réussite",
        1 => "Avertissements",
        2 => "Échec",
        _ => "Abandon",
    }
}

fn date(d: &chrono::DateTime<chrono::Local>) -> String {
    d.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Durée lisible `HH:MM:SS`.
pub fn duree(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// Contexte des gabarits d'une fin d'exécution : variables internes du
/// profil (dates, `%PROFILENAME%`…), variables du profil, et variables
/// d'exécution v0.5. Jamais l'environnement.
pub fn contexte(fin: &FinExecution<'_>) -> Contexte {
    let r = fin.rapport;
    let journal = fin
        .journal_jsonl
        .and_then(|j| j.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut c = Contexte::depuis_profil(fin.profil).sans_environnement();
    c.maintenant = fin.fin;
    let duree_ms = (fin.fin - fin.debut).num_milliseconds();
    let paires: [(&str, String); 17] = [
        ("RUNRESULT", libelle_resultat(fin.code).to_string()),
        (
            "PROFILEFAILED",
            if fin.code >= 2 { "1" } else { "0" }.to_string(),
        ),
        ("CODE", fin.code.to_string()),
        ("MODE", fin.profil.mode.nom().to_string()),
        ("DECLENCHEUR", fin.declencheur.nom().to_string()),
        (
            "SIMULATION",
            if fin.simulation { "oui" } else { "non" }.to_string(),
        ),
        ("DEBUT", date(&fin.debut)),
        ("FIN", date(&fin.fin)),
        ("DUREE", duree(duree_ms)),
        ("COPIES", r.copies.to_string()),
        ("SUPPRESSIONS", r.suppressions.to_string()),
        ("OCTETS", r.octets.to_string()),
        ("ERREURS", r.erreurs.len().to_string()),
        ("AVERTISSEMENTS", r.avertissements.len().to_string()),
        ("CONFLITS", r.conflits.len().to_string()),
        ("JOURNAL", journal),
        ("ABANDON", r.abandon.clone().unwrap_or_default()),
    ];
    for (n, v) in paires {
        c = c.avec_supplementaire(n, &v);
    }
    c
}

/// Échappe `v` pour la cible `e`.
pub fn echapper(v: &str, e: Echappement) -> String {
    match e {
        Echappement::Aucun => v.to_string(),
        Echappement::Url => {
            let mut s = String::with_capacity(v.len());
            for b in v.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                    s.push(b as char);
                } else {
                    s.push_str(&format!("%{b:02X}"));
                }
            }
            s
        }
        Echappement::Html => {
            let mut s = String::with_capacity(v.len());
            for c in v.chars() {
                match c {
                    '&' => s.push_str("&amp;"),
                    '<' => s.push_str("&lt;"),
                    '>' => s.push_str("&gt;"),
                    '"' => s.push_str("&quot;"),
                    '\'' => s.push_str("&#39;"),
                    c => s.push(c),
                }
            }
            s
        }
        Echappement::Json => {
            let t = serde_json::to_string(v).unwrap_or_default();
            t.get(1..t.len().saturating_sub(1))
                .unwrap_or_default()
                .to_string()
        }
    }
}

/// Développe les `%NOM%` de `gabarit` ; chaque valeur est échappée selon `e`,
/// le texte du gabarit est gardé tel quel. Une variable inconnue (ou une
/// variable d'environnement) et `%%` restent tels quels, comme dans le cœur.
pub fn developper_gabarit(gabarit: &str, ctx: &Contexte, e: Echappement) -> String {
    let mut sortie = String::with_capacity(gabarit.len());
    let mut reste = gabarit;
    while let Some(debut) = reste.find('%') {
        sortie.push_str(&reste[..debut]);
        let apres = &reste[debut + 1..];
        let Some(fin) = apres.find('%') else {
            sortie.push_str(&reste[debut..]);
            return sortie;
        };
        let nom = &apres[..fin];
        let jeton = &reste[debut..debut + fin + 2];
        let valide = !nom.is_empty() && !nom.chars().any(char::is_whitespace);
        let valeur = valide
            .then(|| developper(jeton, ctx))
            .filter(|v| v != jeton);
        match valeur {
            Some(v) => {
                sortie.push_str(&echapper(&v, e));
                reste = &apres[fin + 1..];
            }
            None => {
                sortie.push('%');
                reste = apres;
            }
        }
    }
    sortie.push_str(reste);
    sortie
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echappements() {
        let v = "a \"b\" & <c> é'";
        assert_eq!(echapper(v, Echappement::Aucun), v);
        assert_eq!(
            echapper(v, Echappement::Url),
            "a%20%22b%22%20%26%20%3Cc%3E%20%C3%A9%27"
        );
        assert_eq!(
            echapper(v, Echappement::Html),
            "a &quot;b&quot; &amp; &lt;c&gt; é&#39;"
        );
        assert_eq!(echapper(v, Echappement::Json), r#"a \"b\" & <c> é'"#);
        assert_eq!(echapper("l1\nl2\\", Echappement::Json), r"l1\nl2\\");
    }

    #[test]
    fn libelles_et_duree() {
        assert_eq!(libelle_resultat(0), "Réussite");
        assert_eq!(libelle_resultat(1), "Avertissements");
        assert_eq!(libelle_resultat(2), "Échec");
        assert_eq!(libelle_resultat(3), "Abandon");
        assert_eq!(duree(3_723_456), "01:02:03");
        assert_eq!(duree(-5), "00:00:00");
    }
}
