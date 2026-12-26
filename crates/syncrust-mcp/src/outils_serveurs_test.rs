//! Outils MCP des serveurs de test (lot E) : `syncrust_serveurs_test_demarrer`,
//! `_etat`, `_arreter`, `_configurer`, `_regenerer` et `_recus` (option
//! `--serveurs-test`). Depuis la v0.5, les récepteurs HTTP et SMTP (webhooks et
//! e-mail) sont démarrés avec les serveurs FTP et SFTP ; `_recus` relit les
//! requêtes et messages reçus.
//!
//! Les serveurs démarrés inscrivent leurs URL exactes dans
//! `Config::serveurs_actifs` : ce sont les seules URL locales autorisées
//! (jamais un autre port de 127.0.0.1). Les comptes de test sont déposés dans
//! le coffre MCP (`<racine>/data/secrets`) : aucune réponse ne contient de mot
//! de passe ni de phrase de passe, seulement des NOMS de secrets.
//!
//! Les serveurs vivent aussi longtemps que le processus (état global) : ils
//! s'arrêtent avec lui ou par `syncrust_serveurs_test_arreter`.

use crate::outils::{relatif, resoudre, Config};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use syncrust_core::{Coffre, PrefixeDistant, Protection, Secret};
use syncrust_serveurs_test::{
    InfosServeurs, MessageRecu, OptionsServeurs, Pannes, PannesHttp, PannesSmtp, PortsPreferes,
    Protocoles, Regeneration, RequeteRecue, Serveurs, PORTS_RECETTE,
};

/// Serveurs démarrés par ce processus et préfixe des secrets déposés.
struct Demarres {
    serveurs: Serveurs,
    prefixe: Option<String>,
}

static SERVEURS: Mutex<Option<Demarres>> = Mutex::new(None);

const DESACTIVES: &str = "serveurs de test désactivés (option --serveurs-test)";

fn verrou() -> MutexGuard<'static, Option<Demarres>> {
    SERVEURS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Champs de [`Pannes`] acceptés par `syncrust_serveurs_test_configurer`.
const CHAMPS_RECEPTEURS: [&str; 5] = [
    "refuser",
    "rediriger",
    "sans_starttls",
    "refuser_auth",
    "code_temporaire",
];

const CHAMPS_BOOL: [&str; 16] = [
    "une_fois",
    "refuser_connexions",
    "refuser_connexions_apres_coupure",
    "sans_mfmt",
    "sans_site_utime",
    "sans_mdtm_ecriture",
    "sans_mlsd",
    "sans_setstat",
    "sans_posix_rename",
    "refuser_renommage_ecrasant",
    "exiger_tls",
    "refuser_size",
    "list_mois_allemands",
    "lignes_illisibles",
    "fichiers_sans_type",
    "couper_apres_renommage",
];

/// Outils de ce module.
pub fn liste() -> Vec<Value> {
    let o = |n: &str, d: &str, props: Value, req: Value| json!({"name":n,"description":d,"inputSchema":{"type":"object","properties":props,"required":req}});
    let mut pannes = Map::new();
    pannes.insert(
        "protocole".into(),
        json!({"type":"string","enum":["ftp","sftp","http","smtp","tous"],"description":"Serveur visé (défaut : tous = FTP et SFTP ; « {} » remet aussi à zéro les récepteurs). « ftp » couvre FTP, FTPS explicite et FTPS implicite. « http » : statut, delai_ms, refuser, rediriger, echecs_avant_succes. « smtp » : sans_starttls, refuser_auth, code_temporaire, delai_ms."}),
    );
    pannes.insert("couper_apres_octets".into(), json!({"type":"integer","minimum":0,"description":"Un transfert de plus de N octets est coupé après N octets (les N premiers restent écrits), connexion fermée sans réponse."}));
    for c in CHAMPS_BOOL {
        pannes.insert(c.into(), json!({"type":"boolean"}));
    }
    pannes.insert("corrompre_une_ecriture".into(), json!({"type":"boolean","description":"La prochaine écriture est corrompue (premier octet inversé), une seule fois."}));
    pannes.insert("decalage_dates_s".into(), json!({"type":"integer","description":"Décalage (secondes) des dates annoncées : serveur en heure locale."}));
    pannes.insert(
        "latence_ms".into(),
        json!({"type":"integer","minimum":0,"description":"Temporisation avant chaque réponse ou requête."}),
    );
    pannes.insert(
        "dates_millisecondes".into(),
        json!({"type":"boolean","description":"FTP : dates MDTM et MLSD avec millisecondes."}),
    );
    pannes.insert("statut".into(), json!({"type":"integer","minimum":100,"maximum":599,"description":"HTTP : statut renvoyé (défaut 200)."}));
    pannes.insert("delai_ms".into(), json!({"type":"integer","minimum":0,"description":"HTTP et SMTP : temporisation avant chaque réponse (60 000 au plus)."}));
    for c in CHAMPS_RECEPTEURS {
        pannes.insert(c.into(), json!({"type":"boolean"}));
    }
    pannes.insert("echecs_avant_succes".into(), json!({"type":"integer","minimum":0,"description":"HTTP : les N premières requêtes reçoivent 500."}));
    vec![
        o(
            "syncrust_serveurs_test_demarrer",
            "Démarre (idempotent) les serveurs FTP, FTPS (explicite et implicite) et SFTP de test, ainsi que les \
             récepteurs HTTP (webhooks) et SMTP (STARTTLS et TLS implicite) sur 127.0.0.1 \
             (option --serveurs-test). Racines : <racine>/serveurs_test/ftp et /sftp. Renvoie les ports (dont http, \
             smtp, smtps), le chemin de l'AC de test SMTP (ac_smtp, à citer en certificat_ac), le compte SMTP, les URL, \
             l'empreinte de la clé d'hôte SFTP (SHA256:…), l'empreinte du certificat FTPS (SHA-256 hexadécimal) et \
             les comptes, avec les NOMS de secrets du coffre (<racine>/data/secrets) où leurs identifiants sont \
             déposés : aucun mot de passe n'est renvoyé.",
            json!({"deposer_secrets":{"type":"boolean","description":"Dépose les comptes dans le coffre MCP (défaut : vrai)."},
                   "ports_libres":{"type":"boolean","description":"Ports libres choisis par le système au lieu des ports de la recette 52121, 52990, 52222, 52080 (HTTP), 52025 (SMTP) et 52465 (SMTPS) (tests en parallèle). Sans effet si les serveurs tournent déjà."},
                   "prefixe_secrets":{"type":"string","description":"Préfixe des noms de secrets (défaut : test) : <préfixe>-ftp, <préfixe>-sftp, <préfixe>-sftp-phrase, <préfixe>-sftp-nue, <préfixe>-smtp (compte du récepteur SMTP : test-smtp par défaut)."}}),
            json!([]),
        ),
        o(
            "syncrust_serveurs_test_etat",
            "État des serveurs de test : actifs ou non, ports, empreintes, comptes (noms de secrets) et pannes en cours.",
            json!({}),
            json!([]),
        ),
        o(
            "syncrust_serveurs_test_arreter",
            "Arrête les serveurs de test (ils s'arrêtent aussi avec le processus). Leurs URL ne sont plus autorisées.",
            json!({}),
            json!([]),
        ),
        o(
            "syncrust_serveurs_test_configurer",
            "Applique des pannes aux serveurs de test (coupure après N octets, refus de MFMT, de MLSD, de SETSTAT, \
             renommage écrasant refusé, TLS exigé, décalage de dates, corruption d'une écriture…). Remplace les \
             pannes du ou des serveurs ; « {} » remet tout à zéro.",
            Value::Object(pannes),
            json!([]),
        ),
        o(
            "syncrust_serveurs_test_recus",
            "Relit ce que les récepteurs de test ont reçu. HTTP : méthode, chemin et requête bruts, en-têtes \
             (Authorization masqué : « Bearer ***(n) »), corps. SMTP : expéditeur et destinataires de l'enveloppe, \
             objet, chiffré ou non, utilisateur authentifié, en-têtes, texte, parties (nom, type, taille, fichier \
             extrait des pièces jointes, lisibles par syncrust_lister et syncrust_lister_zip) et fichier .eml. \
             « vider » oublie ce qui est renvoyé (les fichiers restent sur disque). Les textes très longs sont tronqués.",
            json!({"recepteur":{"type":"string","enum":["http","smtp","tous"],"description":"Récepteur lu (défaut : tous)."},
                   "vider":{"type":"boolean","description":"Oublie les éléments renvoyés (défaut : faux)."}}),
            json!([]),
        ),
        o(
            "syncrust_serveurs_test_regenerer",
            "Génère une nouvelle clé d'hôte SFTP ou un nouveau certificat FTPS (nouvelles empreintes), pour tester \
             le refus d'une clé ou d'un certificat qui change.",
            json!({"objet":{"type":"string","enum":["cle_hote","certificat","ac_smtp"],"description":"ac_smtp : nouvelle AC de test et nouveau certificat du récepteur SMTP."}}),
            json!(["objet"]),
        ),
    ]
}

/// Appelle un outil de ce module ; `None` s'il n'en fait pas partie.
/// Clé `[127.0.0.1]:port` du serveur SFTP de test démarré par ce processus,
/// le cas échéant (seul hôte que `syncrust_hote_oublier` peut oublier).
pub fn hote_sftp_actif() -> Option<String> {
    verrou()
        .as_ref()
        .map(|d| format!("[127.0.0.1]:{}", d.serveurs.infos().sftp))
}

/// Ports des récepteurs de test démarrés par ce processus (webhooks et e-mail),
/// pour restreindre les destinations des notifications (lot D) : seules
/// `127.0.0.1:<http>` (URL `http://`), et `127.0.0.1:<smtp>` ou
/// `127.0.0.1:<smtps>` (serveurs SMTP) sont permis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecepteursActifs {
    pub http: u16,
    pub smtp: u16,
    pub smtps: u16,
}

impl RecepteursActifs {
    /// Valeur de `--recepteurs-test` : `http,smtp,smtps`.
    pub fn vers_argument(self) -> String {
        format!("{},{},{}", self.http, self.smtp, self.smtps)
    }

    /// Lit la valeur de `--recepteurs-test` : trois ports non nuls, jamais un
    /// hôte (toujours 127.0.0.1).
    pub fn depuis_argument(t: &str) -> Option<Self> {
        let v: Vec<u16> = t
            .split(',')
            .map(|p| p.parse().ok().filter(|p| *p != 0))
            .collect::<Option<_>>()?;
        match v[..] {
            [http, smtp, smtps] => Some(RecepteursActifs { http, smtp, smtps }),
            _ => None,
        }
    }
}

/// Récepteurs de test actifs, ou `None` s'ils ne sont pas démarrés.
pub fn recepteurs_actifs() -> Option<RecepteursActifs> {
    verrou().as_ref().map(|d| {
        let i = d.serveurs.infos();
        RecepteursActifs {
            http: i.http,
            smtp: i.smtp,
            smtps: i.smtps,
        }
    })
}

pub fn appeler(nom: &str, a: &Value, racine: &Path, cfg: &Config) -> Option<Result<Value, String>> {
    let f: fn(&Value, &Path, &Config) -> Result<Value, String> = match nom {
        "syncrust_serveurs_test_demarrer" => demarrer,
        "syncrust_serveurs_test_etat" => etat,
        "syncrust_serveurs_test_arreter" => arreter,
        "syncrust_serveurs_test_configurer" => configurer,
        "syncrust_serveurs_test_regenerer" => regenerer,
        "syncrust_serveurs_test_recus" => recus,
        _ => return None,
    };
    Some(if cfg.serveurs_test {
        f(a, racine, cfg)
    } else {
        Err(DESACTIVES.to_string())
    })
}

fn nom_secret(prefixe: &str, protocole: &str, utilisateur: &str) -> String {
    match (protocole, utilisateur) {
        ("ftp", _) => format!("{prefixe}-ftp"),
        (_, "sftpnue") => format!("{prefixe}-sftp-nue"),
        _ => format!("{prefixe}-sftp"),
    }
}

fn prefixe_valide(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 40
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Dépose les comptes dans le coffre MCP.
fn deposer(racine: &Path, infos: &InfosServeurs, prefixe: &str) -> Result<(), String> {
    let dossier = resoudre(racine, "data/secrets")?;
    let mut coffre = Coffre::ouvrir(&dossier, Protection::FichierCle).map_err(|_| {
        "le coffre de secrets de la racine de test (data/secrets) est illisible".to_string()
    })?;
    let echec = |_| "écriture dans le coffre de secrets impossible".to_string();
    for c in &infos.comptes {
        let nom = nom_secret(prefixe, c.protocole, &c.utilisateur);
        coffre
            .definir(
                &nom,
                Secret::nouveau(&c.utilisateur, c.mot_de_passe.as_str()),
            )
            .map_err(echec)?;
        if let Some(p) = &c.phrase {
            coffre
                .definir(
                    &format!("{prefixe}-sftp-phrase"),
                    Secret::nouveau("", p.as_str()),
                )
                .map_err(echec)?;
        }
    }
    let smtp = &infos.compte_smtp;
    coffre
        .definir(
            &format!("{prefixe}-smtp"),
            Secret::nouveau(&smtp.utilisateur, smtp.mot_de_passe.as_str()),
        )
        .map_err(echec)?;
    Ok(())
}

/// Inscrit les URL exactes des serveurs dans la liste des hôtes autorisés.
fn inscrire(cfg: &Config, infos: &InfosServeurs) -> Result<(), String> {
    let mut v = Vec::new();
    for hote in ["127.0.0.1", "localhost"] {
        for (schema, port) in [
            ("ftp", infos.ftp),
            ("ftpes", infos.ftp),
            ("ftps", infos.ftps_implicite),
            ("sftp", infos.sftp),
        ] {
            let p = PrefixeDistant::analyser(&format!("{schema}://{hote}:{port}/"))
                .map_err(|e| e.to_string())?;
            v.push(p);
        }
    }
    *cfg.serveurs_actifs
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = v;
    Ok(())
}

fn pannes_json(p: &Pannes) -> Value {
    json!({
        "couper_apres_octets": p.couper_apres_octets,
        "une_fois": p.une_fois,
        "refuser_connexions": p.refuser_connexions,
        "refuser_connexions_apres_coupure": p.refuser_connexions_apres_coupure,
        "sans_mfmt": p.sans_mfmt,
        "sans_site_utime": p.sans_site_utime,
        "sans_mdtm_ecriture": p.sans_mdtm_ecriture,
        "sans_mlsd": p.sans_mlsd,
        "sans_setstat": p.sans_setstat,
        "sans_posix_rename": p.sans_posix_rename,
        "refuser_renommage_ecrasant": p.refuser_renommage_ecrasant,
        "exiger_tls": p.exiger_tls,
        "decalage_dates_s": p.decalage_dates_s,
        "corrompre_une_ecriture": p.corrompre_une_ecriture,
        "latence_ms": p.latence_ms,
        "dates_millisecondes": p.dates_millisecondes,
        "refuser_size": p.refuser_size,
        "list_mois_allemands": p.list_mois_allemands,
        "lignes_illisibles": p.lignes_illisibles,
        "fichiers_sans_type": p.fichiers_sans_type,
        "couper_apres_renommage": p.couper_apres_renommage,
    })
}

fn pannes_http_json(p: &PannesHttp) -> Value {
    json!({"statut": p.statut, "delai_ms": p.delai_ms, "refuser": p.refuser,
           "rediriger": p.rediriger, "echecs_avant_succes": p.echecs_avant_succes})
}

fn pannes_smtp_json(p: &PannesSmtp) -> Value {
    json!({"sans_starttls": p.sans_starttls, "refuser_auth": p.refuser_auth,
           "code_temporaire": p.code_temporaire, "delai_ms": p.delai_ms})
}

fn stats_json(s: &Serveurs) -> Value {
    let t = s.stats_smtp();
    json!({"connexions": t.connexions, "starttls": t.starttls, "starttls_refuses": t.starttls_refuses,
           "auth_reussies": t.auth_reussies, "auth_refusees": t.auth_refusees, "messages": t.messages})
}

/// Réponse commune : ports, URL, empreintes, comptes (noms de secrets), racines.
fn reponse(s: &Serveurs, racine: &Path, prefixe: Option<&str>) -> Value {
    let i = s.infos();
    let comptes: Vec<Value> = i
        .comptes
        .iter()
        .map(|c| {
            let mut o = Map::new();
            o.insert("protocole".into(), json!(c.protocole));
            o.insert("utilisateur".into(), json!(c.utilisateur));
            if let Some(p) = prefixe {
                o.insert(
                    "secret".into(),
                    json!(nom_secret(p, c.protocole, &c.utilisateur)),
                );
                if c.phrase.is_some() {
                    o.insert("secret_phrase".into(), json!(format!("{p}-sftp-phrase")));
                }
            }
            if let Some(k) = &c.cle_privee {
                o.insert("cle_privee".into(), json!(relatif(racine, k)));
            }
            Value::Object(o)
        })
        .collect();
    json!({
        "actifs": true,
        "ports": {"ftp": i.ftp, "ftps_implicite": i.ftps_implicite, "sftp": i.sftp,
                  "http": i.http, "smtp": i.smtp, "smtps": i.smtps},
        "urls": {
            "ftp": format!("ftp://127.0.0.1:{}/", i.ftp),
            "ftpes": format!("ftpes://127.0.0.1:{}/", i.ftp),
            "ftps": format!("ftps://127.0.0.1:{}/", i.ftps_implicite),
            "sftp": format!("sftp://127.0.0.1:{}/", i.sftp),
            "http": format!("http://127.0.0.1:{}/", i.http),
        },
        "smtp": {
            "serveur": "127.0.0.1",
            "port_starttls": i.smtp,
            "port_tls": i.smtps,
            "ac_smtp": relatif(racine, &i.ac_smtp),
            "empreinte_ac": i.empreinte_ac_smtp,
            "utilisateur": i.compte_smtp.utilisateur,
            "secret": prefixe.map(|p| format!("{p}-smtp")),
            "stats": stats_json(s),
        },
        "empreinte_cle_hote": i.empreinte_cle_hote,
        "empreinte_certificat": i.empreinte_certificat,
        "comptes": comptes,
        "racines": {"ftp": relatif(racine, &i.racine_ftp), "sftp": relatif(racine, &i.racine_sftp)},
        "secrets_deposes": prefixe.is_some(),
        "pannes": {"ftp": pannes_json(&s.pannes(Protocoles::Ftp)), "sftp": pannes_json(&s.pannes(Protocoles::Sftp)),
                   "http": pannes_http_json(&s.pannes_http()), "smtp": pannes_smtp_json(&s.pannes_smtp())},
    })
}

fn demarrer(a: &Value, racine: &Path, cfg: &Config) -> Result<Value, String> {
    let deposer_secrets = match a.get("deposer_secrets") {
        None | Some(Value::Null) => true,
        Some(v) => v
            .as_bool()
            .ok_or("« deposer_secrets » doit être un booléen")?,
    };
    let prefixe = match a.get("prefixe_secrets") {
        None | Some(Value::Null) => "test",
        Some(v) => v.as_str().ok_or("« prefixe_secrets » doit être un texte")?,
    };
    let ports_libres = match a.get("ports_libres") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or("« ports_libres » doit être un booléen")?,
    };
    if !prefixe_valide(prefixe) {
        return Err(
            "« prefixe_secrets » : 1 à 40 caractères parmi lettres, chiffres, « - », « _ » et « . »"
                .into(),
        );
    }
    // Le dossier des serveurs reste sous la racine (aucun lien sortant).
    resoudre(racine, "serveurs_test")?;
    let mut g = verrou();
    if g.is_none() {
        let s = Serveurs::demarrer(OptionsServeurs {
            racine: racine.to_path_buf(),
            ports: if ports_libres {
                PortsPreferes::default()
            } else {
                PORTS_RECETTE
            },
        })
        .map_err(|e| format!("démarrage des serveurs de test impossible : {}", e.kind()))?;
        *g = Some(Demarres {
            serveurs: s,
            prefixe: None,
        });
    }
    let Some(d) = g.as_mut() else {
        return Err("serveurs de test indisponibles".into());
    };
    let infos = d.serveurs.infos();
    inscrire(cfg, &infos)?;
    if deposer_secrets {
        deposer(racine, &infos, prefixe)?;
        d.prefixe = Some(prefixe.to_string());
    }
    Ok(reponse(&d.serveurs, racine, d.prefixe.as_deref()))
}

fn etat(_a: &Value, racine: &Path, _cfg: &Config) -> Result<Value, String> {
    let g = verrou();
    Ok(match g.as_ref() {
        None => json!({"actifs": false}),
        Some(d) => reponse(&d.serveurs, racine, d.prefixe.as_deref()),
    })
}

fn arreter(_a: &Value, _racine: &Path, cfg: &Config) -> Result<Value, String> {
    let s = verrou().take();
    cfg.serveurs_actifs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let etait_actif = s.is_some();
    if let Some(d) = s {
        d.serveurs.arreter();
    }
    Ok(json!({"actifs": false, "etait_actif": etait_actif}))
}

fn booleen(a: &Value, cle: &str) -> Result<bool, String> {
    match a.get(cle) {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or(format!("« {cle} » doit être un booléen")),
    }
}

fn entier(a: &Value, cle: &str) -> Result<Option<i64>, String> {
    match a.get(cle) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or(format!("« {cle} » doit être un entier")),
    }
}

fn lire_pannes(a: &Value) -> Result<Pannes, String> {
    let Some(o) = a.as_object() else {
        return Err("les paramètres doivent être un objet".into());
    };
    const AUTRES: [&str; 6] = [
        "protocole",
        "couper_apres_octets",
        "decalage_dates_s",
        "corrompre_une_ecriture",
        "latence_ms",
        "dates_millisecondes",
    ];
    for k in o.keys() {
        if !CHAMPS_BOOL.contains(&k.as_str()) && !AUTRES.contains(&k.as_str()) {
            return Err(format!("paramètre inconnu : « {k} »"));
        }
    }
    let positif = |cle: &str| -> Result<Option<u64>, String> {
        match entier(a, cle)? {
            None => Ok(None),
            Some(n) if n >= 0 => Ok(Some(n as u64)),
            Some(_) => Err(format!("« {cle} » doit être positif ou nul")),
        }
    };
    let latence = positif("latence_ms")?.unwrap_or(0);
    if latence > 60_000 {
        return Err("« latence_ms » : 60 000 au plus".into());
    }
    Ok(Pannes {
        couper_apres_octets: positif("couper_apres_octets")?,
        une_fois: booleen(a, "une_fois")?,
        refuser_connexions: booleen(a, "refuser_connexions")?,
        refuser_connexions_apres_coupure: booleen(a, "refuser_connexions_apres_coupure")?,
        sans_mfmt: booleen(a, "sans_mfmt")?,
        sans_site_utime: booleen(a, "sans_site_utime")?,
        sans_mdtm_ecriture: booleen(a, "sans_mdtm_ecriture")?,
        sans_mlsd: booleen(a, "sans_mlsd")?,
        sans_setstat: booleen(a, "sans_setstat")?,
        sans_posix_rename: booleen(a, "sans_posix_rename")?,
        refuser_renommage_ecrasant: booleen(a, "refuser_renommage_ecrasant")?,
        exiger_tls: booleen(a, "exiger_tls")?,
        decalage_dates_s: entier(a, "decalage_dates_s")?.unwrap_or(0),
        corrompre_une_ecriture: booleen(a, "corrompre_une_ecriture")?,
        latence_ms: latence as u32,
        dates_millisecondes: booleen(a, "dates_millisecondes")?,
        refuser_size: booleen(a, "refuser_size")?,
        list_mois_allemands: booleen(a, "list_mois_allemands")?,
        lignes_illisibles: booleen(a, "lignes_illisibles")?,
        fichiers_sans_type: booleen(a, "fichiers_sans_type")?,
        couper_apres_renommage: booleen(a, "couper_apres_renommage")?,
    })
}

fn lire_pannes_http(a: &Value) -> Result<PannesHttp, String> {
    const CLES: [&str; 6] = [
        "protocole",
        "statut",
        "delai_ms",
        "refuser",
        "rediriger",
        "echecs_avant_succes",
    ];
    cles_connues(a, &CLES)?;
    let statut = match entier(a, "statut")? {
        None => None,
        Some(n) if (100..=599).contains(&n) => Some(n as u16),
        Some(_) => return Err("« statut » : 100 à 599".into()),
    };
    let echecs = entier(a, "echecs_avant_succes")?.unwrap_or(0);
    if !(0..=1000).contains(&echecs) {
        return Err("« echecs_avant_succes » : 0 à 1000".into());
    }
    Ok(PannesHttp {
        statut,
        delai_ms: delai(a)?,
        refuser: booleen(a, "refuser")?,
        rediriger: booleen(a, "rediriger")?,
        echecs_avant_succes: echecs as u32,
    })
}

fn lire_pannes_smtp(a: &Value) -> Result<PannesSmtp, String> {
    const CLES: [&str; 5] = [
        "protocole",
        "sans_starttls",
        "refuser_auth",
        "code_temporaire",
        "delai_ms",
    ];
    cles_connues(a, &CLES)?;
    Ok(PannesSmtp {
        sans_starttls: booleen(a, "sans_starttls")?,
        refuser_auth: booleen(a, "refuser_auth")?,
        code_temporaire: booleen(a, "code_temporaire")?,
        delai_ms: delai(a)?,
    })
}

fn cles_connues(a: &Value, permises: &[&str]) -> Result<(), String> {
    let Some(o) = a.as_object() else {
        return Err("les paramètres doivent être un objet".into());
    };
    match o.keys().find(|k| !permises.contains(&k.as_str())) {
        Some(k) => Err(format!("paramètre inconnu pour ce serveur : « {k} »")),
        None => Ok(()),
    }
}

fn delai(a: &Value) -> Result<u32, String> {
    match entier(a, "delai_ms")? {
        None => Ok(0),
        Some(n) if (0..=60_000).contains(&n) => Ok(n as u32),
        Some(_) => Err("« delai_ms » : 0 à 60 000".into()),
    }
}

fn configurer(a: &Value, racine: &Path, _cfg: &Config) -> Result<Value, String> {
    let protocole = a.get("protocole").and_then(Value::as_str);
    if let Some(p @ ("http" | "smtp")) = protocole {
        let g = verrou();
        let Some(d) = g.as_ref() else {
            return Err("serveurs de test non démarrés (syncrust_serveurs_test_demarrer)".into());
        };
        if p == "http" {
            d.serveurs.configurer_http(lire_pannes_http(a)?);
        } else {
            d.serveurs.configurer_smtp(lire_pannes_smtp(a)?);
        }
        return Ok(reponse(&d.serveurs, racine, d.prefixe.as_deref()));
    }
    let protocoles = match protocole {
        None | Some("tous") => Protocoles::Tous,
        Some("ftp") => Protocoles::Ftp,
        Some("sftp") => Protocoles::Sftp,
        Some(_) => return Err("« protocole » : ftp, sftp, http, smtp ou tous".into()),
    };
    // « {} » (ou seulement « protocole »: "tous") remet aussi les récepteurs à zéro.
    let remise_a_zero = a
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "protocole"))
        && matches!(protocoles, Protocoles::Tous);
    let pannes = lire_pannes(a)?;
    let g = verrou();
    let Some(d) = g.as_ref() else {
        return Err("serveurs de test non démarrés (syncrust_serveurs_test_demarrer)".into());
    };
    d.serveurs.configurer(protocoles, pannes);
    if remise_a_zero {
        d.serveurs.configurer_http(PannesHttp::default());
        d.serveurs.configurer_smtp(PannesSmtp::default());
    }
    Ok(reponse(&d.serveurs, racine, d.prefixe.as_deref()))
}

/// Taille maximale d'un texte renvoyé par `syncrust_serveurs_test_recus`.
const TEXTE_MAX: usize = 8 * 1024;

fn tronquer(t: &str) -> Value {
    if t.len() <= TEXTE_MAX {
        return json!(t);
    }
    let mut n = TEXTE_MAX;
    while !t.is_char_boundary(n) {
        n -= 1;
    }
    json!(format!(
        "{}… [tronqué, {} octets au total]",
        &t[..n],
        t.len()
    ))
}

fn requete_json(r: &RequeteRecue) -> Value {
    json!({
        "methode": r.methode,
        "chemin": r.chemin,
        "en_tetes": r.en_tetes.iter().map(|(n, v)| json!({"nom": n, "valeur": v})).collect::<Vec<_>>(),
        "corps": tronquer(&r.corps),
    })
}

fn message_json(m: &MessageRecu, racine: &Path) -> Value {
    json!({
        "id": m.id,
        "de": m.de,
        "a": m.a,
        "objet": m.objet,
        "chiffre": m.chiffre,
        "authentifie": m.authentifie,
        "en_tetes": m.en_tetes.iter().map(|(n, v)| json!({"nom": n, "valeur": v})).collect::<Vec<_>>(),
        "texte": tronquer(&m.texte),
        "html": m.html.as_deref().map(tronquer),
        "parties": m.parties.iter().map(|p| json!({
            "nom": p.nom,
            "type": p.type_mime,
            "taille": p.taille,
            "piece_jointe": p.piece_jointe,
            "chemin": p.chemin.as_deref().map(|c| relatif(racine, c)),
        })).collect::<Vec<_>>(),
        "eml": relatif(racine, &m.eml),
    })
}

fn recus(a: &Value, racine: &Path, _cfg: &Config) -> Result<Value, String> {
    let (http, smtp) = match a.get("recepteur").and_then(Value::as_str) {
        None | Some("tous") => (true, true),
        Some("http") => (true, false),
        Some("smtp") => (false, true),
        Some(_) => return Err("« recepteur » : http, smtp ou tous".into()),
    };
    let vider = booleen(a, "vider")?;
    let g = verrou();
    let Some(d) = g.as_ref() else {
        return Err("serveurs de test non démarrés (syncrust_serveurs_test_demarrer)".into());
    };
    let mut o = Map::new();
    if http {
        let v: Vec<Value> = d
            .serveurs
            .requetes_recues(vider)
            .iter()
            .map(requete_json)
            .collect();
        o.insert("http".into(), json!({"nombre": v.len(), "requetes": v}));
    }
    if smtp {
        let v: Vec<Value> = d
            .serveurs
            .messages_recus(vider)
            .iter()
            .map(|m| message_json(m, racine))
            .collect();
        o.insert("smtp".into(), json!({"nombre": v.len(), "messages": v}));
    }
    o.insert("vide".into(), json!(vider));
    Ok(Value::Object(o))
}

fn regenerer(a: &Value, racine: &Path, _cfg: &Config) -> Result<Value, String> {
    let objet = match crate::outils::texte(a, "objet")? {
        "cle_hote" => Regeneration::CleHote,
        "certificat" => Regeneration::Certificat,
        "ac_smtp" => Regeneration::AcSmtp,
        _ => return Err("« objet » : cle_hote, certificat ou ac_smtp".into()),
    };
    let mut g = verrou();
    let Some(d) = g.as_mut() else {
        return Err("serveurs de test non démarrés (syncrust_serveurs_test_demarrer)".into());
    };
    d.serveurs
        .regenerer(objet)
        .map_err(|e| format!("régénération impossible : {}", e.kind()))?;
    Ok(reponse(&d.serveurs, racine, d.prefixe.as_deref()))
}
