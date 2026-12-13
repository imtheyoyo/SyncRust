//! Serveur FTP / FTPS de test (threads standard, rustls pour le TLS).
//!
//! Commandes : USER, PASS, AUTH TLS, PBSZ, PROT, FEAT, OPTS, SYST, TYPE, PWD,
//! CWD, CDUP, MKD, RMD, DELE, RNFR, RNTO, SIZE, MDTM, MFMT, SITE UTIME, MLSD,
//! MLST, LIST, NLST, PASV, EPSV, PORT, EPRT, REST, RETR, STOR, APPE, NOOP,
//! QUIT, ABOR.
//!
//! - `SITE UTIME` : formes `SITE UTIME <AAAAMMJJhhmmss> <chemin>` et
//!   `SITE UTIME <chemin> <atime> <mtime> <ctime> UTC`.
//! - `MDTM <AAAAMMJJhhmmss> <chemin>` pose la date (sauf panne
//!   `sans_mdtm_ecriture`).
//! - `PORT`/`EPRT` vers une adresse autre que 127.0.0.1 sont refusés.
//! - `TYPE` est accepté mais ignoré : tout est transféré en binaire.
//! - FTPS implicite : le canal de données est chiffré dès la connexion
//!   (`PROT P` implicite) ; `PROT C` reste possible sauf panne `exiger_tls`.

use crate::confinement::{DernierLien, ErreurChemin, Racine};
use crate::dates;
use crate::{GardeSession, Pannes, Partage};
use rustls::{ServerConnection, StreamOwned};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DELAI_INACTIVITE: Duration = Duration::from_secs(120);
const DELAI_DONNEES: Duration = Duration::from_secs(30);
const PAS: Duration = Duration::from_millis(250);

/// Lance l'écoute ; `implicite` : TLS dès la connexion (FTPS implicite).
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
                        session(p2, flux, implicite);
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

fn session(p: Arc<Partage>, flux: TcpStream, implicite: bool) {
    let _ = flux.set_nonblocking(false);
    let _ = flux.set_nodelay(true);
    let _ = flux.set_read_timeout(Some(PAS));
    let _ = flux.set_write_timeout(Some(Duration::from_secs(20)));
    let ctrl = if implicite {
        match ServerConnection::new(p.tls()) {
            Ok(c) => Flux::Tls(Box::new(StreamOwned::new(c, flux))),
            Err(_) => return,
        }
    } else {
        Flux::Clair(flux)
    };
    let mut s = Session {
        p,
        ctrl,
        tampon: Vec::new(),
        tls_actif: implicite,
        // FTPS implicite : données chiffrées par défaut (comme FileZilla Server).
        prot_p: implicite,
        pbsz: implicite,
        utilisateur: None,
        connecte: false,
        cwd: "/".to_string(),
        rest: 0,
        rnfr: None,
        pasv: None,
        actif: None,
        activite: Instant::now(),
        pannes: Pannes::default(),
    };
    let _ = s.executer();
}

/// Flux de contrôle ou de données : clair ou TLS.
enum Flux {
    Clair(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
    Vide,
}

impl Flux {
    fn tcp(&self) -> Option<&TcpStream> {
        match self {
            Flux::Clair(s) => Some(s),
            Flux::Tls(s) => Some(&s.sock),
            Flux::Vide => None,
        }
    }

    /// Coupure brutale (sans `close_notify` ni échange de fin).
    fn couper(&self) {
        if let Some(s) = self.tcp() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    /// Fin propre : `close_notify` en TLS, puis fin d'émission.
    fn fermer(&mut self) {
        match self {
            Flux::Clair(s) => {
                let _ = s.flush();
                let _ = s.shutdown(Shutdown::Write);
            }
            Flux::Tls(s) => {
                s.conn.send_close_notify();
                let _ = s.flush();
                let _ = s.sock.shutdown(Shutdown::Write);
            }
            Flux::Vide => {}
        }
    }
}

impl Read for Flux {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Flux::Clair(s) => s.read(b),
            Flux::Tls(s) => s.read(b),
            Flux::Vide => Ok(0),
        }
    }
}

impl Write for Flux {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Flux::Clair(s) => s.write(b),
            Flux::Tls(s) => s.write(b),
            Flux::Vide => Err(ErrorKind::NotConnected.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Flux::Clair(s) => s.flush(),
            Flux::Tls(s) => s.flush(),
            Flux::Vide => Ok(()),
        }
    }
}

fn delai_depasse(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Nature d'une entrée de dossier.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nature {
    Fichier,
    Dossier,
    Lien,
}

struct Entree {
    nom: String,
    nature: Nature,
    taille: u64,
    mtime: i64,
    ms: u32,
    cible: Option<String>,
}

fn lire_entree(nom: String, chemin: &Path) -> Option<Entree> {
    let m = std::fs::symlink_metadata(chemin).ok()?;
    let t = m.file_type();
    let nature = if t.is_symlink() {
        Nature::Lien
    } else if t.is_dir() {
        Nature::Dossier
    } else {
        Nature::Fichier
    };
    let (mtime, ms) = match m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    {
        Some(d) => (d.as_secs() as i64, d.subsec_millis()),
        None => (0, 0),
    };
    let cible = if nature == Nature::Lien {
        std::fs::read_link(chemin)
            .ok()
            .map(|c| c.to_string_lossy().into_owned())
    } else {
        None
    };
    Some(Entree {
        nom,
        nature,
        taille: if nature == Nature::Fichier {
            m.len()
        } else {
            0
        },
        mtime,
        ms,
        cible,
    })
}

fn lister(dossier: &Path) -> io::Result<Vec<Entree>> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(dossier)? {
        let e = e?;
        let nom = e.file_name().to_string_lossy().into_owned();
        if let Some(x) = lire_entree(nom, &e.path()) {
            v.push(x);
        }
    }
    v.sort_by(|a, b| a.nom.cmp(&b.nom));
    Ok(v)
}

fn maintenant() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Pose la date de modification (fichier, ou dossier là où le système le permet).
fn poser_mtime(chemin: &Path, t: i64) -> io::Result<()> {
    if t < 0 {
        return Err(ErrorKind::InvalidInput.into());
    }
    let moment = UNIX_EPOCH + Duration::from_secs(t as u64);
    match OpenOptions::new().write(true).open(chemin) {
        Ok(f) => f.set_modified(moment),
        Err(_) => File::open(chemin)?.set_modified(moment),
    }
}

struct Session {
    p: Arc<Partage>,
    ctrl: Flux,
    tampon: Vec<u8>,
    tls_actif: bool,
    prot_p: bool,
    pbsz: bool,
    utilisateur: Option<String>,
    connecte: bool,
    cwd: String,
    rest: u64,
    rnfr: Option<String>,
    pasv: Option<TcpListener>,
    actif: Option<SocketAddr>,
    activite: Instant,
    pannes: Pannes,
}

impl Session {
    fn executer(&mut self) -> io::Result<()> {
        if self.p.connexion_refusee(false) {
            let _ = self.repondre(421, "Service indisponible (panne injectée)");
            self.ctrl.couper();
            return Ok(());
        }
        self.repondre(220, "Serveur FTP de test SyncRust")?;
        while let Some(ligne) = self.lire_ligne()? {
            let (cmd, arg) = match ligne.split_once(' ') {
                Some((c, a)) => (c.to_ascii_uppercase(), a.to_string()),
                None => (ligne.to_ascii_uppercase(), String::new()),
            };
            self.pannes = self.p.pannes_ftp();
            if self.pannes.latence_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.pannes.latence_ms as u64));
            }
            if !self.commande(&cmd, &arg)? {
                break;
            }
        }
        self.ctrl.fermer();
        Ok(())
    }

    fn lire_ligne(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(pos) = self.tampon.iter().position(|&b| b == b'\n') {
                let brut: Vec<u8> = self.tampon.drain(..=pos).collect();
                let texte = String::from_utf8_lossy(&brut);
                return Ok(Some(texte.trim_end_matches(['\r', '\n']).to_string()));
            }
            if self.tampon.len() > 8192 {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut buf = [0u8; 2048];
            match self.ctrl.read(&mut buf) {
                Ok(0) => return Ok(None),
                Ok(n) => {
                    self.tampon.extend_from_slice(&buf[..n]);
                    self.activite = Instant::now();
                }
                Err(e) if delai_depasse(&e) => {
                    if self.p.arretee() || self.activite.elapsed() > DELAI_INACTIVITE {
                        return Ok(None);
                    }
                }
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    fn repondre(&mut self, code: u16, texte: &str) -> io::Result<()> {
        write!(self.ctrl, "{code} {texte}\r\n")?;
        self.ctrl.flush()
    }

    fn repondre_multi(
        &mut self,
        code: u16,
        debut: &str,
        lignes: &[String],
        fin: &str,
    ) -> io::Result<()> {
        let mut s = format!("{code}-{debut}\r\n");
        for l in lignes {
            s.push(' ');
            s.push_str(l);
            s.push_str("\r\n");
        }
        s.push_str(&format!("{code} {fin}\r\n"));
        self.ctrl.write_all(s.as_bytes())?;
        self.ctrl.flush()
    }

    /// Chemin virtuel et réel de `arg`, ou une réponse d'erreur (→ `None`).
    fn resoudre(
        &mut self,
        arg: &str,
        dernier: DernierLien,
    ) -> io::Result<Option<(String, std::path::PathBuf)>> {
        let virt = match Racine::normaliser(&self.cwd, arg) {
            Ok(v) => v,
            Err(_) => {
                self.repondre(553, "Nom de chemin refusé")?;
                return Ok(None);
            }
        };
        match self.p.racine_ftp.reel(&virt, dernier) {
            Ok(r) => Ok(Some((virt, r))),
            Err(ErreurChemin::Lien) => {
                self.repondre(550, "Lien non suivi")?;
                Ok(None)
            }
            Err(_) => {
                self.repondre(550, "Chemin refusé")?;
                Ok(None)
            }
        }
    }

    /// Retourne `false` pour terminer la session.
    fn commande(&mut self, cmd: &str, arg: &str) -> io::Result<bool> {
        const SANS_CONNEXION: [&str; 10] = [
            "USER", "PASS", "QUIT", "NOOP", "FEAT", "AUTH", "PBSZ", "PROT", "OPTS", "SYST",
        ];
        if !self.connecte && !SANS_CONNEXION.contains(&cmd) {
            self.repondre(530, "Connectez-vous avec USER et PASS")?;
            return Ok(true);
        }
        match cmd {
            "USER" => {
                if self.pannes.exiger_tls && !self.tls_actif {
                    self.repondre(530, "TLS requis (AUTH TLS)")?;
                } else {
                    self.utilisateur = Some(arg.to_string());
                    self.connecte = false;
                    self.repondre(331, "Mot de passe requis")?;
                }
            }
            "PASS" => match self.utilisateur.take() {
                None => self.repondre(503, "USER d'abord")?,
                Some(u) => {
                    let c = &self.p.compte_ftp;
                    if u == c.utilisateur
                        && egal_constant(arg.as_bytes(), c.mot_de_passe.as_bytes())
                    {
                        self.connecte = true;
                        self.repondre(230, "Connecté")?;
                    } else {
                        self.repondre(530, "Identifiants refusés")?;
                    }
                }
            },
            "QUIT" => {
                self.repondre(221, "Au revoir")?;
                return Ok(false);
            }
            "NOOP" => self.repondre(200, "OK")?,
            "SYST" => self.repondre(215, "UNIX Type: L8")?,
            "TYPE" | "MODE" | "STRU" => self.repondre(200, "OK")?,
            "FEAT" => {
                let mut f = vec![
                    "UTF8".to_string(),
                    "AUTH TLS".into(),
                    "PBSZ".into(),
                    "PROT".into(),
                ];
                if !self.pannes.sans_mlsd {
                    f.push("MLST type*;size*;modify*;perm*;".into());
                }
                if !self.pannes.sans_mfmt {
                    f.push("MFMT".into());
                }
                f.extend(["SIZE", "MDTM", "REST STREAM", "EPSV", "TVFS"].map(String::from));
                self.repondre_multi(211, "Extensions :", &f, "Fin")?;
            }
            "OPTS" => {
                let a = arg.to_ascii_uppercase();
                if a.starts_with("UTF8") || a.starts_with("MLST") {
                    self.repondre(200, "OK")?;
                } else {
                    self.repondre(501, "Option inconnue")?;
                }
            }
            "AUTH" => self.auth(arg)?,
            "PBSZ" => {
                if self.tls_actif {
                    self.pbsz = true;
                    self.repondre(200, "PBSZ=0")?;
                } else {
                    self.repondre(503, "AUTH TLS d'abord")?;
                }
            }
            "PROT" => {
                if !self.tls_actif {
                    self.repondre(503, "AUTH TLS d'abord")?;
                } else {
                    match arg.to_ascii_uppercase().as_str() {
                        "P" => {
                            self.prot_p = true;
                            self.repondre(200, "Données protégées")?;
                        }
                        "C" if !self.pannes.exiger_tls => {
                            self.prot_p = false;
                            self.repondre(200, "Données en clair")?;
                        }
                        "C" => self.repondre(534, "Données en clair refusées")?,
                        _ => self.repondre(504, "Niveau inconnu")?,
                    }
                }
            }
            "PWD" | "XPWD" => {
                let c = self.cwd.replace('"', "\"\"");
                self.repondre(257, &format!("\"{c}\" est le dossier courant"))?;
            }
            "CWD" | "XCWD" => {
                if let Some((virt, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    if reel.is_dir() {
                        self.cwd = virt;
                        self.repondre(250, "Dossier changé")?;
                    } else {
                        self.repondre(550, "Pas un dossier")?;
                    }
                }
            }
            "CDUP" | "XCUP" => {
                self.cwd = Racine::parent_virtuel(&self.cwd);
                self.repondre(250, "Dossier changé")?;
            }
            "MKD" | "XMKD" => {
                if let Some((virt, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    match std::fs::create_dir(&reel) {
                        Ok(()) => {
                            let v = virt.replace('"', "\"\"");
                            self.repondre(257, &format!("\"{v}\" créé"))?;
                        }
                        Err(_) => self.repondre(550, "Création impossible")?,
                    }
                }
            }
            "RMD" | "XRMD" => {
                if let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    match std::fs::remove_dir(&reel) {
                        Ok(()) => self.repondre(250, "Dossier supprimé")?,
                        Err(_) => self.repondre(550, "Suppression impossible")?,
                    }
                }
            }
            "DELE" => {
                if let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    match std::fs::remove_file(&reel) {
                        Ok(()) => self.repondre(250, "Fichier supprimé")?,
                        Err(_) => self.repondre(550, "Suppression impossible")?,
                    }
                }
            }
            "RNFR" => {
                if let Some((virt, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    if reel.exists() && virt != "/" {
                        self.rnfr = Some(virt);
                        self.repondre(350, "Prêt pour RNTO")?;
                    } else {
                        self.repondre(550, "Introuvable")?;
                    }
                }
            }
            "RNTO" => self.rnto(arg)?,
            "SIZE" if self.pannes.refuser_size => {
                self.repondre(502, "SIZE non disponible")?;
            }
            "SIZE" => {
                if let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? {
                    match std::fs::metadata(&reel) {
                        Ok(m) if m.is_file() => self.repondre(213, &m.len().to_string())?,
                        _ => self.repondre(550, "Pas un fichier")?,
                    }
                }
            }
            "MDTM" => self.mdtm(arg)?,
            "MFMT" => self.mfmt(arg)?,
            "SITE" => self.site(arg)?,
            "REST" => match arg.trim().parse::<u64>() {
                Ok(n) => {
                    self.rest = n;
                    self.repondre(350, &format!("Reprise à {n}"))?;
                }
                Err(_) => self.repondre(501, "Position invalide")?,
            },
            "PASV" => self.pasv(false)?,
            "EPSV" => {
                if arg.eq_ignore_ascii_case("ALL") {
                    self.repondre(200, "OK")?;
                } else {
                    self.pasv(true)?;
                }
            }
            "PORT" => self.port(arg)?,
            "EPRT" => self.eprt(arg)?,
            "RETR" => self.retr(arg)?,
            "STOR" => self.stor(arg, false)?,
            "APPE" => self.stor(arg, true)?,
            "LIST" => self.listing(arg, Format::Liste)?,
            "NLST" => self.listing(arg, Format::Noms)?,
            "MLSD" => {
                if self.pannes.sans_mlsd {
                    self.repondre(502, "MLSD non implémenté")?;
                } else {
                    self.listing(arg, Format::Mlsd)?;
                }
            }
            "MLST" => {
                if self.pannes.sans_mlsd {
                    self.repondre(502, "MLST non implémenté")?;
                } else {
                    self.mlst(arg)?;
                }
            }
            "ABOR" => self.repondre(226, "Rien à interrompre")?,
            "HELP" => self.repondre(214, "Serveur de test")?,
            _ => self.repondre(500, "Commande inconnue")?,
        }
        Ok(true)
    }

    fn auth(&mut self, arg: &str) -> io::Result<()> {
        let a = arg.to_ascii_uppercase();
        if a != "TLS" && a != "TLS-C" {
            return self.repondre(504, "Mécanisme inconnu");
        }
        if self.tls_actif {
            return self.repondre(503, "TLS déjà actif");
        }
        self.repondre(234, "AUTH TLS accepté")?;
        let ancien = std::mem::replace(&mut self.ctrl, Flux::Vide);
        match ancien {
            Flux::Clair(tcp) => match ServerConnection::new(self.p.tls()) {
                Ok(c) => self.ctrl = Flux::Tls(Box::new(StreamOwned::new(c, tcp))),
                Err(_) => return Err(ErrorKind::InvalidData.into()),
            },
            autre => self.ctrl = autre,
        }
        self.tls_actif = true;
        self.prot_p = false;
        self.pbsz = false;
        self.utilisateur = None;
        self.connecte = false;
        self.tampon.clear();
        Ok(())
    }

    fn rnto(&mut self, arg: &str) -> io::Result<()> {
        let Some(de) = self.rnfr.take() else {
            return self.repondre(503, "RNFR d'abord");
        };
        let Some((_, vers)) = self.resoudre(arg, DernierLien::Refuser)? else {
            return Ok(());
        };
        let Ok(source) = self.p.racine_ftp.reel(&de, DernierLien::Refuser) else {
            return self.repondre(550, "Source refusée");
        };
        if vers.exists() && self.pannes.refuser_renommage_ecrasant {
            return self.repondre(550, "Le nom existe déjà");
        }
        match std::fs::rename(&source, &vers) {
            Ok(()) => self.repondre(250, "Renommé"),
            Err(_) => self.repondre(550, "Renommage impossible"),
        }
    }

    fn decalage(&self) -> i64 {
        self.pannes.decalage_dates_s
    }

    fn mdtm(&mut self, arg: &str) -> io::Result<()> {
        // Forme écriture : `MDTM <date> <chemin>`.
        if let Some((d, reste)) = arg.split_once(' ') {
            if let (false, Some(t)) = (self.pannes.sans_mdtm_ecriture, dates::analyser_mdtm(d)) {
                if !reste.is_empty() {
                    return self.poser_date(reste, t, 213);
                }
            }
        }
        let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? else {
            return Ok(());
        };
        match lire_entree(String::new(), &reel) {
            Some(e) if e.nature == Nature::Fichier => {
                let ms = self.pannes.dates_millisecondes.then_some(e.ms);
                let t = dates::formater_mdtm(e.mtime + self.decalage(), ms);
                self.repondre(213, &t)
            }
            _ => self.repondre(550, "Pas un fichier"),
        }
    }

    fn poser_date(&mut self, chemin: &str, t_serveur: i64, code: u16) -> io::Result<()> {
        let Some((_, reel)) = self.resoudre(chemin, DernierLien::Refuser)? else {
            return Ok(());
        };
        match poser_mtime(&reel, t_serveur - self.decalage()) {
            Ok(()) => self.repondre(
                code,
                &format!("Modify={}; {chemin}", dates::formater_mdtm(t_serveur, None)),
            ),
            Err(_) => self.repondre(550, "Date non modifiable"),
        }
    }

    fn mfmt(&mut self, arg: &str) -> io::Result<()> {
        if self.pannes.sans_mfmt {
            return self.repondre(500, "Commande inconnue");
        }
        match arg
            .split_once(' ')
            .and_then(|(d, c)| Some((dates::analyser_mdtm(d)?, c)))
        {
            Some((t, chemin)) => self.poser_date(chemin, t, 213),
            None => self.repondre(501, "Syntaxe : MFMT date chemin"),
        }
    }

    fn site(&mut self, arg: &str) -> io::Result<()> {
        let (sous, reste) = arg.split_once(' ').unwrap_or((arg, ""));
        match sous.to_ascii_uppercase().as_str() {
            "UTIME" if !self.pannes.sans_site_utime => {
                let mots: Vec<&str> = reste.split(' ').collect();
                // `SITE UTIME <date> <chemin>`
                if let Some(t) = mots.first().and_then(|d| dates::analyser_mdtm(d)) {
                    let chemin = reste[mots[0].len()..].trim_start();
                    if !chemin.is_empty() {
                        return self.poser_date(chemin, t, 200);
                    }
                }
                // `SITE UTIME <chemin> <atime> <mtime> <ctime> UTC`
                if mots.len() >= 5 && mots[mots.len() - 1].eq_ignore_ascii_case("UTC") {
                    let n = mots.len();
                    if let Some(t) = dates::analyser_mdtm(mots[n - 3]) {
                        let chemin = mots[..n - 4].join(" ");
                        return self.poser_date(&chemin, t, 200);
                    }
                }
                self.repondre(501, "Syntaxe SITE UTIME invalide")
            }
            "CHMOD" => self.repondre(200, "OK"),
            _ => self.repondre(500, "SITE non pris en charge"),
        }
    }

    // ----- connexions de données -------------------------------------------

    fn pasv(&mut self, etendu: bool) -> io::Result<()> {
        self.actif = None;
        let l = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
            Ok(l) => l,
            Err(_) => return self.repondre(425, "Aucun port disponible"),
        };
        let _ = l.set_nonblocking(true);
        let port = l.local_addr()?.port();
        self.pasv = Some(l);
        if etendu {
            self.repondre(229, &format!("Mode passif étendu (|||{port}|)"))
        } else {
            self.repondre(
                227,
                &format!("Mode passif (127,0,0,1,{},{})", port / 256, port % 256),
            )
        }
    }

    fn port(&mut self, arg: &str) -> io::Result<()> {
        let n: Vec<u16> = arg
            .split(',')
            .filter_map(|x| x.trim().parse().ok())
            .collect();
        if n.len() != 6 || n.iter().any(|&x| x > 255) {
            return self.repondre(501, "Syntaxe PORT invalide");
        }
        if n[..4] != [127, 0, 0, 1] {
            return self.repondre(504, "Adresse refusée (127.0.0.1 seulement)");
        }
        self.pasv = None;
        self.actif = Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            n[4] * 256 + n[5],
        ));
        self.repondre(200, "PORT accepté")
    }

    fn eprt(&mut self, arg: &str) -> io::Result<()> {
        let Some(delim) = arg.chars().next() else {
            return self.repondre(501, "Syntaxe EPRT invalide");
        };
        let champs: Vec<&str> = arg.split(delim).collect();
        // ["", proto, adresse, port, ""]
        if champs.len() < 4 {
            return self.repondre(501, "Syntaxe EPRT invalide");
        }
        let (Ok(ip), Ok(port)) = (champs[2].parse::<IpAddr>(), champs[3].parse::<u16>()) else {
            return self.repondre(501, "Syntaxe EPRT invalide");
        };
        if ip != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return self.repondre(504, "Adresse refusée (127.0.0.1 seulement)");
        }
        self.pasv = None;
        self.actif = Some(SocketAddr::new(ip, port));
        self.repondre(200, "EPRT accepté")
    }

    /// Le canal de données respecte-t-il l'exigence de TLS ?
    fn donnees_permises(&mut self) -> io::Result<bool> {
        if self.pannes.exiger_tls && !(self.tls_actif && self.prot_p) {
            self.repondre(522, "Les données doivent être chiffrées (PROT P)")?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Ouvre la connexion de données (après `150`) ; `425` si impossible.
    fn ouvrir_donnees(&mut self) -> io::Result<Option<Flux>> {
        let tcp = if let Some(l) = self.pasv.take() {
            let limite = Instant::now() + Duration::from_secs(10);
            loop {
                match l.accept() {
                    Ok((s, _)) => break Some(s),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if Instant::now() > limite || self.p.arretee() {
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break None,
                }
            }
        } else if let Some(a) = self.actif.take() {
            TcpStream::connect_timeout(&a, Duration::from_secs(10)).ok()
        } else {
            None
        };
        let Some(tcp) = tcp else {
            self.repondre(425, "Connexion de données impossible")?;
            return Ok(None);
        };
        let _ = tcp.set_nonblocking(false);
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(PAS));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));
        if !self.prot_p {
            return Ok(Some(Flux::Clair(tcp)));
        }
        let Ok(conn) = ServerConnection::new(self.p.tls()) else {
            self.repondre(425, "TLS indisponible")?;
            return Ok(None);
        };
        let mut flux = StreamOwned::new(conn, tcp);
        let limite = Instant::now() + Duration::from_secs(10);
        while flux.conn.is_handshaking() {
            match flux.conn.complete_io(&mut flux.sock) {
                Ok(_) => {}
                Err(e) if delai_depasse(&e) => {
                    if Instant::now() > limite || self.p.arretee() {
                        self.repondre(425, "Négociation TLS des données échouée")?;
                        return Ok(None);
                    }
                }
                Err(_) => {
                    self.repondre(425, "Négociation TLS des données échouée")?;
                    return Ok(None);
                }
            }
        }
        Ok(Some(Flux::Tls(Box::new(flux))))
    }

    /// Coupure injectée : données et contrôle fermés sans réponse.
    fn couper(&mut self, d: &mut Flux) -> io::Error {
        // L'état est mis à jour AVANT la fermeture : un client qui constate la
        // coupure voit déjà les pannes à jour.
        self.p.coupure_declenchee(false);
        d.couper();
        self.ctrl.couper();
        io::Error::other(CoupureInjectee)
    }

    /// Suite d'un transfert : `226` ou `426` ; une coupure injectée termine la session.
    fn terminer(&mut self, mut d: Flux, r: io::Result<()>) -> io::Result<()> {
        match r {
            Ok(()) => {
                d.fermer();
                drop(d);
                self.repondre(226, "Transfert terminé")
            }
            Err(e) if est_coupure(&e) => Err(e),
            Err(_) => {
                d.couper();
                self.repondre(426, "Transfert interrompu")
            }
        }
    }

    // ----- transferts -----------------------------------------------------

    fn retr(&mut self, arg: &str) -> io::Result<()> {
        let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? else {
            return Ok(());
        };
        let rest = std::mem::take(&mut self.rest);
        let mut f = match File::open(&reel) {
            Ok(f) if f.metadata().map(|m| m.is_file()).unwrap_or(false) => f,
            _ => return self.repondre(550, "Fichier introuvable"),
        };
        if f.seek(SeekFrom::Start(rest)).is_err() {
            return self.repondre(554, "Position de reprise invalide");
        }
        if !self.donnees_permises()? {
            return Ok(());
        }
        self.repondre(150, "Ouverture de la connexion de données")?;
        let Some(mut d) = self.ouvrir_donnees()? else {
            return Ok(());
        };
        let r = self.envoyer(&mut f, &mut d);
        drop(f);
        self.terminer(d, r)
    }

    fn envoyer(&mut self, source: &mut File, d: &mut Flux) -> io::Result<()> {
        let max = self.pannes.couper_apres_octets;
        let mut envoye = 0u64;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let n = source.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            if let Some(m) = max {
                if envoye + n as u64 > m {
                    let reste = (m - envoye.min(m)) as usize;
                    let _ = d.write_all(&buf[..reste]);
                    let _ = d.flush();
                    return Err(self.couper(d));
                }
            }
            d.write_all(&buf[..n])?;
            envoye += n as u64;
        }
    }

    fn stor(&mut self, arg: &str, ajout: bool) -> io::Result<()> {
        let Some((_, reel)) = self.resoudre(arg, DernierLien::Refuser)? else {
            return Ok(());
        };
        let rest = std::mem::take(&mut self.rest);
        let ouverture = if ajout {
            OpenOptions::new().append(true).create(true).open(&reel)
        } else if rest > 0 {
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&reel)
        } else {
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&reel)
        };
        let mut f = match ouverture {
            Ok(f) if f.metadata().map(|m| m.is_file()).unwrap_or(false) => f,
            _ => return self.repondre(550, "Écriture impossible"),
        };
        if !ajout && rest > 0 {
            let longueur = f.metadata().map(|m| m.len()).unwrap_or(0);
            if rest > longueur || f.seek(SeekFrom::Start(rest)).is_err() {
                return self.repondre(554, "Position de reprise invalide");
            }
        }
        if !self.donnees_permises()? {
            return Ok(());
        }
        let corrompre = self.p.prendre_corruption(false);
        self.repondre(150, "Ouverture de la connexion de données")?;
        let Some(mut d) = self.ouvrir_donnees()? else {
            return Ok(());
        };
        let r = self.recevoir(&mut d, &mut f, corrompre);
        // Fichier fermé AVANT la réponse 226 : un client qui enchaîne MFMT,
        // renommage ou suppression (Windows) ne tombe pas sur un fichier ouvert.
        drop(f);
        self.terminer(d, r)
    }

    fn recevoir(&mut self, d: &mut Flux, f: &mut File, mut corrompre: bool) -> io::Result<()> {
        let max = self.pannes.couper_apres_octets;
        let mut recu = 0u64;
        let mut buf = vec![0u8; 32 * 1024];
        let mut derniere = Instant::now();
        loop {
            let n = match d.read(&mut buf) {
                Ok(n) => {
                    derniere = Instant::now();
                    n
                }
                Err(e) if delai_depasse(&e) => {
                    if self.p.arretee() || derniere.elapsed() > DELAI_DONNEES {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    continue;
                }
                // Fin sans `close_notify` : fin de fichier.
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => 0,
                Err(e) => return Err(e),
            };
            if n == 0 {
                return f.flush();
            }
            if corrompre {
                buf[0] ^= 0xFF;
                corrompre = false;
            }
            if let Some(m) = max {
                if recu + n as u64 > m {
                    let reste = (m - recu.min(m)) as usize;
                    let _ = f.write_all(&buf[..reste]);
                    let _ = f.flush();
                    return Err(self.couper(d));
                }
            }
            f.write_all(&buf[..n])?;
            recu += n as u64;
        }
    }

    // ----- listings -------------------------------------------------------

    fn listing(&mut self, arg: &str, format: Format) -> io::Result<()> {
        // Les options de style `ls` (`-la`) sont ignorées.
        let chemin = arg
            .split(' ')
            .filter(|m| !m.starts_with('-'))
            .collect::<Vec<_>>()
            .join(" ");
        let Some((_, reel)) = self.resoudre(&chemin, DernierLien::Refuser)? else {
            return Ok(());
        };
        let entrees = if reel.is_dir() {
            match lister(&reel) {
                Ok(v) => v,
                Err(_) => return self.repondre(550, "Lecture impossible"),
            }
        } else if format == Format::Mlsd {
            return self.repondre(501, "Pas un dossier");
        } else {
            let nom = reel
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match lire_entree(nom, &reel) {
                Some(e) => vec![e],
                None => return self.repondre(550, "Introuvable"),
            }
        };
        let texte = self.formater(&entrees, format);
        if !self.donnees_permises()? {
            return Ok(());
        }
        self.repondre(150, "Envoi de la liste")?;
        let Some(mut d) = self.ouvrir_donnees()? else {
            return Ok(());
        };
        let r = d.write_all(texte.as_bytes()).and_then(|()| d.flush());
        self.terminer(d, r)
    }

    fn formater(&self, entrees: &[Entree], format: Format) -> String {
        let dec = self.decalage();
        let ms = self.pannes.dates_millisecondes;
        let now = maintenant() + dec;
        let mut s = String::new();
        for e in entrees {
            let t = e.mtime + dec;
            match format {
                Format::Noms => s.push_str(&format!("{}\r\n", e.nom)),
                Format::Liste => {
                    let (mut type_, perm) = match e.nature {
                        Nature::Dossier => ('d', "rwxr-xr-x"),
                        Nature::Lien => ('l', "rwxrwxrwx"),
                        Nature::Fichier => ('-', "rw-r--r--"),
                    };
                    if self.pannes.lignes_illisibles && e.nom.contains("illisible") {
                        type_ = '?';
                    }
                    let mut date = dates::formater_liste(t, now);
                    if self.pannes.list_mois_allemands {
                        date = dates::mois_allemand(&date);
                    }
                    let suite = match &e.cible {
                        Some(c) => format!(" -> {c}"),
                        None => String::new(),
                    };
                    s.push_str(&format!(
                        "{type_}{perm} 1 ftp ftp {:>12} {} {}{suite}\r\n",
                        e.taille, date, e.nom
                    ));
                }
                Format::Mlsd if self.pannes.lignes_illisibles && e.nom.contains("illisible") => {
                    s.push_str(&format!("perm=r; {}\r\n", e.nom))
                }
                Format::Mlsd => s.push_str(&format!("{}\r\n", self.faits(e, ms))),
            }
        }
        s
    }

    /// Faits MLSD/MLST d'une entrée, suivis du nom.
    fn faits(&self, e: &Entree, ms: bool) -> String {
        let date = dates::formater_mdtm(e.mtime + self.decalage(), ms.then_some(e.ms));
        match e.nature {
            Nature::Fichier => format!(
                "type=file;size={};modify={date};perm=adfrw; {}",
                e.taille, e.nom
            ),
            Nature::Dossier => format!("type=dir;modify={date};perm=cdeflmp; {}", e.nom),
            Nature::Lien => format!(
                "type=OS.unix=slink:{};modify={date};perm=; {}",
                e.cible.as_deref().unwrap_or(""),
                e.nom
            ),
        }
    }

    fn mlst(&mut self, arg: &str) -> io::Result<()> {
        let Some((virt, reel)) = self.resoudre(arg, DernierLien::Refuser)? else {
            return Ok(());
        };
        let nom = if virt == "/" {
            "/".to_string()
        } else {
            virt.clone()
        };
        match lire_entree(nom, &reel) {
            Some(e) => {
                let ligne = self.faits(&e, self.pannes.dates_millisecondes);
                self.repondre_multi(250, &format!("Informations sur {virt}"), &[ligne], "Fin")
            }
            None => self.repondre(550, "Introuvable"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Liste,
    Noms,
    Mlsd,
}

/// Comparaison en temps constant (mots de passe de test).
fn egal_constant(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

/// Marqueur de la coupure injectée. Un type dédié, et non un `ErrorKind` :
/// sous Windows, une connexion de données remise à zéro par le client est
/// aussi vue comme `ConnectionAborted` (WSAECONNABORTED) et ne doit PAS faire
/// taire le serveur (réponse `426` attendue).
#[derive(Debug)]
struct CoupureInjectee;

impl std::fmt::Display for CoupureInjectee {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("coupure injectée")
    }
}

impl std::error::Error for CoupureInjectee {}

fn est_coupure(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<CoupureInjectee>())
}
