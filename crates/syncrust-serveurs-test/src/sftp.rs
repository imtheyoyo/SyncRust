//! Serveur SFTP de test : `russh` (SSH) et `russh-sftp` (sous-système SFTP v3)
//! sur le disque confiné de la racine `sftp/`.
//!
//! Authentification par mot de passe et par clé publique ; extension
//! `posix-rename@openssh.com` (désactivable) ; `SSH_FXP_RENAME` refusé si la
//! cible existe (comportement OpenSSH). Ni `SYMLINK`, ni `READLINK`, ni
//! `exec`/`shell`. Les entrées `.` et `..` ne sont pas listées.

use crate::confinement::{DernierLien, ErreurChemin, Racine};
use crate::{GardeSession, Partage};
use russh::keys::PrivateKey;
use russh::server::{
    Auth, ChannelOpenHandle, Config, Msg, PublicKeyOffer, Session, VerifiedPublicKey,
};
use russh::{Channel, ChannelId, Disconnect};
use russh_sftp::protocol::{
    Attrs, Data, File as EntreeSftp, FileAttributes, FileMode, Handle, Name, OpenFlags, Packet,
    Status, StatusCode, Version,
};
use russh_sftp::server::{Handler as SftpHandler, StatusReply};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

/// Configuration SSH d'un serveur avec les clés d'hôte données (la
/// principale d'abord).
pub(crate) fn config_ssh(cle: PrivateKey, secondaire: PrivateKey) -> Arc<Config> {
    Arc::new(Config {
        keys: vec![cle, secondaire],
        auth_rejection_time: Duration::from_millis(20),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: Some(Duration::from_secs(300)),
        nodelay: true,
        ..Default::default()
    })
}

/// Lance l'écoute SFTP dans le runtime.
pub(crate) fn lancer(
    rt: &tokio::runtime::Runtime,
    p: Arc<Partage>,
    l: std::net::TcpListener,
) -> io::Result<()> {
    l.set_nonblocking(true)?;
    let _entree = rt.enter();
    let l = tokio::net::TcpListener::from_std(l)?;
    p.accepteurs
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    rt.spawn(accepter(p, l));
    Ok(())
}

async fn accepter(p: Arc<Partage>, l: tokio::net::TcpListener) {
    while !p.arretee() {
        // Réveil régulier pour voir l'arrêt et libérer le port.
        let flux = match tokio::time::timeout(Duration::from_millis(50), l.accept()).await {
            Ok(Ok((f, _))) => f,
            Ok(Err(_)) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            Err(_) => continue,
        };
        if p.connexion_refusee(true) {
            drop(flux);
            continue;
        }
        let garde = GardeSession::nouvelle(&p);
        let p2 = p.clone();
        tokio::spawn(async move {
            let _garde = garde;
            let gestionnaire = SessionSsh {
                p: p2.clone(),
                canaux: HashMap::new(),
            };
            if let Ok(session) = russh::server::run_stream(p2.ssh(), flux, gestionnaire).await {
                let _ = session.await;
            }
        });
    }
    drop(l);
    p.accepteurs
        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

fn egal_constant(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

struct SessionSsh {
    p: Arc<Partage>,
    canaux: HashMap<ChannelId, Channel<Msg>>,
}

impl SessionSsh {
    fn cle_autorisee(&self, user: &str, cle: &russh::keys::PublicKey) -> bool {
        self.p.comptes_sftp.iter().any(|c| {
            c.utilisateur == user
                && c.cles_autorisees
                    .iter()
                    .any(|k| k.key_data() == cle.key_data())
        })
    }
}

impl russh::server::Handler for SessionSsh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let ok = self.p.comptes_sftp.iter().any(|c| {
            c.utilisateur == user && egal_constant(password.as_bytes(), c.mot_de_passe.as_bytes())
        });
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offre: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.cle_autorisee(user, offre.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        cle: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.cle_autorisee(user, cle.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        canal: Channel<Msg>,
        reponse: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.canaux.insert(canal.id(), canal);
        reponse.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        canal: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.close(canal)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        nom: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (nom, self.canaux.remove(&id)) {
            ("sftp", Some(canal)) => {
                session.channel_success(id)?;
                let sftp = Sftp {
                    p: self.p.clone(),
                    ssh: session.handle(),
                    ouverts: HashMap::new(),
                    prochain: 0,
                };
                russh_sftp::server::run(canal.into_stream(), sftp).await;
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }
}

struct FichierOuvert {
    fichier: std::fs::File,
    ecriture: bool,
    transfere: u64,
    corrompre: bool,
}

enum Ouvert {
    Fichier(FichierOuvert),
    Dossier {
        entrees: Vec<EntreeSftp>,
        pos: usize,
    },
}

struct Sftp {
    p: Arc<Partage>,
    ssh: russh::server::Handle,
    ouverts: HashMap<String, Ouvert>,
    prochain: u64,
}

fn statut(code: StatusCode, message: &str) -> StatusReply {
    code.with_message(message)
}

fn erreur_chemin(e: ErreurChemin) -> StatusReply {
    match e {
        ErreurChemin::Lien => statut(StatusCode::PermissionDenied, "lien non suivi"),
        ErreurChemin::Invalide | ErreurChemin::HorsRacine => {
            statut(StatusCode::PermissionDenied, "chemin refusé")
        }
    }
}

fn erreur_io(e: &io::Error) -> StatusReply {
    match e.kind() {
        ErrorKind::NotFound => statut(StatusCode::NoSuchFile, "introuvable"),
        ErrorKind::PermissionDenied => statut(StatusCode::PermissionDenied, "refusé"),
        _ => statut(StatusCode::Failure, "échec"),
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

impl Sftp {
    async fn latence(&self) {
        let ms = self.p.pannes_sftp().latence_ms;
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms as u64)).await;
        }
    }

    fn chemin(&self, brut: &str, dernier: DernierLien) -> Result<std::path::PathBuf, StatusReply> {
        let virt = Racine::normaliser("/", brut).map_err(erreur_chemin)?;
        self.p
            .racine_sftp
            .reel(&virt, dernier)
            .map_err(erreur_chemin)
    }

    fn nouveau_handle(&mut self, prefixe: char) -> String {
        self.prochain += 1;
        format!("{prefixe}{}", self.prochain)
    }

    fn attributs(&self, m: &std::fs::Metadata) -> FileAttributes {
        let t = m.file_type();
        let (type_, perm) = if t.is_symlink() {
            (FileMode::LNK.bits(), 0o777)
        } else if t.is_dir() {
            (FileMode::DIR.bits(), 0o755)
        } else if self.p.pannes_sftp().fichiers_sans_type {
            (0, 0o644)
        } else {
            (FileMode::REG.bits(), 0o644)
        };
        let secs = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let dec = self.p.pannes_sftp().decalage_dates_s;
        let mtime = (secs + dec).clamp(0, u32::MAX as i64) as u32;
        FileAttributes {
            size: Some(if t.is_file() { m.len() } else { 0 }),
            uid: None,
            user: None,
            gid: None,
            group: None,
            permissions: Some(type_ | perm),
            atime: Some(mtime),
            mtime: Some(mtime),
        }
    }

    /// Coupure injectée : session SSH fermée, aucune réponse à la requête.
    async fn couper(&self) -> StatusReply {
        self.p.coupure_declenchee(true);
        let _ = self
            .ssh
            .disconnect(
                Disconnect::ByApplication,
                "coupure injectée".into(),
                "fr".into(),
            )
            .await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        statut(StatusCode::Failure, "coupure injectée")
    }

    fn appliquer_attributs(&self, reel: &Path, attrs: &FileAttributes) -> Result<(), StatusReply> {
        if let Some(taille) = attrs.size {
            let f = OpenOptions::new()
                .write(true)
                .open(reel)
                .map_err(|e| erreur_io(&e))?;
            f.set_len(taille).map_err(|e| erreur_io(&e))?;
        }
        if let Some(mtime) = attrs.mtime {
            let dec = self.p.pannes_sftp().decalage_dates_s;
            let t = (mtime as i64 - dec).max(0) as u64;
            let moment = UNIX_EPOCH + Duration::from_secs(t);
            let f = OpenOptions::new()
                .write(true)
                .open(reel)
                .or_else(|_| std::fs::File::open(reel))
                .map_err(|e| erreur_io(&e))?;
            f.set_modified(moment).map_err(|e| erreur_io(&e))?;
        }
        Ok(())
    }
}

impl SftpHandler for Sftp {
    type Error = StatusReply;

    fn unimplemented(&self) -> StatusReply {
        StatusCode::OpUnsupported.into()
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, StatusReply> {
        let mut v = Version::new();
        if !self.p.pannes_sftp().sans_posix_rename {
            v.extensions
                .insert("posix-rename@openssh.com".to_string(), "1".to_string());
        }
        Ok(v)
    }

    async fn open(
        &mut self,
        id: u32,
        nom: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&nom, DernierLien::Refuser)?;
        if reel.is_dir() {
            return Err(statut(StatusCode::Failure, "c'est un dossier"));
        }
        let ecriture = pflags.contains(OpenFlags::WRITE) || pflags.contains(OpenFlags::APPEND);
        let mut options: OpenOptions = pflags.into();
        if !ecriture && !pflags.contains(OpenFlags::READ) {
            options.read(true);
        }
        let fichier = options.open(&reel).map_err(|e| erreur_io(&e))?;
        let corrompre = ecriture && self.p.prendre_corruption(true);
        let handle = self.nouveau_handle('f');
        self.ouverts.insert(
            handle.clone(),
            Ouvert::Fichier(FichierOuvert {
                fichier,
                ecriture,
                transfere: 0,
                corrompre,
            }),
        );
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusReply> {
        self.ouverts.remove(&handle);
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusReply> {
        self.latence().await;
        let max = self.p.pannes_sftp().couper_apres_octets;
        let Some(Ouvert::Fichier(fo)) = self.ouverts.get_mut(&handle) else {
            return Err(statut(StatusCode::Failure, "descripteur invalide"));
        };
        let demande = (len as usize).min(256 * 1024);
        let mut tampon = vec![0u8; demande];
        fo.fichier
            .seek(SeekFrom::Start(offset))
            .map_err(|e| erreur_io(&e))?;
        let mut lu = 0;
        while lu < demande {
            match fo.fichier.read(&mut tampon[lu..]) {
                Ok(0) => break,
                Ok(n) => lu += n,
                Err(e) => return Err(erreur_io(&e)),
            }
        }
        if lu == 0 && demande > 0 {
            return Err(StatusCode::Eof.into());
        }
        if let Some(m) = max {
            let permis = m.saturating_sub(fo.transfere);
            if lu as u64 > permis {
                if permis == 0 {
                    return Err(self.couper().await);
                }
                lu = permis as usize;
            }
        }
        fo.transfere += lu as u64;
        tampon.truncate(lu);
        Ok(Data { id, data: tampon })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        mut data: Vec<u8>,
    ) -> Result<Status, StatusReply> {
        self.latence().await;
        let max = self.p.pannes_sftp().couper_apres_octets;
        let Some(Ouvert::Fichier(fo)) = self.ouverts.get_mut(&handle) else {
            return Err(statut(StatusCode::Failure, "descripteur invalide"));
        };
        if !fo.ecriture {
            return Err(statut(StatusCode::PermissionDenied, "ouvert en lecture"));
        }
        if fo.corrompre && !data.is_empty() {
            data[0] ^= 0xFF;
            fo.corrompre = false;
        }
        let mut a_ecrire = data.len();
        let mut couper = false;
        if let Some(m) = max {
            let permis = m.saturating_sub(fo.transfere);
            if data.len() as u64 > permis {
                a_ecrire = permis as usize;
                couper = true;
            }
        }
        fo.fichier
            .seek(SeekFrom::Start(offset))
            .map_err(|e| erreur_io(&e))?;
        fo.fichier
            .write_all(&data[..a_ecrire])
            .map_err(|e| erreur_io(&e))?;
        fo.transfere += a_ecrire as u64;
        if couper {
            let _ = fo.fichier.flush();
            return Err(self.couper().await);
        }
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&path, DernierLien::Designer)?;
        let m = std::fs::symlink_metadata(&reel).map_err(|e| erreur_io(&e))?;
        Ok(Attrs {
            id,
            attrs: self.attributs(&m),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&path, DernierLien::Refuser)?;
        let m = std::fs::metadata(&reel).map_err(|e| erreur_io(&e))?;
        Ok(Attrs {
            id,
            attrs: self.attributs(&m),
        })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusReply> {
        let Some(Ouvert::Fichier(fo)) = self.ouverts.get(&handle) else {
            return Err(statut(StatusCode::Failure, "descripteur invalide"));
        };
        let m = fo.fichier.metadata().map_err(|e| erreur_io(&e))?;
        Ok(Attrs {
            id,
            attrs: self.attributs(&m),
        })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusReply> {
        self.latence().await;
        if self.p.pannes_sftp().sans_setstat {
            return Err(statut(StatusCode::OpUnsupported, "SETSTAT désactivé"));
        }
        let reel = self.chemin(&path, DernierLien::Refuser)?;
        self.appliquer_attributs(&reel, &attrs)?;
        Ok(ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusReply> {
        self.latence().await;
        if self.p.pannes_sftp().sans_setstat {
            return Err(statut(StatusCode::OpUnsupported, "FSETSTAT désactivé"));
        }
        let Some(Ouvert::Fichier(fo)) = self.ouverts.get(&handle) else {
            return Err(statut(StatusCode::Failure, "descripteur invalide"));
        };
        if let Some(taille) = attrs.size {
            fo.fichier.set_len(taille).map_err(|e| erreur_io(&e))?;
        }
        if let Some(mtime) = attrs.mtime {
            let dec = self.p.pannes_sftp().decalage_dates_s;
            let t = (mtime as i64 - dec).max(0) as u64;
            fo.fichier
                .set_modified(UNIX_EPOCH + Duration::from_secs(t))
                .map_err(|e| erreur_io(&e))?;
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&path, DernierLien::Refuser)?;
        if !reel.is_dir() {
            return Err(statut(StatusCode::NoSuchFile, "pas un dossier"));
        }
        let mut entrees = Vec::new();
        for e in std::fs::read_dir(&reel).map_err(|e| erreur_io(&e))? {
            let e = e.map_err(|e| erreur_io(&e))?;
            if let Ok(m) = std::fs::symlink_metadata(e.path()) {
                let nom = e.file_name().to_string_lossy().into_owned();
                entrees.push(EntreeSftp::new(nom, self.attributs(&m)));
            }
        }
        entrees.sort_by(|a, b| a.filename.cmp(&b.filename));
        let handle = self.nouveau_handle('d');
        self.ouverts
            .insert(handle.clone(), Ouvert::Dossier { entrees, pos: 0 });
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusReply> {
        self.latence().await;
        let Some(Ouvert::Dossier { entrees, pos }) = self.ouverts.get_mut(&handle) else {
            return Err(statut(StatusCode::Failure, "descripteur invalide"));
        };
        if *pos >= entrees.len() {
            return Err(StatusCode::Eof.into());
        }
        let fin = (*pos + 100).min(entrees.len());
        let files = entrees[*pos..fin].to_vec();
        *pos = fin;
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&filename, DernierLien::Designer)?;
        let m = std::fs::symlink_metadata(&reel).map_err(|e| erreur_io(&e))?;
        if m.is_dir() {
            return Err(statut(StatusCode::Failure, "c'est un dossier"));
        }
        std::fs::remove_file(&reel).map_err(|e| erreur_io(&e))?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&path, DernierLien::Refuser)?;
        std::fs::create_dir(&reel).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => statut(StatusCode::Failure, "existe déjà"),
            _ => erreur_io(&e),
        })?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusReply> {
        self.latence().await;
        let reel = self.chemin(&path, DernierLien::Refuser)?;
        std::fs::remove_dir(&reel).map_err(|e| erreur_io(&e))?;
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusReply> {
        let virt = Racine::normaliser("/", &path).map_err(erreur_chemin)?;
        Ok(Name {
            id,
            files: vec![EntreeSftp::dummy(virt)],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        ancien: String,
        nouveau: String,
    ) -> Result<Status, StatusReply> {
        self.latence().await;
        let de = self.chemin(&ancien, DernierLien::Designer)?;
        let vers = self.chemin(&nouveau, DernierLien::Refuser)?;
        // SSH_FXP_RENAME n'écrase jamais (OpenSSH, protocole v3).
        if std::fs::symlink_metadata(&vers).is_ok() {
            return Err(statut(StatusCode::Failure, "la cible existe"));
        }
        std::fs::rename(&de, &vers).map_err(|e| erreur_io(&e))?;
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        requete: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusReply> {
        self.latence().await;
        let pannes = self.p.pannes_sftp();
        if requete != "posix-rename@openssh.com" || pannes.sans_posix_rename {
            return Err(StatusCode::OpUnsupported.into());
        }
        let (ancien, reste) =
            chaine_ssh(&data).ok_or_else(|| statut(StatusCode::BadMessage, "données invalides"))?;
        let (nouveau, _) =
            chaine_ssh(reste).ok_or_else(|| statut(StatusCode::BadMessage, "données invalides"))?;
        let de = self.chemin(&ancien, DernierLien::Designer)?;
        let vers = self.chemin(&nouveau, DernierLien::Refuser)?;
        if pannes.refuser_renommage_ecrasant && std::fs::symlink_metadata(&vers).is_ok() {
            return Err(statut(StatusCode::Failure, "la cible existe"));
        }
        std::fs::rename(&de, &vers).map_err(|e| erreur_io(&e))?;
        if self.p.prendre_coupure_renommage() {
            return Err(self.couper().await);
        }
        Ok(Packet::Status(ok(id)))
    }
}

/// Lit une chaîne SSH (longueur sur 4 octets) ; renvoie le reste.
fn chaine_ssh(donnees: &[u8]) -> Option<(String, &[u8])> {
    let (taille, reste) = donnees.split_first_chunk::<4>()?;
    let n = u32::from_be_bytes(*taille) as usize;
    if reste.len() < n {
        return None;
    }
    let (texte, suite) = reste.split_at(n);
    Some((String::from_utf8_lossy(texte).into_owned(), suite))
}
