//! Rendu texte du journal, **identique au format v0.4** :
//! `[AAAA-MM-JJ HH:MM:SS] ` + préfixe de niveau + message, une ligne par
//! entrée, `\n` final. Le fichier `.log` n'est écrit que si
//! `[journal] texte = true` ; [`super::Journal::contenu`] rend ce même texte.

use super::schema::{Evenement, Niveau};

/// `[AAAA-MM-JJ HH:MM:SS]` tiré d'un horodatage RFC 3339 (`AAAA-MM-JJTHH:MM:SS…`).
fn crochets(t: &str) -> String {
    let date: String = t.chars().take(19).collect();
    format!("[{}]", date.replacen('T', " ", 1))
}

/// Ligne texte d'une ligne de journal.
pub fn ligne(t: &str, niveau: Niveau, msg: &str) -> String {
    format!("{} {}{}", crochets(t), niveau.prefixe_texte(), msg)
}

/// Ligne texte d'un résultat de notification (aucune en v0.4 : les
/// notifications arrivent après « Fin »).
pub fn ligne_notification(t: &str, canal: &str, reussi: bool, msg: &str) -> String {
    if reussi {
        ligne(t, Niveau::Info, &format!("Notification ({canal}) : {msg}"))
    } else {
        ligne(
            t,
            Niveau::Avertissement,
            &format!("Notification ({canal}) échouée : {msg}"),
        )
    }
}

/// Ligne texte d'un événement : `None` pour l'en-tête et la fin, qui n'ont
/// pas de ligne propre (le moteur écrit « Début » et « Fin » en lignes).
pub fn ligne_evenement(e: &Evenement) -> Option<String> {
    match e {
        Evenement::Ligne(l) => Some(ligne(&l.t, l.niveau, &l.msg)),
        Evenement::Notification(n) => Some(ligne_notification(&n.t, &n.canal, n.reussi, &n.msg)),
        Evenement::Debut(_) | Evenement::Fin(_) => None,
    }
}

/// Texte complet (format v0.4) d'une suite d'événements.
pub fn rendre(evenements: &[Evenement]) -> String {
    let mut s = String::new();
    for l in evenements.iter().filter_map(ligne_evenement) {
        s.push_str(&l);
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::schema::Ligne;

    #[test]
    fn format_v04_exact() {
        let t = "2026-12-14T21:30:05.120+01:00";
        let e = |niveau, msg: &str| {
            Evenement::Ligne(Ligne {
                t: t.into(),
                niveau,
                msg: msg.into(),
            })
        };
        let texte = rendre(&[
            e(Niveau::Info, "Début"),
            e(Niveau::Avertissement, "a"),
            e(Niveau::Erreur, "b"),
            e(Niveau::Detail, "Copie G->D x"),
        ]);
        assert_eq!(
            texte,
            "[2026-12-14 21:30:05] Début\n\
             [2026-12-14 21:30:05] AVERTISSEMENT : a\n\
             [2026-12-14 21:30:05] ERREUR : b\n\
             [2026-12-14 21:30:05]   Copie G->D x\n"
        );
        assert_eq!(rendre(&[]), "");
    }
}
