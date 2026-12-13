//! Rendu HTML autonome du journal (`docs/PLAN_v0.5.md` §4.3) : CSS en ligne,
//! aucun script ni ressource externe, CSP restrictive, tout texte échappé.

use super::schema::{Entete, Evenement, Fin, Niveau, Resultat};
use crate::erreur::Result;
use serde_json::Value;
use std::fmt::Write as _;

/// Nombre maximal de lignes de détail rendues ; au-delà, mention de troncature.
pub const MAX_LIGNES_DETAIL: usize = 100_000;

const CSS: &str = "body{font-family:Segoe UI,Arial,sans-serif;margin:1.5em;color:#222;background:#fff}\
h1{font-size:1.4em;margin:0 0 .5em}h2{font-size:1.1em;margin:1.2em 0 .4em}\
table{border-collapse:collapse}td,th{border:1px solid #bbb;padding:.2em .6em;text-align:left}\
th{background:#f0f0f0}td.n{text-align:right}\
.badge{display:inline-block;padding:.1em .7em;border-radius:.3em;color:#fff;font-weight:bold}\
.ok{background:#2e7d32}.avert{background:#b26a00}.echec{background:#c62828}.abandon{background:#6a1b9a}.inconnu{background:#555}\
details{margin:.5em 0;border:1px solid #ccc;border-radius:.3em;padding:.3em .6em}\
summary{cursor:pointer;font-weight:bold}\
pre{margin:.4em 0;white-space:pre-wrap;word-break:break-word;font-family:Consolas,monospace;font-size:.9em}\
.l-erreur{color:#c62828}.l-avertissement{color:#b26a00}.l-detail{color:#555}.t{color:#777}";

/// Échappe `& < > " '`.
pub fn echapper(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

fn heure(t: &str) -> String {
    t.chars().take(19).collect::<String>().replacen('T', " ", 1)
}

fn libelle_declencheur(e: &Entete) -> String {
    let v = serde_json::to_value(&e.declencheur).unwrap_or(Value::Null);
    let Some(o) = v.as_object() else {
        return String::new();
    };
    let mut s = o
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let details: Vec<String> = o
        .iter()
        .filter(|(k, _)| k.as_str() != "type")
        .filter_map(|(_, v)| v.as_str().map(str::to_string))
        .collect();
    if !details.is_empty() {
        let _ = write!(s, " ({})", details.join(", "));
    }
    s
}

fn classe_resultat(r: Resultat) -> &'static str {
    match r {
        Resultat::Reussite => "ok",
        Resultat::Avertissements => "avert",
        Resultat::Echec => "echec",
        Resultat::Abandon => "abandon",
    }
}

fn duree(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        let s = ms / 1000;
        if s < 60 {
            format!("{s},{} s", (ms % 1000) / 100)
        } else {
            format!("{} min {:02} s", s / 60, s % 60)
        }
    }
}

fn octets(n: u64) -> String {
    const U: [&str; 5] = ["o", "Kio", "Mio", "Gio", "Tio"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} o")
    } else {
        format!("{v:.1} {}", U[i]).replace('.', ",")
    }
}

/// Compteurs affichés du rapport : (clé JSON, libellé).
const COMPTEURS: [(&str, &str); 14] = [
    ("copies", "Fichiers copiés"),
    ("suppressions", "Suppressions"),
    ("dossiers_crees", "Dossiers créés"),
    ("octets", "Volume copié"),
    ("versions_creees", "Versions conservées"),
    ("verifications_echouees", "Vérifications échouées"),
    ("liens_copies", "Liens recréés"),
    ("liens_physiques_crees", "Liens physiques créés"),
    ("securites_copiees", "Sécurités copiées"),
    ("lus_depuis_instantane", "Lus depuis un instantané"),
    ("reessais", "Nouvelles tentatives"),
    ("reprises", "Transferts repris"),
    ("erreurs", "Erreurs"),
    ("conflits", "Conflits"),
];

fn valeur_compteur(v: &Value, cle: &str) -> Option<u64> {
    match v.get(cle)? {
        Value::Number(n) => n.as_u64(),
        Value::Array(a) => Some(a.len() as u64),
        _ => None,
    }
}

fn section(
    page: &mut String,
    titre: &str,
    n: usize,
    ouverte: bool,
    corps: impl FnOnce(&mut String),
) {
    if n == 0 {
        return;
    }
    let _ = write!(
        page,
        "<details{}><summary>{} ({n})</summary>\n<pre>",
        if ouverte { " open" } else { "" },
        echapper(titre)
    );
    corps(page);
    page.push_str("</pre>\n</details>\n");
}

fn ligne_html(page: &mut String, t: &str, classe: &str, msg: &str) {
    let _ = writeln!(
        page,
        "<span class=\"t\">{}</span> <span class=\"{classe}\">{}</span>",
        echapper(&heure(t)),
        echapper(msg)
    );
}

/// Page HTML autonome produite depuis les événements d'une exécution.
pub fn rendre(evenements: &[Evenement]) -> Result<String> {
    let entete = evenements.iter().find_map(|e| match e {
        Evenement::Debut(d) => Some(d),
        _ => None,
    });
    let fin: Option<&Fin> = evenements.iter().find_map(|e| match e {
        Evenement::Fin(f) => Some(f),
        _ => None,
    });
    let titre = entete.map_or("Journal".to_string(), |e| format!("Journal : {}", e.profil));
    let mut p = String::with_capacity(4096);
    p.push_str("<!DOCTYPE html>\n<html lang=\"fr\">\n<head>\n<meta charset=\"utf-8\">\n");
    p.push_str("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n");
    let _ = writeln!(p, "<title>{}</title>", echapper(&titre));
    let _ = writeln!(p, "<style>{CSS}</style>\n</head>\n<body>");
    let _ = writeln!(p, "<h1>{}</h1>", echapper(&titre));

    // En-tête.
    p.push_str("<table>\n");
    let mut rang = |k: &str, v: &str| {
        let _ = writeln!(
            p,
            "<tr><th>{}</th><td>{}</td></tr>",
            echapper(k),
            echapper(v)
        );
    };
    if let Some(e) = entete {
        rang("Profil", &e.profil);
        let mode = if e.simulation {
            format!("{} (simulation)", e.mode)
        } else {
            e.mode.clone()
        };
        rang("Mode", &mode);
        rang("Déclencheur", &libelle_declencheur(e));
        rang("Début", &heure(&e.t));
        rang("Version", &e.version);
    }
    if let Some(f) = fin {
        rang("Fin", &heure(&f.t));
        rang("Durée", &duree(f.duree_ms));
        rang("Code", &f.code.to_string());
    }
    p.push_str("<tr><th>Résultat</th><td>");
    match fin {
        Some(f) => {
            let _ = write!(
                p,
                "<span class=\"badge {}\">{}</span>",
                classe_resultat(f.resultat),
                echapper(f.resultat.libelle())
            );
        }
        None => p.push_str("<span class=\"badge inconnu\">Incomplet (pas de fin)</span>"),
    }
    p.push_str("</td></tr>\n</table>\n");

    // Compteurs.
    if let Some(r) = fin.map(|f| &f.rapport).filter(|r| r.is_object()) {
        let lignes: Vec<(&str, u64, bool)> = COMPTEURS
            .iter()
            .filter_map(|(k, l)| valeur_compteur(r, k).map(|n| (*l, n, *k == "octets")))
            .filter(|(_, n, _)| *n > 0)
            .collect();
        if !lignes.is_empty() {
            p.push_str("<h2>Compteurs</h2>\n<table>\n");
            for (l, n, est_octets) in lignes {
                let v = if est_octets { octets(n) } else { n.to_string() };
                let _ = writeln!(
                    p,
                    "<tr><th>{}</th><td class=\"n\">{}</td></tr>",
                    echapper(l),
                    echapper(&v)
                );
            }
            p.push_str("</table>\n");
        }
    }

    // Lignes par niveau.
    let lignes = |n: Niveau| {
        evenements
            .iter()
            .filter_map(move |e| match e {
                Evenement::Ligne(l) if l.niveau == n => Some(l),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let erreurs = lignes(Niveau::Erreur);
    let avert = lignes(Niveau::Avertissement);
    let infos = lignes(Niveau::Info);
    let details = lignes(Niveau::Detail);
    let conflits: Vec<String> = fin
        .and_then(|f| f.rapport.get("conflits"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    p.push_str("<h2>Déroulement</h2>\n");
    section(&mut p, "Erreurs", erreurs.len(), true, |s| {
        for l in &erreurs {
            ligne_html(s, &l.t, "l-erreur", &l.msg);
        }
    });
    section(&mut p, "Conflits", conflits.len(), true, |s| {
        for c in &conflits {
            let _ = writeln!(s, "{}", echapper(c));
        }
    });
    section(&mut p, "Avertissements", avert.len(), true, |s| {
        for l in &avert {
            ligne_html(s, &l.t, "l-avertissement", &l.msg);
        }
    });
    section(&mut p, "Informations", infos.len(), false, |s| {
        for l in &infos {
            ligne_html(s, &l.t, "l-info", &l.msg);
        }
    });
    section(&mut p, "Détail", details.len(), false, |s| {
        for l in details.iter().take(MAX_LIGNES_DETAIL) {
            ligne_html(s, &l.t, "l-detail", &l.msg);
        }
        if details.len() > MAX_LIGNES_DETAIL {
            let _ = writeln!(
                s,
                "… détail tronqué à {MAX_LIGNES_DETAIL} lignes : détail complet dans le JSONL."
            );
        }
    });

    // Notifications.
    let notifs: Vec<_> = evenements
        .iter()
        .filter_map(|e| match e {
            Evenement::Notification(n) => Some(n),
            _ => None,
        })
        .collect();
    if !notifs.is_empty() {
        p.push_str("<h2>Notifications</h2>\n<table>\n<tr><th>Canal</th><th>Résultat</th><th>Message</th></tr>\n");
        for n in notifs {
            let _ = writeln!(
                p,
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                echapper(&n.canal),
                if n.reussi { "réussi" } else { "échec" },
                echapper(&n.msg)
            );
        }
        p.push_str("</table>\n");
    }
    p.push_str("</body>\n</html>\n");
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echappement() {
        assert_eq!(
            echapper("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }

    #[test]
    fn durees_et_octets() {
        assert_eq!(duree(8123), "8,1 s");
        assert_eq!(duree(125_000), "2 min 05 s");
        assert_eq!(octets(1536), "1,5 Kio");
    }
}
