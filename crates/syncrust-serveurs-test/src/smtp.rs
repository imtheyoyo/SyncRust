//! Récepteur SMTP de test : EHLO, STARTTLS, TLS implicite (second port),
//! AUTH PLAIN et LOGIN contre le compte de test, MAIL, RCPT, DATA, RSET, NOOP,
//! QUIT. 127.0.0.1 seulement. Chaque message accepté est conservé
//! ([`crate::Serveurs::messages_recus`]), rangé en `.eml` sous
//! `serveurs_test/smtp/recus/` ; ses pièces jointes sont extraites sous
//! `serveurs_test/smtp/pieces/<n>/` (noms assainis, `..` impossible).

use crate::mime::{self, assainir_nom, base64_decoder, texte_charset};
use crate::{verrou, GardeSession, Partage};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Taille maximale d'un message (25 Mio).
pub const MESSAGE_MAX: usize = 25 * 1024 * 1024;
const LIGNE_MAX: usize = 1024 * 1024;
const CONSERVES: usize = 200;
const INACTIVITE: Duration = Duration::from_secs(60);
const PAS: Duration = Duration::from_millis(250);

/// Partie d'un message reçu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartieRecue {
    /// Nom assaini (celui du fichier extrait pour une pièce jointe).
    pub nom: String,
    pub type_mime: String,
    pub taille: u64,
    pub piece_jointe: bool,
    /// Fichier extrait (pièces jointes seulement).
    pub chemin: Option<PathBuf>,
}

/// Message accepté.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRecu {
    /// Numéro d'ordre (nom du `.eml`).
    pub id: u64,
    /// Expéditeur de l'enveloppe (`MAIL FROM`).
    pub de: String,
    /// Destinataires de l'enveloppe (`RCPT TO`).
    pub a: Vec<String>,
    /// En-tête `Subject`, mots encodés décodés.
    pub objet: String,
    /// Reçu sous TLS (STARTTLS ou TLS implicite).
    pub chiffre: bool,
    /// Utilisateur authentifié, le cas échéant.
    pub authentifie: Option<String>,
    /// En-têtes du message (valeurs décodées).
    pub en_tetes: Vec<(String, String)>,
    /// Première partie `text/plain` (vide sinon).
    pub texte: String,
    /// Première partie `text/html`.
    pub html: Option<String>,
    pub parties: Vec<PartieRecue>,
    pub eml: PathBuf,
}

/// Variantes injectables du récepteur SMTP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PannesSmtp {
    /// STARTTLS n'est pas annoncé et refusé (502) sur le port en clair.
    pub sans_starttls: bool,
    /// Toute authentification est refusée (535).
    pub refuser_auth: bool,
    /// `MAIL FROM` reçoit une réponse temporaire (451).
    pub code_temporaire: bool,
    /// Temporisation avant chaque réponse.
    pub delai_ms: u32,
}

/// Compteurs d'activité du récepteur SMTP.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSmtp {
    pub connexions: u64,
    /// Passages en TLS réussis par STARTTLS.
    pub starttls: u64,
    /// STARTTLS demandé mais refusé (`sans_starttls`).
    pub starttls_refuses: u64,
    pub auth_reussies: u64,
    pub auth_refusees: u64,
    pub messages: u64,
}

/// État du récepteur, dans [`Partage`].
pub(crate) struct EtatSmtp {
    pannes: Mutex<PannesSmtp>,
    messages: Mutex<Vec<MessageRecu>>,
    seq: AtomicU64,
    dossier: PathBuf,
    pub tls: Mutex<Arc<ServerConfig>>,
    utilisateur: String,
    mot_de_passe: Zeroizing<String>,
    stats: Mutex<StatsSmtp>,
}

fn dernier_numero(dossier: &Path) -> u64 {
    std::fs::read_dir(dossier)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .split('.')
                .next()
                .and_then(|n| n.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
}

impl EtatSmtp {
    pub(crate) fn nouveau(
        dossier: PathBuf,
        tls: Arc<ServerConfig>,
        utilisateur: &str,
        mot_de_passe: Zeroizing<String>,
    ) -> std::io::Result<EtatSmtp> {
        std::fs::create_dir_all(dossier.join("recus"))?;
        std::fs::create_dir_all(dossier.join("pieces"))?;
        let seq =
            dernier_numero(&dossier.join("recus")).max(dernier_numero(&dossier.join("pieces")));
        Ok(EtatSmtp {
            pannes: Mutex::new(PannesSmtp::default()),
            messages: Mutex::new(Vec::new()),
            seq: AtomicU64::new(seq),
            dossier,
            tls: Mutex::new(tls),
            utilisateur: utilisateur.to_string(),
            mot_de_passe,
            stats: Mutex::new(StatsSmtp::default()),
        })
    }

    pub(crate) fn pannes(&self) -> PannesSmtp {
        verrou(&self.pannes).clone()
    }

    pub(crate) fn configurer(&self, p: PannesSmtp) {
        *verrou(&self.pannes) = p;
    }

    pub(crate) fn messages(&self, vider: bool) -> Vec<MessageRecu> {
        let mut g = verrou(&self.messages);
        if vider {
            g.drain(..).collect()
        } else {
            g.clone()
        }
    }

    pub(crate) fn stats(&self) -> StatsSmtp {
        *verrou(&self.stats)
    }

    fn compter(&self, f: impl FnOnce(&mut StatsSmtp)) {
        f(&mut verrou(&self.stats));
    }
}

pub(crate) fn lancer(p: Arc<Partage>, l: TcpListener, implicite: bool) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = l.set_nonblocking(true);
        while !p.arretee() {
            match l.accept() {
                Ok((flux, _)) => {
                    let garde = GardeSession::nouvelle(&p);
                    let p2 = p.clone();
                    std::thread::spawn(move || {
                        let _garde = garde;
                        let _ = session(&p2, flux, implicite);
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    })
}

enum Flux {
    Clair(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
    Vide,
}

impl Read for Flux {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Flux::Clair(s) => s.read(b),
            Flux::Tls(s) => s.read(b),
            Flux::Vide => Err(ErrorKind::NotConnected.into()),
        }
    }
}

impl Write for Flux {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Flux::Clair(s) => s.write(b),
            Flux::Tls(s) => s.write(b),
            Flux::Vide => Err(ErrorKind::NotConnected.into()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Flux::Clair(s) => s.flush(),
            Flux::Tls(s) => s.flush(),
            Flux::Vide => Ok(()),
        }
    }
}

struct Session {
    p: Arc<Partage>,
    flux: Flux,
    tampon: Vec<u8>,
    chiffre: bool,
    de: Option<String>,
    a: Vec<String>,
    auth: Option<String>,
}

fn session(p: &Arc<Partage>, flux: TcpStream, implicite: bool) -> std::io::Result<()> {
    flux.set_nonblocking(false)?;
    flux.set_nodelay(true)?;
    flux.set_read_timeout(Some(PAS))?;
    flux.set_write_timeout(Some(Duration::from_secs(20)))?;
    p.smtp.compter(|s| s.connexions += 1);
    let flux = if implicite {
        let tls = verrou(&p.smtp.tls).clone();
        let c = ServerConnection::new(tls).map_err(std::io::Error::other)?;
        Flux::Tls(Box::new(StreamOwned::new(c, flux)))
    } else {
        Flux::Clair(flux)
    };
    let mut s = Session {
        p: p.clone(),
        flux,
        tampon: Vec::new(),
        chiffre: implicite,
        de: None,
        a: Vec::new(),
        auth: None,
    };
    s.executer()
}

fn adresse(arg: &str) -> Option<String> {
    let d = arg.find('<')?;
    let f = arg[d..].find('>')? + d;
    Some(arg[d + 1..f].to_string())
}

impl Session {
    fn ligne(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        let debut = Instant::now();
        loop {
            if let Some(i) = self.tampon.iter().position(|&c| c == b'\n') {
                let mut l: Vec<u8> = self.tampon.drain(..=i).collect();
                l.pop();
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                return Ok(Some(l));
            }
            if self.tampon.len() > LIGNE_MAX {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut bloc = [0u8; 8192];
            match self.flux.read(&mut bloc) {
                Ok(0) => return Ok(None),
                Ok(n) => self.tampon.extend_from_slice(&bloc[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if self.p.arretee() || debut.elapsed() > INACTIVITE {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn envoyer(&mut self, texte: &str) -> std::io::Result<()> {
        let ms = self.p.smtp.pannes().delai_ms;
        let fin = Instant::now() + Duration::from_millis(u64::from(ms));
        while Instant::now() < fin && !self.p.arretee() {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.flux.write_all(texte.as_bytes())?;
        self.flux.write_all(b"\r\n")?;
        self.flux.flush()
    }

    fn reinitialiser(&mut self) {
        self.de = None;
        self.a.clear();
    }

    fn executer(&mut self) -> std::io::Result<()> {
        self.envoyer("220 127.0.0.1 Récepteur SMTP de test SyncRust")?;
        while let Some(l) = self.ligne()? {
            let texte = String::from_utf8_lossy(&l).into_owned();
            let (cmd, arg) = texte.split_once(' ').unwrap_or((texte.as_str(), ""));
            let cmd = cmd.to_ascii_uppercase();
            let pannes = self.p.smtp.pannes();
            match cmd.as_str() {
                "EHLO" | "HELO" => {
                    self.reinitialiser();
                    if cmd == "HELO" {
                        self.envoyer("250 127.0.0.1")?;
                        continue;
                    }
                    let mut v = vec!["250-127.0.0.1".to_string()];
                    v.push(format!("250-SIZE {MESSAGE_MAX}"));
                    v.push("250-8BITMIME".to_string());
                    if !self.chiffre && !pannes.sans_starttls {
                        v.push("250-STARTTLS".to_string());
                    }
                    if self.chiffre {
                        v.push("250-AUTH PLAIN LOGIN".to_string());
                    }
                    v.push("250 SMTPUTF8".to_string());
                    self.envoyer(&v.join("\r\n"))?;
                }
                "STARTTLS" => {
                    if self.chiffre || pannes.sans_starttls {
                        self.p.smtp.compter(|s| s.starttls_refuses += 1);
                        self.envoyer("502 5.5.1 STARTTLS indisponible")?;
                    } else if !self.tampon.is_empty() {
                        self.envoyer("503 5.5.1 données reçues avant STARTTLS")?;
                    } else {
                        self.envoyer("220 2.0.0 Prêt pour TLS")?;
                        let Flux::Clair(tcp) = std::mem::replace(&mut self.flux, Flux::Vide) else {
                            return Ok(());
                        };
                        let tls = verrou(&self.p.smtp.tls).clone();
                        let c = ServerConnection::new(tls).map_err(std::io::Error::other)?;
                        self.flux = Flux::Tls(Box::new(StreamOwned::new(c, tcp)));
                        self.chiffre = true;
                        self.auth = None;
                        self.reinitialiser();
                        self.p.smtp.compter(|s| s.starttls += 1);
                    }
                }
                "AUTH" => self.authentifier(arg)?,
                "MAIL" => {
                    if pannes.code_temporaire {
                        self.envoyer("451 4.3.0 Erreur temporaire, réessayer plus tard")?;
                    } else if let Some(d) = adresse(arg) {
                        self.reinitialiser();
                        self.de = Some(d);
                        self.envoyer("250 2.1.0 OK")?;
                    } else {
                        self.envoyer("501 5.1.7 adresse invalide")?;
                    }
                }
                "RCPT" => {
                    if self.de.is_none() {
                        self.envoyer("503 5.5.1 MAIL d'abord")?;
                    } else if self.a.len() >= 100 {
                        self.envoyer("452 4.5.3 trop de destinataires")?;
                    } else if let Some(d) = adresse(arg) {
                        self.a.push(d);
                        self.envoyer("250 2.1.5 OK")?;
                    } else {
                        self.envoyer("501 5.1.3 adresse invalide")?;
                    }
                }
                "DATA" => {
                    if self.de.is_none() || self.a.is_empty() {
                        self.envoyer("503 5.5.1 MAIL et RCPT d'abord")?;
                    } else {
                        self.envoyer("354 Fin par <CRLF>.<CRLF>")?;
                        self.donnees()?;
                    }
                }
                "RSET" => {
                    self.reinitialiser();
                    self.envoyer("250 2.0.0 OK")?;
                }
                "NOOP" => self.envoyer("250 2.0.0 OK")?,
                "QUIT" => {
                    self.envoyer("221 2.0.0 Au revoir")?;
                    return Ok(());
                }
                _ => self.envoyer("502 5.5.2 commande non reconnue")?,
            }
        }
        Ok(())
    }

    fn refuser_auth(&mut self) -> std::io::Result<()> {
        self.p.smtp.compter(|s| s.auth_refusees += 1);
        self.envoyer("535 5.7.8 Authentification refusée")
    }

    fn lire_b64(&mut self, invite: &str) -> std::io::Result<Option<Vec<u8>>> {
        self.envoyer(&format!("334 {invite}"))?;
        Ok(self.ligne()?.and_then(|l| base64_decoder(&l)))
    }

    fn authentifier(&mut self, arg: &str) -> std::io::Result<()> {
        if !self.chiffre {
            return self.envoyer("538 5.7.11 Chiffrement exigé pour l'authentification");
        }
        let (meca, initial) = arg.split_once(' ').unwrap_or((arg, ""));
        let (utilisateur, mdp) = match meca.to_ascii_uppercase().as_str() {
            "PLAIN" => {
                let brut = if initial.is_empty() {
                    self.lire_b64("")?
                } else {
                    base64_decoder(initial.as_bytes())
                };
                let Some(brut) = brut else {
                    return self.refuser_auth();
                };
                let mut champs = brut.split(|&c| c == 0);
                let (_, u, m) = (champs.next(), champs.next(), champs.next());
                (
                    String::from_utf8_lossy(u.unwrap_or(b"")).into_owned(),
                    Zeroizing::new(String::from_utf8_lossy(m.unwrap_or(b"")).into_owned()),
                )
            }
            "LOGIN" => {
                let u = if initial.is_empty() {
                    self.lire_b64("VXNlcm5hbWU6")?
                } else {
                    base64_decoder(initial.as_bytes())
                };
                let Some(u) = u else {
                    return self.refuser_auth();
                };
                let Some(m) = self.lire_b64("UGFzc3dvcmQ6")? else {
                    return self.refuser_auth();
                };
                (
                    String::from_utf8_lossy(&u).into_owned(),
                    Zeroizing::new(String::from_utf8_lossy(&m).into_owned()),
                )
            }
            _ => return self.envoyer("504 5.5.4 mécanisme non pris en charge"),
        };
        let etat = &self.p.smtp;
        let bon = !etat.pannes().refuser_auth
            && egal(utilisateur.as_bytes(), etat.utilisateur.as_bytes())
                & egal(mdp.as_bytes(), etat.mot_de_passe.as_bytes());
        if bon {
            self.auth = Some(utilisateur);
            self.p.smtp.compter(|s| s.auth_reussies += 1);
            self.envoyer("235 2.7.0 Authentification réussie")
        } else {
            self.refuser_auth()
        }
    }

    fn donnees(&mut self) -> std::io::Result<()> {
        let mut message: Vec<u8> = Vec::new();
        let mut trop_grand = false;
        loop {
            let Some(l) = self.ligne()? else {
                return Ok(());
            };
            if l == b"." {
                break;
            }
            let l: &[u8] = if l.starts_with(b"..") { &l[1..] } else { &l };
            if message.len() + l.len() + 2 > MESSAGE_MAX {
                trop_grand = true;
                continue;
            }
            if !trop_grand {
                message.extend_from_slice(l);
                message.extend_from_slice(b"\r\n");
            }
        }
        if trop_grand {
            self.reinitialiser();
            return self.envoyer("552 5.3.4 message trop grand (25 Mio au plus)");
        }
        let de = self.de.take().unwrap_or_default();
        let a = std::mem::take(&mut self.a);
        match enregistrer(&self.p, de, a, self.chiffre, self.auth.clone(), &message) {
            Ok(id) => self.envoyer(&format!("250 2.0.0 OK : message {id} accepté")),
            Err(_) => self.envoyer("451 4.3.0 erreur interne du récepteur"),
        }
    }
}

/// Comparaison sans sortie anticipée (aucune importance ici, mais gratuite).
fn egal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn enregistrer(
    p: &Partage,
    de: String,
    a: Vec<String>,
    chiffre: bool,
    authentifie: Option<String>,
    donnees: &[u8],
) -> std::io::Result<u64> {
    let etat = &p.smtp;
    let id = etat.seq.fetch_add(1, Ordering::SeqCst) + 1;
    let eml = etat.dossier.join("recus").join(format!("{id:06}.eml"));
    std::fs::write(&eml, donnees)?;
    let brut = mime::analyser(donnees);
    let objet = brut
        .en_tetes
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("subject"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let dossier_pieces = etat.dossier.join("pieces").join(id.to_string());
    let mut texte = String::new();
    let mut html = None;
    let mut parties = Vec::new();
    let mut crees = false;
    for (k, pb) in brut.parties.iter().enumerate() {
        let charset = pb.charset.as_deref();
        if !pb.piece_jointe {
            if pb.type_mime == "text/plain" && texte.is_empty() {
                texte = texte_charset(&pb.contenu, charset);
            } else if pb.type_mime == "text/html" && html.is_none() {
                html = Some(texte_charset(&pb.contenu, charset));
            }
        }
        let repli = format!("piece_{}", k + 1);
        let mut nom = assainir_nom(pb.nom.as_deref().unwrap_or(""), &repli);
        let mut chemin = None;
        if pb.piece_jointe {
            if !crees {
                std::fs::create_dir_all(&dossier_pieces)?;
                crees = true;
            }
            // Doublon dans le même message : préfixe par le rang de la partie.
            if parties.iter().any(|q: &PartieRecue| q.nom == nom) {
                nom = format!("{}_{nom}", k + 1);
            }
            let cible = dossier_pieces.join(&nom);
            // `create_new` : jamais d'écrasement ni de suivi d'un lien existant.
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&cible)?;
            f.write_all(&pb.contenu)?;
            chemin = Some(cible);
        }
        parties.push(PartieRecue {
            nom,
            type_mime: pb.type_mime.clone(),
            taille: pb.contenu.len() as u64,
            piece_jointe: pb.piece_jointe,
            chemin,
        });
    }
    let m = MessageRecu {
        id,
        de,
        a,
        objet,
        chiffre,
        authentifie,
        en_tetes: brut.en_tetes,
        texte,
        html,
        parties,
        eml,
    };
    {
        let mut g = verrou(&etat.messages);
        if g.len() >= CONSERVES {
            g.remove(0);
        }
        g.push(m);
    }
    etat.compter(|s| s.messages += 1);
    Ok(id)
}
