//! E-mail du journal (`docs/PLAN_v0.5.md` §6.4) : lettre synchrone, rustls +
//! ring, racines de la plateforme (plus `certificat_ac`).
//!
//! - `starttls` : `Tls::Required`, **jamais** de repli en clair si le serveur
//!   n'annonce pas STARTTLS ;
//! - `tls` : TLS implicite ;
//! - `aucune` : relais local **sans** authentification seulement (P10).
//!
//! Comptes SMTP dans `data\syncrust.toml` seulement (P13) ; identifiant et
//! mot de passe lus dans le coffre, jamais cités dans un message.

use crate::gabarit::{developper_gabarit, duree, echapper, libelle_resultat, Echappement};
use crate::{masquer, Restrictions};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::{Message, SmtpTransport, Transport};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use syncrust_core::profil_v05::{FormatEmail, NotifEmail, PieceJointe};
use syncrust_core::{Coffre, CompteSmtp, ConfigGlobale, Contexte, FinExecution, SecuriteSmtp};
use zeroize::Zeroizing;

/// Erreurs citées au plus dans le corps intégré.
const ERREURS_CITEES: usize = 20;

/// Pièce jointe calculée.
#[derive(Debug)]
pub struct Jointe {
    pub nom: String,
    pub type_mime: &'static str,
    pub octets: Vec<u8>,
}

/// Pièce jointe selon `joindre` ; `Err(mention)` si elle est omise (taille,
/// journal absent). `Ok(None)` : aucune demandée.
pub fn piece_jointe(
    e: &NotifEmail,
    jsonl: Option<&Path>,
    html: Option<&Path>,
) -> Result<Option<Jointe>, String> {
    let max = u64::from(e.taille_max_jointe_mo) * 1024 * 1024;
    let lire = |p: &Path| {
        std::fs::read(p).map_err(|_| "pas de pièce jointe : journal illisible".to_string())
    };
    let nom = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "journal".into())
    };
    let jointe = match e.joindre {
        PieceJointe::Aucune => return Ok(None),
        PieceJointe::Html => {
            let h = html.ok_or_else(|| "pas de pièce jointe : journal HTML absent".to_string())?;
            Jointe {
                nom: nom(h),
                type_mime: "text/html; charset=utf-8",
                octets: lire(h)?,
            }
        }
        PieceJointe::Zip => {
            let fichiers: Vec<&Path> = jsonl.into_iter().chain(html).collect();
            let premier = fichiers
                .first()
                .ok_or_else(|| "pas de pièce jointe : journal absent".to_string())?;
            let base = Path::new(&nom(premier))
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "journal".into());
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for f in fichiers {
                let octets = lire(f)?;
                zip.start_file(nom(f), options)
                    .and_then(|_| zip.write_all(&octets).map_err(Into::into))
                    .map_err(|_| {
                        "pas de pièce jointe : compression du journal impossible".to_string()
                    })?;
            }
            let octets = zip
                .finish()
                .map_err(|_| "pas de pièce jointe : compression du journal impossible".to_string())?
                .into_inner();
            Jointe {
                nom: format!("{base}.zip"),
                type_mime: "application/zip",
                octets,
            }
        }
    };
    if jointe.octets.len() as u64 > max {
        return Err(format!(
            "pièce jointe omise : {} octets, au-delà de {} Mo",
            jointe.octets.len(),
            e.taille_max_jointe_mo
        ));
    }
    Ok(Some(jointe))
}

/// Corps intégré (résumé) : en-tête, compteurs et erreurs. `mention` : note
/// sur la pièce jointe omise.
pub fn corps_integre(fin: &FinExecution<'_>, html: bool, mention: Option<&str>) -> String {
    let r = fin.rapport;
    let lignes: Vec<(&str, String)> = vec![
        ("Profil", fin.profil.nom.clone()),
        (
            "Résultat",
            format!("{} (code {})", libelle_resultat(fin.code), fin.code),
        ),
        ("Mode", fin.profil.mode.nom().to_string()),
        ("Déclencheur", fin.declencheur.nom().to_string()),
        (
            "Simulation",
            if fin.simulation { "oui" } else { "non" }.to_string(),
        ),
        ("Début", fin.debut.format("%Y-%m-%d %H:%M:%S").to_string()),
        (
            "Durée",
            duree((fin.fin - fin.debut).num_milliseconds()).to_string(),
        ),
        ("Copies", r.copies.to_string()),
        ("Suppressions", r.suppressions.to_string()),
        ("Dossiers créés", r.dossiers_crees.to_string()),
        ("Octets", r.octets.to_string()),
        ("Erreurs", r.erreurs.len().to_string()),
        ("Avertissements", r.avertissements.len().to_string()),
        ("Conflits", r.conflits.len().to_string()),
    ];
    let mut s = String::new();
    if html {
        let h = |v: &str| echapper(v, Echappement::Html);
        s.push_str(
            "<!DOCTYPE html>\n<html lang=\"fr\"><head><meta charset=\"utf-8\"></head><body>\n",
        );
        s.push_str(&format!(
            "<h2>SyncRust : {}</h2>\n<table>\n",
            h(&fin.profil.nom)
        ));
        for (n, v) in &lignes {
            s.push_str(&format!(
                "<tr><th align=\"left\">{}</th><td>{}</td></tr>\n",
                n,
                h(v)
            ));
        }
        s.push_str("</table>\n");
        if let Some(a) = &r.abandon {
            s.push_str(&format!("<p><b>Abandon :</b> {}</p>\n", h(a)));
        }
        if !r.erreurs.is_empty() {
            s.push_str("<h3>Erreurs</h3>\n<ul>\n");
            for e in r.erreurs.iter().take(ERREURS_CITEES) {
                s.push_str(&format!("<li>{}</li>\n", h(e)));
            }
            if r.erreurs.len() > ERREURS_CITEES {
                s.push_str(&format!(
                    "<li>… et {} autre(s) : voir le journal</li>\n",
                    r.erreurs.len() - ERREURS_CITEES
                ));
            }
            s.push_str("</ul>\n");
        }
        if let Some(m) = mention {
            s.push_str(&format!("<p><i>{}</i></p>\n", h(m)));
        }
        s.push_str("</body></html>\n");
    } else {
        s.push_str(&format!("SyncRust : {}\n\n", fin.profil.nom));
        for (n, v) in &lignes {
            s.push_str(&format!("{n} : {v}\n"));
        }
        if let Some(a) = &r.abandon {
            s.push_str(&format!("\nAbandon : {a}\n"));
        }
        if !r.erreurs.is_empty() {
            s.push_str("\nErreurs :\n");
            for e in r.erreurs.iter().take(ERREURS_CITEES) {
                s.push_str(&format!("- {e}\n"));
            }
            if r.erreurs.len() > ERREURS_CITEES {
                s.push_str(&format!(
                    "- … et {} autre(s) : voir le journal\n",
                    r.erreurs.len() - ERREURS_CITEES
                ));
            }
        }
        if let Some(m) = mention {
            s.push_str(&format!("\n{m}\n"));
        }
    }
    s
}

/// Message construit (sans secret) et pièce jointe éventuelle.
pub fn construire_message(
    e: &NotifEmail,
    compte: &CompteSmtp,
    fin: &FinExecution<'_>,
    ctx: &Contexte,
) -> Result<(Message, Option<String>), String> {
    if e.a.is_empty() {
        return Err("aucun destinataire".to_string());
    }
    let de: Mailbox = compte
        .expediteur
        .trim()
        .parse()
        .map_err(|_| "expéditeur du compte SMTP invalide ou absent".to_string())?;
    let objet: String = developper_gabarit(&e.objet, ctx, Echappement::Aucun)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut b = Message::builder().from(de).subject(objet);
    for a in &e.a {
        let m: Mailbox = a
            .trim()
            .parse()
            .map_err(|_| format!("destinataire invalide : « {} »", a.trim()))?;
        b = b.to(m);
    }
    let (jointe, mention) = match piece_jointe(e, fin.journal_jsonl, fin.journal_html) {
        Ok(j) => (j, None),
        Err(m) => (None, Some(m)),
    };
    let html = e.format == FormatEmail::Html;
    let mut corps = if e.corps.trim().is_empty() {
        corps_integre(fin, html, mention.as_deref())
    } else {
        developper_gabarit(
            &e.corps,
            ctx,
            if html {
                Echappement::Html
            } else {
                Echappement::Aucun
            },
        )
    };
    if !e.corps.trim().is_empty() {
        if let Some(m) = &mention {
            corps.push_str(&if html {
                format!("<p><i>{}</i></p>", echapper(m, Echappement::Html))
            } else {
                format!("\n\n{m}\n")
            });
        }
    }
    let partie = if html {
        SinglePart::html(corps)
    } else {
        SinglePart::plain(corps)
    };
    let message = match jointe {
        None => b.singlepart(partie),
        Some(j) => {
            let type_mime = ContentType::parse(j.type_mime)
                .map_err(|_| "type de pièce jointe invalide".to_string())?;
            b.multipart(
                MultiPart::mixed()
                    .singlepart(partie)
                    .singlepart(Attachment::new(j.nom).body(j.octets, type_mime)),
            )
        }
    }
    .map_err(|_| "message impossible à construire".to_string())?;
    Ok((message, mention))
}

/// Paramètres de l'envoi, issus de la configuration globale et du coffre.
pub struct Envoi {
    pub transport: SmtpTransport,
    /// Mot de passe à masquer dans les erreurs.
    pub mot_de_passe: Option<Zeroizing<String>>,
}

/// Transport SMTP du compte `nom` : vérifie la destination (restrictions),
/// la sécurité (P10), lit l'AC supplémentaire et les identifiants.
pub fn preparer_transport(
    nom: &str,
    config: &ConfigGlobale,
    base: &Path,
    coffre: Option<&Arc<Coffre>>,
    restrictions: &Restrictions,
) -> Result<Envoi, String> {
    let compte = config.compte_smtp(nom).map_err(|e| e.to_string())?;
    let serveur = compte.serveur.trim();
    if serveur.is_empty() || compte.port == 0 {
        return Err(format!("smtp.{nom} : serveur ou port manquant"));
    }
    if !restrictions.autorise_smtp(&serveur.to_ascii_lowercase(), compte.port) {
        return Err(format!(
            "destination de notification non autorisée : smtp://{serveur}:{}",
            compte.port
        ));
    }
    let authentifie = !compte.identifiant.trim().is_empty();
    if compte.securite == SecuriteSmtp::Aucune && authentifie {
        return Err(format!(
            "smtp.{nom} : authentification refusée sur une connexion en clair \
             (securite = \"aucune\")"
        ));
    }
    let mut b = SmtpTransport::builder_dangerous(serveur)
        .port(compte.port)
        .timeout(Some(Duration::from_secs(u64::from(compte.delai_s.max(1)))));
    if compte.securite != SecuriteSmtp::Aucune {
        let mut p = TlsParameters::builder(serveur.to_string());
        if !compte.certificat_ac.trim().is_empty() {
            let chemin = ConfigGlobale::resoudre(base, compte.certificat_ac.trim());
            let pem = std::fs::read(&chemin)
                .map_err(|_| format!("smtp.{nom} : certificat_ac illisible"))?;
            let ac = Certificate::from_pem(&pem)
                .map_err(|_| format!("smtp.{nom} : certificat_ac sans certificat PEM valide"))?;
            p = p.add_root_certificate(ac);
        }
        let p = p
            .build_rustls()
            .map_err(|_| format!("smtp.{nom} : paramètres TLS invalides"))?;
        b = b.tls(if compte.securite == SecuriteSmtp::Tls {
            Tls::Wrapper(p)
        } else {
            Tls::Required(p)
        });
    } else {
        b = b.tls(Tls::None);
    }
    if !compte.nom_ehlo.trim().is_empty() {
        b = b.hello_name(ClientId::Domain(compte.nom_ehlo.trim().to_string()));
    }
    let mut mot_de_passe = None;
    if authentifie {
        let c = coffre.ok_or_else(|| {
            format!(
                "smtp.{nom} : coffre de secrets indisponible (entrée « {} »)",
                compte.identifiant.trim()
            )
        })?;
        let s = c.lire(compte.identifiant.trim()).map_err(|_| {
            format!(
                "smtp.{nom} : entrée « {} » absente du coffre",
                compte.identifiant.trim()
            )
        })?;
        b = b.credentials(Credentials::new(
            s.utilisateur().to_string(),
            s.mot_de_passe().to_string(),
        ));
        mot_de_passe = Some(Zeroizing::new(s.mot_de_passe().to_string()));
    }
    Ok(Envoi {
        transport: b.build(),
        mot_de_passe,
    })
}

/// Message d'erreur SMTP lisible et sans secret.
pub fn decrire_erreur(e: &lettre::transport::smtp::Error, secrets: &[&str]) -> String {
    let brut = e.to_string();
    let bas = brut.to_ascii_lowercase();
    let categorie = if bas.contains("starttls") {
        "STARTTLS non proposé par le serveur (aucun envoi en clair)"
    } else if e.is_timeout() {
        "délai dépassé"
    } else if e.is_tls() {
        "erreur TLS"
    } else if bas.contains("authentication") || bas.contains("535") {
        "authentification refusée"
    } else if e.is_permanent() {
        "refusé par le serveur"
    } else if e.is_transient() {
        "erreur temporaire du serveur"
    } else {
        "connexion impossible"
    };
    format!("{categorie} : {}", masquer(&brut, secrets, 200))
}

/// Envoie : `(réussi, message)` sans secret.
pub fn envoyer(
    envoi: &Envoi,
    message: &Message,
    nb: usize,
    mention: Option<&str>,
) -> (bool, String) {
    match envoi.transport.send(message) {
        Ok(_) => (
            true,
            format!(
                "envoyé à {nb} destinataire(s){}",
                mention.map(|m| format!(" ; {m}")).unwrap_or_default()
            ),
        ),
        Err(e) => {
            let secrets: Vec<&str> = envoi.mot_de_passe.iter().map(|m| m.as_str()).collect();
            (false, decrire_erreur(&e, &secrets))
        }
    }
}
