//! Webhooks (`docs/PLAN_v0.5.md` §6.3) : ureq synchrone, fournisseur ring,
//! racines de la plateforme, **aucun mandataire** de l'environnement,
//! **aucune redirection suivie** (P10).
//!
//! Secrets (P12) : `url_coffre` (URL entière dans le coffre) et
//! `jeton_coffre` (en-tête `Authorization: Bearer …`). Au journal, l'URL est
//! réduite à `schéma://hôte[:port]/…` ; un corps de réponse en erreur est cité
//! sur 200 caractères au plus, et JAMAIS si la requête porte un secret : un
//! serveur peut en citer une partie (segment de chemin, valeur décodée, début
//! du jeton) qu'aucun masquage exact ne reconnaît. Un jeton n'est envoyé sur
//! `http://` qu'à la boucle locale.

use crate::gabarit::{developper_gabarit, Echappement};
use crate::{masquer, Restrictions};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use syncrust_core::profil_v05::{MethodeWebhook, NotifWebhook};
use syncrust_core::{Coffre, Contexte};
use ureq::http::Uri;
use zeroize::Zeroizing;

/// Type de contenu par défaut d'un corps de webhook.
pub const TYPE_CONTENU_DEFAUT: &str = "text/plain; charset=utf-8";

/// Requête prête à partir (secrets compris : jamais affichée).
pub struct EnvoiWebhook {
    pub post: bool,
    pub url: Zeroizing<String>,
    pub type_contenu: String,
    pub corps: String,
    pub jeton: Option<Zeroizing<String>>,
    /// L'URL ou le jeton vient du coffre : ni le corps de la réponse, ni le
    /// détail d'une erreur ne sont cités.
    pub secrete: bool,
    pub delai: Duration,
    pub essais: u32,
    pub pause: Duration,
}

impl std::fmt::Debug for EnvoiWebhook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvoiWebhook")
            .field("post", &self.post)
            .field("url", &reduire_url(&self.url))
            .field("type_contenu", &self.type_contenu)
            .field("jeton", &self.jeton.as_ref().map(|_| "***"))
            .finish_non_exhaustive()
    }
}

/// URL réduite pour le journal : `schéma://hôte[:port]/…` (ni chemin, ni
/// requête, ni identifiants). Illisible : `<URL illisible>`.
pub fn reduire_url(url: &str) -> String {
    match url.parse::<Uri>() {
        Ok(u) => match (u.scheme_str(), u.host()) {
            (Some(s), Some(h)) => match u.port_u16() {
                Some(p) => format!("{s}://{h}:{p}/…"),
                None => format!("{s}://{h}/…"),
            },
            _ => "<URL illisible>".to_string(),
        },
        Err(_) => "<URL illisible>".to_string(),
    }
}

/// Hôte et port effectifs d'une URL `http`/`https` (port par défaut 80 ou
/// 443). Refuse les autres schémas et les identifiants dans l'URL.
pub fn hote_port(url: &str) -> Result<(String, u16), String> {
    let u: Uri = url
        .parse()
        .map_err(|_| "URL de webhook illisible".to_string())?;
    let defaut = match u.scheme_str() {
        Some(s) if s.eq_ignore_ascii_case("http") => 80,
        Some(s) if s.eq_ignore_ascii_case("https") => 443,
        _ => return Err("URL de webhook : schéma http ou https attendu".to_string()),
    };
    let autorite = u
        .authority()
        .ok_or_else(|| "URL de webhook sans hôte".to_string())?;
    if autorite.as_str().contains('@') {
        return Err("URL de webhook : identifiants dans l'URL refusés".to_string());
    }
    let hote = autorite
        .host()
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    Ok((hote, autorite.port_u16().unwrap_or(defaut)))
}

/// L'URL est-elle en `https`, ou en `http` vers la boucle locale
/// (`127.0.0.0/8`, `::1`, `localhost`) ?
fn chiffree_ou_locale(url: &str) -> Result<bool, String> {
    let u: Uri = url
        .parse()
        .map_err(|_| "URL de webhook illisible".to_string())?;
    if u.scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("https"))
    {
        return Ok(true);
    }
    let (hote, _) = hote_port(url)?;
    Ok(hote == "localhost"
        || hote
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()))
}

/// Prépare la requête : URL (gabarit, valeurs encodées), corps (gabarit,
/// échappement JSON si `type_contenu` est JSON), secrets lus dans le coffre.
pub fn preparer(
    w: &NotifWebhook,
    ctx: &Contexte,
    coffre: Option<&Arc<Coffre>>,
) -> Result<EnvoiWebhook, String> {
    let lire = |nom: &str, usage: &str| -> Result<Zeroizing<String>, String> {
        let c = coffre.ok_or_else(|| {
            format!("{usage} : coffre de secrets indisponible (entrée « {nom} »)")
        })?;
        c.lire(nom)
            .map(|s| Zeroizing::new(s.mot_de_passe().to_string()))
            .map_err(|_| format!("{usage} : entrée « {nom} » absente du coffre"))
    };
    let modele = match (w.url.trim().is_empty(), w.url_coffre.trim().is_empty()) {
        (false, true) => Zeroizing::new(w.url.trim().to_string()),
        (true, false) => lire(w.url_coffre.trim(), "url_coffre")?,
        _ => return Err("webhook : url ou url_coffre attendu (un seul des deux)".to_string()),
    };
    let url = Zeroizing::new(developper_gabarit(modele.trim(), ctx, Echappement::Url));
    hote_port(&url)?;
    let type_contenu = if w.type_contenu.trim().is_empty() {
        TYPE_CONTENU_DEFAUT.to_string()
    } else {
        w.type_contenu.trim().to_string()
    };
    let json = type_contenu
        .split(';')
        .next()
        .is_some_and(|t| t.trim().to_ascii_lowercase().ends_with("json"));
    let corps = developper_gabarit(
        &w.message,
        ctx,
        if json {
            Echappement::Json
        } else {
            Echappement::Aucun
        },
    );
    let post = match w.methode {
        MethodeWebhook::Auto => !w.message.is_empty(),
        MethodeWebhook::Get => false,
        MethodeWebhook::Post => true,
    };
    let jeton = if w.jeton_coffre.trim().is_empty() {
        None
    } else {
        if !chiffree_ou_locale(&url)? {
            return Err(format!(
                "jeton_coffre refusé sur http:// : le jeton partirait en clair vers {} \
                 (utiliser https://)",
                reduire_url(&url)
            ));
        }
        Some(lire(w.jeton_coffre.trim(), "jeton_coffre")?)
    };
    Ok(EnvoiWebhook {
        post,
        url,
        type_contenu,
        corps,
        secrete: jeton.is_some() || !w.url_coffre.trim().is_empty(),
        jeton,
        delai: Duration::from_secs(u64::from(w.delai_s.max(1))),
        essais: w.essais.clamp(1, 5),
        pause: Duration::from_secs(u64::from(w.pause_s)),
    })
}

/// Vérifie la destination contre les restrictions (avant toute connexion).
pub fn verifier_destination(url: &str, r: &Restrictions) -> Result<(), String> {
    let (hote, port) = hote_port(url)?;
    if r.autorise_http(&hote, port) {
        Ok(())
    } else {
        Err(format!(
            "destination de notification non autorisée : {}",
            reduire_url(url)
        ))
    }
}

fn agent(delai: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        // Jamais de mandataire de l'environnement (HTTPS_PROXY…) : un webhook
        // vers 127.0.0.1 ou le réseau local partirait ailleurs.
        .proxy(None)
        // Une redirection n'est jamais suivie : le jeton pourrait partir
        // ailleurs. Avec 0, la réponse 3xx est rendue telle quelle.
        .max_redirects(0)
        .timeout_global(Some(delai))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Issue d'un essai.
enum Essai {
    Reussi(u16),
    /// Statut non 2xx (corps cité, masqué) ; `definitif` : pas de réessai.
    Statut {
        statut: u16,
        corps: String,
        definitif: bool,
    },
    Erreur(String),
}

fn essai(agent: &ureq::Agent, e: &EnvoiWebhook) -> Essai {
    let reponse = if e.post {
        let mut r = agent
            .post(e.url.as_str())
            .header("Content-Type", e.type_contenu.as_str());
        if let Some(j) = &e.jeton {
            r = r.header("Authorization", format!("Bearer {}", j.as_str()));
        }
        r.send(e.corps.as_bytes())
    } else {
        let mut r = agent.get(e.url.as_str());
        if let Some(j) = &e.jeton {
            r = r.header("Authorization", format!("Bearer {}", j.as_str()));
        }
        r.call()
    };
    match reponse {
        Ok(mut rep) => {
            let statut = rep.status().as_u16();
            if (200..300).contains(&statut) {
                return Essai::Reussi(statut);
            }
            let mut brut = Vec::new();
            let _ = rep.body_mut().as_reader().take(4096).read_to_end(&mut brut);
            Essai::Statut {
                statut,
                corps: String::from_utf8_lossy(&brut).into_owned(),
                definitif: (300..400).contains(&statut),
            }
        }
        Err(err) => Essai::Erreur(match err {
            ureq::Error::Timeout(_) => "délai dépassé".to_string(),
            ureq::Error::HostNotFound => "hôte introuvable".to_string(),
            ureq::Error::ConnectionFailed => "connexion impossible".to_string(),
            ureq::Error::Io(io) => format!("connexion impossible ({})", io.kind()),
            _ if e.secrete => "requête impossible".to_string(),
            autre => autre.to_string(),
        }),
    }
}

/// Envoie la requête avec réessais (`essais`, `pause` entre deux). Rend
/// `(réussi, message)` ; le message ne contient aucun secret.
pub fn envoyer(e: &EnvoiWebhook) -> (bool, String) {
    let agent = agent(e.delai);
    let reduite = reduire_url(&e.url);
    // Chemin et requête de l'URL : peuvent porter un jeton (URL du coffre).
    let chemin = e
        .url
        .parse::<Uri>()
        .ok()
        .and_then(|u| u.path_and_query().map(|p| p.as_str().to_string()))
        .filter(|p| p.len() > 1)
        .map(Zeroizing::new);
    let secrets: Vec<&str> = std::iter::once(e.url.as_str())
        .chain(chemin.as_ref().map(|c| c.as_str()))
        .chain(e.jeton.as_ref().map(|j| j.as_str()))
        .collect();
    let mut dernier = String::new();
    for n in 1..=e.essais {
        if n > 1 && !e.pause.is_zero() {
            std::thread::sleep(e.pause);
        }
        match essai(&agent, e) {
            Essai::Reussi(statut) => {
                return (
                    true,
                    format!(
                        "{reduite} : statut {statut}{}",
                        if n > 1 {
                            format!(" (essai {n})")
                        } else {
                            String::new()
                        }
                    ),
                )
            }
            Essai::Statut {
                statut,
                corps,
                definitif,
            } => {
                if definitif {
                    return (
                        false,
                        format!("{reduite} : redirection refusée (statut {statut})"),
                    );
                }
                let corps = masquer(&corps, &secrets, 200);
                dernier = if e.secrete {
                    format!("statut {statut} (réponse non citée : la requête porte un secret)")
                } else if corps.trim().is_empty() {
                    format!("statut {statut}")
                } else {
                    format!("statut {statut} : {}", corps.trim())
                };
            }
            Essai::Erreur(m) => dernier = masquer(&m, &secrets, 200),
        }
    }
    (
        false,
        format!("{reduite} : échec après {} essai(s) : {dernier}", e.essais),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_reduite_et_hote() {
        assert_eq!(
            reduire_url("https://ntfy.example.org/jeton-secret?x=1"),
            "https://ntfy.example.org/…"
        );
        assert_eq!(
            reduire_url("http://127.0.0.1:52080/a?p=1"),
            "http://127.0.0.1:52080/…"
        );
        assert_eq!(reduire_url("pas une url"), "<URL illisible>");
        assert_eq!(
            hote_port("http://127.0.0.1:8080/x").unwrap(),
            ("127.0.0.1".into(), 8080)
        );
        assert_eq!(
            hote_port("https://Exemple.ORG/x").unwrap(),
            ("exemple.org".into(), 443)
        );
        assert!(hote_port("ftp://h/x").is_err());
        for (url, ok) in [
            ("https://ntfy.example.org/x", true),
            ("http://127.0.0.1:80/x", true),
            ("http://127.8.8.8/x", true),
            ("http://[::1]:80/x", true),
            ("http://LOCALHOST/x", true),
            ("http://192.168.1.10/x", false),
            ("http://127.0.0.1.exemple.org/x", false),
            ("http://localhost.exemple.org/x", false),
        ] {
            assert_eq!(chiffree_ou_locale(url).unwrap(), ok, "{url}");
        }
        assert!(hote_port("https://u:p@h/x").is_err());
    }
}
